use std::time::Duration;

use axum::{
    Form, Json,
    extract::{Extension, Request, State},
    http::{HeaderMap, StatusCode},
    middleware::Next,
    response::{IntoResponse, Redirect, Response},
};
use miropencart_templates::{AdminPasskeyTemplate, AdminSecurityTemplate, LoginTemplate};
use serde::{Deserialize, Serialize};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;
use webauthn_rs::prelude::*;

use super::session::{self, Kind};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    services::auth::{
        MAX_PASSWORD_BYTES, SESSION_TTL, check_password, issue_token, permit, token_hash,
    },
    state::AppState,
};

tokio::task_local! { pub(crate) static IS_OWNER: bool; }

const PENDING_TTL: Duration = Duration::from_secs(5 * 60);

#[derive(Clone, Copy)]
pub struct AdminSession {
    pub(super) digest: [u8; 32],
    pub user_id: Uuid,
    pub(super) fresh: bool,
    pub(super) password_only: bool,
}

#[derive(Deserialize)]
pub struct PasswordLoginForm {
    login: String,
    password: String,
}

pub async fn login_page(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    if admin_session(&state, &headers).await?.is_some() {
        return Ok(session::no_store(Redirect::to("/admin")));
    }
    login_form(&state, lang, String::new(), false).await
}

pub async fn login_password(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
    Form(form): Form<PasswordLoginForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let login = form.login.trim();
    if login.is_empty()
        || login.len() > 128
        || form.password.len() > MAX_PASSWORD_BYTES
        || !permit(&state.db, "admin-password", login, 8, 600).await?
    {
        return login_form(&state, lang, login.into(), true).await;
    }
    let row: Option<(Uuid,String,i64,bool)> = sqlx::query_as(
        "SELECT id,password_hash,auth_epoch,admin_password_only FROM users
         WHERE username=$1 AND role_code='superadmin' AND password_hash IS NOT NULL AND NOT is_anonymized",
    ).bind(login).fetch_optional(&state.db).await?;
    let valid = check_password(&state, form.password, row.as_ref().map(|r| r.1.clone())).await?;
    let Some((id, _, epoch, password_only)) = row.filter(|_| valid) else {
        return login_form(&state, lang, login.into(), true).await;
    };
    if password_only {
        let mut tx = state.db.begin().await?;
        let current: Option<Uuid> = sqlx::query_scalar("SELECT id FROM users WHERE id=$1 AND auth_epoch=$2 AND role_code='superadmin' AND NOT is_anonymized AND admin_password_only FOR UPDATE")
            .bind(id).bind(epoch).fetch_optional(&mut *tx).await?;
        current.ok_or(AppError::Unauthorized)?;
        let token = new_admin_session(&mut tx, id, Factor::Password).await?;
        tx.commit().await?;
        return logged_in(&state, token);
    }
    start_pending(&state, &headers, id, epoch, "login").await
}

