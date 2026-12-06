use axum::{
    Form, Json,
    extract::{Extension, Request, State},
    http::{HeaderMap, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Redirect, Response},
};
use cookie::{Cookie, SameSite};
use miropencart_templates::LoginTemplate;
use serde::Deserialize;

use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    services::auth::{MAX_PASSWORD_BYTES, SESSION_TTL, issue_token, token_hash, verify_password},
    state::AppState,
};

#[derive(Clone, Copy)]
pub struct AdminSession([u8; 32]);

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
        return Ok(no_store(Redirect::to("/admin").into_response()));
    }
    Ok(login_form(lang, String::new(), false))
}

pub async fn login_password(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
    Form(form): Form<PasswordLoginForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let login = form.login.trim();
    if login.is_empty() || login.len() > 128 || form.password.len() > MAX_PASSWORD_BYTES {
        return Ok(login_form(lang, String::new(), true));
    }

    let hash: Option<String> = sqlx::query_scalar(
        "SELECT password_hash FROM users WHERE username = $1 AND role_code = 'superadmin'
         AND password_hash IS NOT NULL AND NOT is_anonymized",
    )
    .bind(login)
    .fetch_optional(&state.db)
    .await?;
    let Some(hash) = hash else {
        return Ok(login_form(lang, login.to_owned(), true));
    };

    let Ok(permit) = state.password_checks.clone().try_acquire_owned() else {
        return Ok(no_store(
            (
                StatusCode::TOO_MANY_REQUESTS,
                "Повторите вход через несколько секунд",
            )
                .into_response(),
        ));
    };
    let hash_to_verify = hash.clone();
    let valid = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        verify_password(&form.password, &hash_to_verify)
    })
    .await
    .map_err(anyhow::Error::from)?;
    if !valid {
        return Ok(login_form(lang, login.to_owned(), true));
    }

    let token = issue_token()?;
    let digest = token_hash(&token).ok_or_else(|| anyhow::anyhow!("Ошибка создания сессии"))?;
    let mut transaction = state.db.begin().await?;
    sqlx::query("DELETE FROM admin_sessions WHERE expires_at <= now()")
        .execute(&mut *transaction)
        .await?;
    let inserted = sqlx::query(
        "INSERT INTO admin_sessions (token_hash, user_id, expires_at)
         SELECT $1, id, now() + make_interval(secs => $4::double precision)
         FROM users
         WHERE username = $2 AND password_hash = $3 AND role_code = 'superadmin'
           AND NOT is_anonymized
         FOR SHARE",
    )
    .bind(digest.as_slice())
    .bind(login)
    .bind(hash)
    .bind(SESSION_TTL.as_secs_f64())
    .execute(&mut *transaction)
    .await?;
    if inserted.rows_affected() != 1 {
        return Ok(login_form(lang, login.to_owned(), true));
    }
    transaction.commit().await?;

    let mut cookie = session_cookie(&state, token);
    cookie.set_max_age(SESSION_TTL);
    redirect_with_cookie(cookie, "/admin")
}

pub async fn require_admin(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Result<Response, AppError> {
    let Some(session) = admin_session(&state, request.headers()).await? else {
        return Ok(no_store(Redirect::to("/auth/login").into_response()));
    };
    if !request.method().is_safe() {
        require_same_origin(&state, request.headers())?;
    }
    request.extensions_mut().insert(session);
    Ok(no_store(next.run(request).await))
}

pub async fn logout(
    State(state): State<AppState>,
    Extension(AdminSession(digest)): Extension<AdminSession>,
) -> Result<Response, AppError> {
    sqlx::query("DELETE FROM admin_sessions WHERE token_hash = $1")
        .bind(digest.as_slice())
        .execute(&state.db)
        .await?;
    let mut cookie = session_cookie(&state, String::new());
    cookie.make_removal();
    redirect_with_cookie(cookie, "/auth/login")
}

fn require_same_origin(state: &AppState, headers: &HeaderMap) -> Result<(), AppError> {
    let origin = state.config.primary_origin.origin().ascii_serialization();
    if headers
        .get(header::ORIGIN)
        .is_some_and(|value| *value == origin)
    {
        Ok(())
    } else {
        Err(AppError::Forbidden)
    }
}

async fn admin_session(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<Option<AdminSession>, AppError> {
    let Some(digest) = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(Cookie::split_parse)
        .filter_map(Result::ok)
        .find(|cookie| cookie.name() == cookie_name(state))
        .and_then(|cookie| token_hash(cookie.value()))
    else {
        return Ok(None);
    };

    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (
            SELECT 1 FROM admin_sessions s JOIN users u ON u.id = s.user_id
            WHERE s.token_hash = $1 AND s.expires_at > now()
              AND u.role_code = 'superadmin' AND NOT u.is_anonymized
         )",
    )
    .bind(digest.as_slice())
    .fetch_one(&state.db)
    .await?;
    Ok(exists.then_some(AdminSession(digest)))
}

fn cookie_name(state: &AppState) -> &'static str {
    if state.config.primary_origin.scheme() == "https" {
        "__Host-miropencart-admin"
    } else {
        "miropencart-admin"
    }
}

fn session_cookie(state: &AppState, token: String) -> Cookie<'static> {
    Cookie::build((cookie_name(state), token))
        .path("/")
        .http_only(true)
        .secure(state.config.primary_origin.scheme() == "https")
        .same_site(SameSite::Strict)
        .build()
}

fn redirect_with_cookie(cookie: Cookie<'_>, location: &str) -> Result<Response, AppError> {
    let mut response = Redirect::to(location).into_response();
    response.headers_mut().insert(
        header::SET_COOKIE,
        cookie
            .encoded()
            .to_string()
            .parse()
            .map_err(anyhow::Error::from)?,
    );
    Ok(no_store(response))
}

fn login_form(lang: String, login: String, invalid_credentials: bool) -> Response {
    let status = if invalid_credentials {
        StatusCode::UNAUTHORIZED
    } else {
        StatusCode::OK
    };
    no_store(
        (
            status,
            HtmlTemplate(LoginTemplate {
                lang,
                login,
                invalid_credentials,
            }),
        )
            .into_response(),
    )
}

fn no_store(mut response: Response) -> Response {
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

pub async fn oauth_yandex_start() -> impl IntoResponse {
    Json(
        serde_json::json!({ "provider": "yandex_id", "oauth_url": "https://oauth.yandex.ru/authorize" }),
    )
}

pub async fn oauth_vk_start() -> impl IntoResponse {
    Json(serde_json::json!({ "provider": "vk_id", "oauth_url": "https://id.vk.com/authorize" }))
}

pub async fn passkey_start() -> impl IntoResponse {
    Json(serde_json::json!({
        "rpId": "miropencart.ru",
        "userVerification": "preferred",
        "challenge": "webauthn_server_challenge_generated_by_webauthn_rs"
    }))
}