pub(super) async fn start_pending(
    state: &AppState,
    headers: &HeaderMap,
    id: Uuid,
    epoch: i64,
    purpose: &str,
) -> Result<Response, AppError> {
    let token = issue_token()?;
    let digest = token_hash(&token).ok_or(AppError::Forbidden)?;
    let mut tx = state.db.begin().await?;
    sqlx::query("DELETE FROM admin_pending_auth WHERE expires_at<=now()")
        .execute(&mut *tx)
        .await?;
    if let Some(old) = Kind::AdminPending.digest(state, headers) {
        sqlx::query("DELETE FROM admin_pending_auth WHERE token_hash=$1")
            .bind(old.as_slice())
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query(
        "INSERT INTO admin_pending_auth (token_hash,user_id,auth_epoch,purpose,expires_at)
         VALUES ($1,$2,$3,$4,now()+interval '5 minutes')",
    )
    .bind(digest.as_slice())
    .bind(id)
    .bind(epoch)
    .bind(purpose)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    session::redirect(
        "/admin/passkey",
        Kind::AdminPending.cookie(state, token, PENDING_TTL),
    )
}

#[derive(sqlx::FromRow)]
struct Pending {
    id: Uuid,
    auth_epoch: i64,
    purpose: String,
    username: String,
    display_name: String,
    parent_session: Option<Vec<u8>>,
    grant_hash: Option<Vec<u8>>,
    new_password_hash: Option<String>,
}

async fn pending(state: &AppState, headers: &HeaderMap) -> Result<([u8; 32], Pending), AppError> {
    let digest = Kind::AdminPending
        .digest(state, headers)
        .ok_or(AppError::Unauthorized)?;
    let pending = sqlx::query_as(
        "SELECT u.id,u.auth_epoch,p.purpose,u.username,u.display_name,p.parent_session,p.grant_hash,p.new_password_hash
         FROM admin_pending_auth p JOIN users u ON u.id=p.user_id AND u.auth_epoch=p.auth_epoch
         WHERE p.token_hash=$1 AND p.expires_at>now() AND u.role_code='superadmin' AND NOT u.is_anonymized"
    ).bind(digest.as_slice()).fetch_optional(&state.db).await?.ok_or(AppError::Unauthorized)?;
    Ok((digest, pending))
}

fn webauthn(state: &AppState) -> Result<Webauthn, AppError> {
    let origin = &state.config.primary_origin;
    let host = origin
        .host_str()
        .ok_or_else(|| anyhow::anyhow!("PRIMARY_ORIGIN должен содержать домен"))?;
    WebauthnBuilder::new(host, origin)
        .and_then(|builder| builder.rp_name("Мир OpenCart · Администрирование").build())
        .map_err(|error| anyhow::anyhow!("Некорректная конфигурация WebAuthn: {error}").into())
}

pub async fn passkey_page(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let (_, pending) = match pending(&state, &headers).await {
        Ok(value) => value,
        Err(AppError::Unauthorized) => return Ok(session::no_store(Redirect::to("/admin/login"))),
        Err(error) => return Err(error),
    };
    let has_key = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM user_passkeys WHERE user_id=$1)")
        .bind(pending.id)
        .fetch_one(&state.db)
        .await?;
    Ok(session::no_store(HtmlTemplate(AdminPasskeyTemplate {
        lang,
        has_key,
        owner: pending.id == super::admin_access::OWNER,
        adding: matches!(pending.purpose.as_str(), "add_key" | "access"),
    })))
}

#[derive(Deserialize)]
pub struct StartForm {
    code: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind")]
enum Ceremony {
    Register {
        challenge: PasskeyRegistration,
        code: Option<[u8; 32]>,
    },
    Authenticate {
        challenge: PasskeyAuthentication,
    },
}

pub async fn passkey_start(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(form): Json<StartForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let (digest, pending) = pending(&state, &headers).await?;
    check_key_management_session(&state, &headers, &pending).await?;
    if !permit(&state.db, "admin-passkey", &pending.id.to_string(), 12, 300).await? {
        return Ok(session::no_store((
            StatusCode::TOO_MANY_REQUESTS,
            "Повторите вход позже.",
        )));
    }
    let wa = webauthn(&state)?;
    let keys: Vec<sqlx::types::Json<Passkey>> =
        sqlx::query_scalar("SELECT passkey_json FROM user_passkeys WHERE user_id=$1")
            .bind(pending.id)
            .fetch_all(&state.db)
            .await?;
    let keys: Vec<_> = keys.into_iter().map(|key| key.0).collect();
    let code = form
        .code
        .as_deref()
        .map(str::trim)
        .filter(|code| !code.is_empty());
    let (options, ceremony) =
        if matches!(pending.purpose.as_str(), "add_key" | "access")
            || (pending.purpose == "login" && code.is_some())
        {
            let code =
                if pending.purpose != "login" {
                    None
                } else {
                    let hash = code.and_then(token_hash).ok_or_else(invalid_enrollment)?;
                    let valid: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM admin_key_codes WHERE token_hash=$1 AND user_id=$2
                               AND (expires_at IS NULL OR expires_at>now()))"
            ).bind(hash.as_slice()).bind(pending.id).fetch_one(&state.db).await?;
                    if !valid {
                        return Err(invalid_enrollment());
                    }
                    Some(hash)
                };
            let excluded = keys.iter().map(|key| key.cred_id().clone()).collect();
            let (options, challenge) = wa
                .start_passkey_registration(
                    pending.id,
                    &pending.username,
                    &pending.display_name,
                    Some(excluded),
                )
                .map_err(|_| AppError::BadRequest("Не удалось начать привязку ключа.".into()))?;
            (
                serde_json::json!({"action":"register","options":options}),
                Ceremony::Register { challenge, code },
            )
        } else {
            if keys.is_empty() {
                return Err(invalid_enrollment());
            }
            let (options, challenge) = wa.start_passkey_authentication(&keys).map_err(|_| {
                AppError::BadRequest("Не удалось запросить подтверждение Passkey.".into())
            })?;
            (
                serde_json::json!({"action":"authenticate","options":options}),
                Ceremony::Authenticate { challenge },
            )
        };
    sqlx::query(
        "UPDATE admin_pending_auth SET ceremony=$2 WHERE token_hash=$1 AND expires_at>now()",
    )
    .bind(digest.as_slice())
    .bind(sqlx::types::Json(ceremony))
    .execute(&state.db)
    .await?;
    Ok(session::no_store(Json(options)))
}

fn invalid_enrollment() -> AppError {
    AppError::BadRequest("Введите действующий код привязки или восстановления.".into())
}

#[derive(Deserialize)]
pub struct FinishForm {
    credential: serde_json::Value,
}

pub async fn passkey_finish(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(form): Json<FinishForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let (digest, pending) = pending(&state, &headers).await?;
    check_key_management_session(&state, &headers, &pending).await?;
    let ceremony: Option<sqlx::types::Json<Ceremony>> = sqlx::query_scalar(
        "DELETE FROM admin_pending_auth WHERE token_hash=$1 AND expires_at>now() AND ceremony IS NOT NULL RETURNING ceremony"
    ).bind(digest.as_slice()).fetch_optional(&state.db).await?;
    let ceremony = ceremony.ok_or(AppError::Unauthorized)?.0;
    let wa = webauthn(&state)?;
    let mut tx = state.db.begin().await?;
    let user: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM users WHERE id=$1 AND auth_epoch=$2 AND role_code='superadmin' AND NOT is_anonymized FOR UPDATE"
    ).bind(pending.id).bind(pending.auth_epoch).fetch_optional(&mut *tx).await?;
    let id = user.ok_or(AppError::Unauthorized)?;
    if matches!(pending.purpose.as_str(), "verify" | "add_key") {
        let session = Kind::Admin
            .digest(&state, &headers)
            .ok_or(AppError::Unauthorized)?;
        sqlx::query_scalar::<_, Uuid>(
            "SELECT user_id FROM admin_live_sessions WHERE token_hash=$1 AND user_id=$2 AND ($3 OR confirmed) FOR UPDATE"
        ).bind(session.as_slice()).bind(id).bind(pending.purpose == "verify")
            .fetch_optional(&mut *tx).await?.ok_or(AppError::Unauthorized)?;
    }
    let mut recovery = Vec::new();
    match ceremony {
        Ceremony::Register { challenge, code } => {
            let credential: RegisterPublicKeyCredential =
                serde_json::from_value(form.credential)
                    .map_err(|_| AppError::BadRequest("Некорректный ответ устройства.".into()))?;
            let key = wa
                .finish_passkey_registration(&credential, &challenge)
                .map_err(|_| AppError::Forbidden)?;
            if pending.purpose == "access" {
                super::admin_access::consume(
                    &mut tx,
                    id,
                    pending
                        .grant_hash
                        .as_deref()
                        .ok_or(AppError::Unauthorized)?,
                    pending
                        .new_password_hash
                        .as_deref()
                        .ok_or(AppError::Unauthorized)?,
                )
                .await?;
            }
            if let Some(code) = code {
                let consumed = sqlx::query(
                    "DELETE FROM admin_key_codes WHERE token_hash=$1 AND user_id=$2 AND (expires_at IS NULL OR expires_at>now())"
                ).bind(code.as_slice()).bind(id).execute(&mut *tx).await?;
                if consumed.rows_affected() != 1 {
                    return Err(invalid_enrollment());
                }
            }
            if code.is_some() || pending.purpose == "access" {
                sqlx::query("DELETE FROM staff_identities WHERE user_id=$1")
                    .bind(id)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("DELETE FROM admin_access_grants WHERE user_id=$1")
                    .bind(id)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("DELETE FROM user_passkeys WHERE user_id=$1")
                    .bind(id)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("DELETE FROM admin_key_codes WHERE user_id=$1")
                    .bind(id)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("DELETE FROM admin_sessions WHERE user_id=$1")
                    .bind(id)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("DELETE FROM admin_pending_auth WHERE user_id=$1")
                    .bind(id)
                    .execute(&mut *tx)
                    .await?;
            }
            if code.is_some()
                || pending.purpose == "access"
                || !sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS(SELECT 1 FROM user_passkeys WHERE user_id=$1)",
                )
                .bind(id)
                .fetch_one(&mut *tx)
                .await?
            {
                for _ in 0..6 {
                    let code = issue_token()?;
                    let digest = token_hash(&code).ok_or(AppError::Forbidden)?;
                    sqlx::query("INSERT INTO admin_key_codes VALUES ($1,$2,'recovery',NULL)")
                        .bind(digest.as_slice())
                        .bind(id)
                        .execute(&mut *tx)
                        .await?;
                    recovery.push(code);
                }
            }
            let credential: &[u8] = key.cred_id().as_ref();
            sqlx::query(
                "INSERT INTO user_passkeys (user_id,credential_id,passkey_json) VALUES ($1,$2,$3)",
            )
            .bind(id)
            .bind(credential.to_vec())
            .bind(sqlx::types::Json(key))
            .execute(&mut *tx)
            .await?;
        }
        Ceremony::Authenticate { challenge } => {
            let credential: PublicKeyCredential = serde_json::from_value(form.credential)
                .map_err(|_| AppError::BadRequest("Некорректный ответ устройства.".into()))?;
            let result = wa
                .finish_passkey_authentication(&credential, &challenge)
                .map_err(|_| AppError::Forbidden)?;
            if !result.user_verified() {
                return Err(AppError::Forbidden);
            }
            let credential: &[u8] = result.cred_id().as_ref();
            let stored: sqlx::types::Json<Passkey> = sqlx::query_scalar(
                "SELECT passkey_json FROM user_passkeys WHERE user_id=$1 AND credential_id=$2 FOR UPDATE"
            ).bind(id).bind(credential).fetch_optional(&mut *tx).await?.ok_or(AppError::Forbidden)?;
            let mut key = stored.0;
            key.update_credential(&result).ok_or(AppError::Forbidden)?;
            sqlx::query("UPDATE user_passkeys SET passkey_json=$3,last_used_at=now() WHERE user_id=$1 AND credential_id=$2")
                .bind(id).bind(credential).bind(sqlx::types::Json(key)).execute(&mut *tx).await?;
        }
    }
    if let Some(old) = Kind::Admin.digest(&state, &headers) {
        sqlx::query("DELETE FROM admin_sessions WHERE token_hash=$1")
            .bind(old.as_slice())
            .execute(&mut *tx)
            .await?;
    }
    let token = new_admin_session(&mut tx, id, Factor::Key).await?;
    tx.commit().await?;
    let redirect = if pending.purpose == "verify" && id == super::admin_access::OWNER {
        "/admin/security/administrators"
    } else if pending.purpose == "add_key" || pending.purpose == "verify" {
        "/admin/security"
    } else {
        "/admin"
    };
    let mut response = session::with_cookie(
        Json(serde_json::json!({"redirect":redirect,"recovery_codes":recovery})),
        Kind::Admin.cookie(&state, token, SESSION_TTL),
    )?;
    session::append_cookie(&mut response, Kind::AdminPending.clear(&state))?;
    Ok(response)
}

pub(super) fn logged_in(state: &AppState, token: String) -> Result<Response, AppError> {
    let mut response = session::redirect("/admin", Kind::Admin.cookie(state, token, SESSION_TTL))?;
    session::append_cookie(&mut response, Kind::AdminPending.clear(state))?;
    Ok(response)
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Factor {
    Password,
    Key,
    Social,
}

pub(super) async fn new_admin_session(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    factor: Factor,
) -> Result<String, AppError> {
    let token = issue_token()?;
    let digest = token_hash(&token).ok_or(AppError::Forbidden)?;
    sqlx::query("DELETE FROM admin_sessions WHERE expires_at<=now()")
        .execute(&mut **tx)
        .await?;
    sqlx::query("INSERT INTO admin_sessions (token_hash,user_id,expires_at,passkey_at,password_at) VALUES ($1,$2,now()+interval '8 hours',CASE WHEN $3 THEN now() END,CASE WHEN $4 THEN now() END)")
        .bind(digest.as_slice()).bind(id).bind(factor==Factor::Key).bind(factor==Factor::Password).execute(&mut **tx).await?;
    Ok(token)
}

async fn check_key_management_session(
    state: &AppState,
    headers: &HeaderMap,
    pending: &Pending,
) -> Result<(), AppError> {
    if pending.purpose == "verify"
        && Kind::Admin
            .digest(state, headers)
            .as_ref()
            .map(|d| d.as_slice())
            != pending.parent_session.as_deref()
    {
        return Err(AppError::Unauthorized);
    }
    if pending.purpose == "add_key"
        && !admin_session(state, headers)
            .await?
            .is_some_and(|session| session.user_id == pending.id && session.fresh)
    {
        return Err(AppError::Unauthorized);
    }
    Ok(())
}

#[derive(Deserialize)]
pub struct SecurityQuery { email: Option<String> }

pub async fn security(
    axum::extract::Query(query): axum::extract::Query<SecurityQuery>,
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
) -> Result<impl IntoResponse, AppError> {
    let key_count: i64 = sqlx::query_scalar("SELECT count(*) FROM user_passkeys WHERE user_id=$1")
        .bind(actor.user_id)
        .fetch_one(&state.db)
        .await?;
    let remaining_codes: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM admin_key_codes WHERE user_id=$1 AND kind='recovery'",
    )
    .bind(actor.user_id)
    .fetch_one(&state.db)
    .await?;
    let notification_email = sqlx::query_scalar("SELECT email FROM staff_notification_email WHERE user_id=$1")
        .bind(actor.user_id).fetch_optional(&state.db).await?.flatten();
    Ok(HtmlTemplate(AdminSecurityTemplate {
        notification_email,
        email_status: query.email.unwrap_or_default(),
        lang,
        key_count,
        remaining_codes,
        can_add: actor.fresh,
        password_only: actor.password_only,
        providers: super::oauth::staff_providers(&state, Some(actor.user_id)).await?,
        owner: actor.user_id == super::admin_access::OWNER,
    }))
}

pub async fn add_key(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    if !actor.fresh {
        return Err(AppError::Unauthorized);
    }
    let epoch = sqlx::query_scalar("SELECT auth_epoch FROM users WHERE id=$1")
        .bind(actor.user_id)
        .fetch_one(&state.db)
        .await?;
    start_pending(&state, &headers, actor.user_id, epoch, "add_key").await
}

const BACK: &str = "__Host-miro-admin-return";
fn destination(uri: &str) -> Option<&str> {
    let path=uri.split('?').next()?;
    let tail=path.strip_prefix("/admin/")?;
    if uri.len()>2000 || !uri.bytes().all(|c|c.is_ascii_graphic() && !matches!(c,b'#'|b'\\'))
       || tail.split('/').any(|p|matches!(p,""|"."|"..") || !p.bytes().all(|c|c.is_ascii_alphanumeric() || matches!(c,b'-'|b'_'|b'.')))
       || matches!(tail.split('/').next()?, "login"|"passkey"|"logout"|"invite"|"oauth")
       || tail.starts_with("promotion/oauth/") {return None}
    Some(uri)
}
fn back_cookie(target:&str)->cookie::Cookie<'static>{
    use base64::{Engine,engine::general_purpose::URL_SAFE_NO_PAD};
    cookie::Cookie::build((BACK,URL_SAFE_NO_PAD.encode(target))).secure(true).http_only(true).path("/").same_site(cookie::SameSite::Lax)
        .max_age(Duration::from_secs(if target.is_empty(){0}else{600})).build()
}
fn resume(headers:&HeaderMap)->Option<String>{
    use base64::{Engine,engine::general_purpose::URL_SAFE_NO_PAD};
    let c=headers.get_all("cookie").iter().filter_map(|v|v.to_str().ok()).flat_map(cookie::Cookie::split_parse).flatten().find(|c|c.name()==BACK)?;
    let path=String::from_utf8(URL_SAFE_NO_PAD.decode(c.value()).ok()?).ok()?;
    destination(&path).map(str::to_owned)
}

#[test]
fn admin_destination_roundtrip(){
    let target="/admin/news?letter=abc&filter=%D0%90";
    let mut headers=HeaderMap::new();
    headers.insert("cookie",format!("{}={}",BACK,back_cookie(target).value()).parse().unwrap());
    assert_eq!(resume(&headers).as_deref(),Some(target));
    for url in ["/admin","/admin/../x","/admin/%2f%2fother","/admin/login","//external","/admin/news\r\n","/admin//x","/admin/promotion/oauth/vk"] {assert!(destination(url).is_none())}
}

pub async fn require_admin(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Result<Response, AppError> {
    let Some(actor) = admin_session(&state, request.headers()).await? else {
        let mut response = if request.headers().get("hx-request").is_some_and(|value| value == "true") {
            (axum::http::StatusCode::OK, [("HX-Redirect", "/admin/login")]).into_response()
        } else {
            Redirect::to("/admin/login").into_response()
        };
        let uri=request.extensions().get::<axum::extract::OriginalUri>().map_or(request.uri(),|v|&v.0);
        let hx=request.headers().get("hx-current-url").and_then(|v|v.to_str().ok()).and_then(|v|url::Url::parse(v).ok()).filter(|u|u.origin()==state.config.primary_origin.origin());
        let target=if let Some(u)=hx.as_ref(){Some(&u[url::Position::BeforePath..url::Position::AfterQuery])}
            else if request.method()==axum::http::Method::GET && request.headers().get("sec-fetch-dest").is_none_or(|d|d=="document"){uri.path_and_query().map(|p|p.as_str())}else{None};
        if let Some(path)=target.and_then(destination){
            session::append_cookie(&mut response,back_cookie(path))?;
        }
        return Ok(session::no_store(response));
    };
    if request.method()==axum::http::Method::GET && request.uri().path()=="/admin" && let Some(path)=resume(request.headers()){
        return session::redirect(&path,back_cookie(""));
    }
    if !request.method().is_safe() {
        require_same_origin(&state, request.headers())?;
    }
    request.extensions_mut().insert(actor);
    Ok(session::no_store(IS_OWNER.scope(actor.user_id == super::admin_access::OWNER, next.run(request)).await))
}

pub async fn logout(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    sqlx::query("DELETE FROM admin_sessions WHERE token_hash=$1")
        .bind(actor.digest.as_slice())
        .execute(&state.db)
        .await?;
    if let Some(digest) = Kind::AdminPending.digest(&state, &headers) {
        sqlx::query("DELETE FROM admin_pending_auth WHERE token_hash=$1")
            .bind(digest.as_slice())
            .execute(&state.db)
            .await?;
    }
    let mut response = session::redirect("/admin/login", Kind::Admin.clear(&state))?;
    session::append_cookie(&mut response,back_cookie(""))?;
    session::append_cookie(&mut response, Kind::AdminPending.clear(&state))?;
    Ok(response)
}

pub(super) fn require_same_origin(state: &AppState, headers: &HeaderMap) -> Result<(), AppError> {
    let origin = state.config.primary_origin.origin().ascii_serialization();
    if headers
        .get(axum::http::header::ORIGIN)
        .is_some_and(|value| *value == origin)
    {
        Ok(())
    } else {
        Err(AppError::Forbidden)
    }
}

pub(super) async fn admin_session(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<Option<AdminSession>, AppError> {
    let Some(digest) = Kind::Admin.digest(state, headers) else {
        return Ok(None);
    };
    let row: Option<(Uuid, bool, bool)> = sqlx::query_as(
        "SELECT user_id,confirmed,admin_password_only FROM admin_live_sessions WHERE token_hash=$1",
    )
    .bind(digest.as_slice())
    .fetch_optional(&state.db)
    .await?;
    Ok(row.map(|(user_id, confirmed, password_only)| AdminSession {
        digest,
        user_id,
        fresh: confirmed,
        password_only,
    }))
}

pub(crate) async fn admin_viewer(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<Option<(Uuid, String, bool,String)>, AppError> {
    let Some(digest) = Kind::Admin.digest(state, headers) else {
        return Ok(None);
    };
    sqlx::query_as(
        "SELECT s.user_id, u.display_name, (u.is_seller AND u.seller_status='approved') AS is_seller,coalesce(u.photo_id::text,'')
         FROM admin_live_sessions s JOIN users u ON u.id=s.user_id
         WHERE s.token_hash=$1",
    )
    .bind(digest.as_slice())
    .fetch_optional(&state.db)
    .await
    .map_err(Into::into)
}

async fn login_form(
    state: &AppState,
    lang: String,
    login: String,
    invalid_credentials: bool,
) -> Result<Response, AppError> {
    let status = if invalid_credentials {
        StatusCode::UNAUTHORIZED
    } else {
        StatusCode::OK
    };
    Ok(session::no_store((
        status,
        HtmlTemplate(LoginTemplate {
            lang,
            login,
            invalid_credentials,
            providers: super::oauth::staff_providers(state, None).await?,
        }),
    )))
}

#[derive(Deserialize)]
pub struct ConfirmPassword {
    password: String,
}

pub async fn confirm_password(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    headers: HeaderMap,
    Form(form): Form<ConfirmPassword>,
) -> Result<Response, AppError> {
    if !actor.password_only
        || form.password.len() > MAX_PASSWORD_BYTES
        || !permit(
            &state.db,
            "staff-confirm",
            &actor.user_id.to_string(),
            8,
            600,
        )
        .await?
    {
        return Err(AppError::Forbidden);
    }
    let (hash, epoch): (Option<String>, i64) =
        sqlx::query_as("SELECT password_hash,auth_epoch FROM users WHERE id=$1")
            .bind(actor.user_id)
            .fetch_one(&state.db)
            .await?;
    if !check_password(&state, form.password, hash).await? {
        return Err(AppError::Unauthorized);
    }
    let updated=sqlx::query("UPDATE admin_sessions s SET password_at=now() FROM users u WHERE s.token_hash=$1 AND s.user_id=$2 AND s.expires_at>now() AND u.id=s.user_id AND u.auth_epoch=$3 AND u.admin_password_only AND u.role_code='superadmin' AND NOT u.is_anonymized")
        .bind(actor.digest.as_slice()).bind(actor.user_id).bind(epoch).execute(&state.db).await?;
    if updated.rows_affected() != 1 {
        return Err(AppError::Unauthorized);
    }
    if headers
        .get("accept")
        .is_some_and(|v| v == "application/json")
    {
        Ok(Json(serde_json::json!({"ready":true})).into_response())
    } else {
        Ok(Redirect::to("/admin/security").into_response())
    }
}
