//! Owner-managed access for staff. Public links carry only a random fragment.
use super::{
    auth::{self, AdminSession},
    session::{self, Kind},
};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    services::{auth as passwords, mail},
    state::AppState,
};
use axum::{
    Form, Json,
    extract::{Extension, Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Redirect, Response},
};
use miropencart_templates::{
    AdminAccessAccept, AdminAccessList, AdminAccessResult, StaffAccessRow,
};
use serde::Deserialize;
use sqlx::{Postgres, Transaction};
use std::time::Duration;
use uuid::Uuid;

pub(super) const OWNER: Uuid = Uuid::from_u128(0x019af100000070008000000000000001);
const LIST: &str = "/admin/security/administrators";
type Tx<'a> = Transaction<'a, Postgres>;
fn bad(msg: &str) -> AppError {
    AppError::BadRequest(msg.into())
}
fn expired() -> AppError {
    AppError::Classified(
        StatusCode::GONE,
        "Срок действия ссылки истёк или она уже использована. Попросите владельца выдать новую.",
        "admin_access_expired",
    )
}
pub(super) fn owner(actor: AdminSession) -> Result<(), AppError> {
    if actor.user_id != OWNER {
        return Err(AppError::Forbidden);
    }
    Ok(())
}
pub(super) async fn audited(
    tx: &mut Tx<'_>,
    actor: Uuid,
    target: Uuid,
    action: &str,
) -> Result<(), AppError> {
    sqlx::query("INSERT INTO admin_access_events(actor_id,target_id,action) VALUES($1,$2,$3)")
        .bind(actor)
        .bind(target)
        .bind(action)
        .execute(&mut **tx)
        .await?;
    Ok(())
}
// Elevated operations use a fresh factor even when password-only accounts
// remain signed in for ordinary browsing.
const MANAGEMENT_PROOF:&str = "SELECT l.user_id FROM admin_live_sessions l
    JOIN admin_sessions s ON s.token_hash=l.token_hash
    WHERE l.token_hash=$1 AND l.user_id=$2
      AND CASE WHEN l.admin_password_only THEN s.password_at>clock_timestamp()-interval '10 minutes'
               ELSE l.key_fresh END FOR SHARE OF s";
pub(super) async fn management<'a>(s: &'a AppState, a: AdminSession) -> Result<Tx<'a>, AppError> {
    owner(a)?;
    let mut tx = s.db.begin().await?;
    let fresh:Option<Uuid>=sqlx::query_scalar(MANAGEMENT_PROOF).bind(a.digest.as_slice()).bind(OWNER).fetch_optional(&mut *tx).await?;
    fresh.ok_or(AppError::Classified(
        StatusCode::PRECONDITION_REQUIRED,
        "Подтвердите вход в разделе «Безопасность» и повторите действие.",
        "admin_step_up",
    ))?;
    Ok(tx)
}
pub async fn list(
    State(s): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
) -> Result<Response, AppError> {
    owner(actor)?;
    let rows: Vec<(Uuid,String,String,bool,bool,bool,bool,Option<i16>)>=sqlx::query_as("SELECT u.id,u.username,coalesce(u.email,''),u.admin_password_only,u.password_hash IS NOT NULL,
    EXISTS(SELECT 1 FROM user_passkeys k WHERE k.user_id=u.id),
    EXISTS(SELECT 1 FROM admin_access_grants g WHERE g.user_id=u.id AND expires_at>now()) OR EXISTS(SELECT 1 FROM admin_key_codes k WHERE k.user_id=u.id AND kind='setup' AND expires_at>now()),u.staff_fee_bps
    FROM users u WHERE role_code='superadmin' AND NOT is_anonymized ORDER BY (u.id=$1) DESC,u.username").bind(OWNER).fetch_all(&s.db).await?;
    let rows = rows
        .into_iter()
        .map(
            |(id, name, email, password_only, active, key, outstanding, fee)| StaffAccessRow {
                id: id.to_string(),
                owner: id == OWNER,
                name,
                email,
                password_only,
                active,
                key,
                outstanding,
                fee: fee
                    .map(|v| format!("{:.2}", f32::from(v) / 100.0))
                    .unwrap_or_default(),
            },
        )
        .collect();
    Ok(session::no_store(HtmlTemplate(AdminAccessList {
        lang,
        rows,
    })))
}
pub async fn verify(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
    h: HeaderMap,
) -> Result<Response, AppError> {
    let json = h.get("accept").is_some_and(|v| v == "application/json");
    if json {
        owner(a)?;
        if sqlx::query_scalar::<_,Uuid>(MANAGEMENT_PROOF).bind(a.digest.as_slice()).bind(OWNER).fetch_optional(&s.db).await?.is_some() {
            return Ok(Json(serde_json::json!({"ready":true})).into_response());
        }
    }
    if json && a.password_only {
        return Ok(Json(serde_json::json!({"ready":false,"method":"password"})).into_response());
    }
    let token = passwords::issue_token()?;
    let hash = passwords::token_hash(&token)
        .ok_or_else(|| anyhow::anyhow!("generated admin verification token failed hash"))?;
    let result=sqlx::query("INSERT INTO admin_pending_auth(token_hash,user_id,auth_epoch,purpose,expires_at,parent_session)
    SELECT $1,u.id,u.auth_epoch,'verify',now()+interval '5 minutes',$2 FROM users u JOIN admin_sessions s ON s.user_id=u.id WHERE u.id=$3 AND s.token_hash=$2 AND s.expires_at>now() AND EXISTS(SELECT 1 FROM user_passkeys WHERE user_id=u.id)")
        .bind(hash.as_slice()).bind(a.digest.as_slice()).bind(a.user_id).execute(&s.db).await?;
    if result.rows_affected() != 1 {
        return Err(bad("Сначала привяжите ключ доступа."));
    }
    let cookie = Kind::AdminPending.cookie(&s, token, Duration::from_secs(300));
    if json {
        session::with_cookie(Json(serde_json::json!({"ready":false})), cookie)
    } else {
        session::redirect("/admin/passkey", cookie)
    }
}
#[derive(Deserialize)]
pub struct Create {
    login: String,
    mode: Mode,
    delivery: Delivery,
    #[serde(default)]
    email: String,
}
#[derive(Copy, Clone, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Mode {
    Key,
    Password,
}
#[derive(Copy, Clone, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Delivery {
    Copy,
    Mail,
}
fn address(raw: &str, delivery: Delivery) -> Result<Option<String>, AppError> {
    if raw.trim().is_empty() && delivery == Delivery::Copy {
        return Ok(None);
    }
    Ok(Some(mail::email_address(raw).ok_or_else(|| {
        bad("Укажите корректный адрес для письма.")
    })?))
}
fn conflict() -> AppError {
    bad("Этот логин или адрес уже занят. Выберите другой для администратора.")
}
pub async fn create(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
    Form(f): Form<Create>,
) -> Result<Response, AppError> {
    let mut tx = management(&s, a).await?;
    let login = f.login.trim().to_ascii_lowercase();
    if !(3..=64).contains(&login.len())
        || !login.bytes().all(|v| {
            v.is_ascii_lowercase() || v.is_ascii_digit() || matches!(v, b'_' | b'-' | b'.')
        })
    {
        return Err(bad(
            "Логин — от 3 до 64 латинских букв, цифр или знаков . _ -.",
        ));
    }
    let email = address(&f.email, f.delivery)?;
    let id:Option<Uuid>=sqlx::query_scalar("INSERT INTO users(username,display_name,email,role_code,ref_code,admin_password_only,is_seller,seller_status)
      SELECT $1,$1,$2,'superadmin',replace(uuidv7()::text,'-',''),$3,true,'approved' WHERE NOT EXISTS(SELECT 1 FROM users WHERE lower(username)=$1 OR lower(btrim(email))=$2)
      ON CONFLICT DO NOTHING RETURNING id").bind(&login).bind(&email).bind(matches!(f.mode,Mode::Password)).fetch_optional(&mut *tx).await?;
    let id = id.ok_or_else(conflict)?;
    audited(&mut tx, OWNER, id, "create").await?;
    grant(&s, tx, id, true, email, f.delivery).await
}
async fn clear_grants(tx: &mut Tx<'_>, id: Uuid) -> Result<(), AppError> {
    sqlx::query("DELETE FROM admin_access_grants WHERE user_id=$1")
        .bind(id)
        .execute(&mut **tx)
        .await?;
    sqlx::query("DELETE FROM admin_key_codes WHERE user_id=$1 AND kind='setup'")
        .bind(id)
        .execute(&mut **tx)
        .await?;
    Ok(())
}
async fn clear_sessions(tx: &mut Tx<'_>, id: Uuid) -> Result<(), AppError> {
    sqlx::query("DELETE FROM admin_sessions WHERE user_id=$1")
        .bind(id)
        .execute(&mut **tx)
        .await?;
    sqlx::query("DELETE FROM admin_pending_auth WHERE user_id=$1")
        .bind(id)
        .execute(&mut **tx)
        .await?;
    Ok(())
}
async fn grant(
    s: &AppState,
    mut tx: Tx<'_>,
    id: Uuid,
    invite: bool,
    email: Option<String>,
    delivery: Delivery,
) -> Result<Response, AppError> {
    let token = passwords::issue_token()?;
    let hash = passwords::token_hash(&token)
        .ok_or_else(|| anyhow::anyhow!("generated admin grant token failed hash"))?;
    clear_grants(&mut tx, id).await?;
    let purpose = if invite { "invite" } else { "recover" };
    sqlx::query("INSERT INTO admin_access_grants(user_id,token_hash,auth_epoch,purpose,expires_at)
        SELECT id,$2,auth_epoch,$3,now()+CASE WHEN $3='invite' THEN interval '24 hours' ELSE interval '15 minutes' END FROM users WHERE id=$1")
        .bind(id).bind(hash.as_slice()).bind(purpose).execute(&mut *tx).await?;
    audited(&mut tx, OWNER, id, purpose).await?;
    tx.commit().await?;
    let mut url = s
        .config
        .primary_origin
        .join("/admin/access")
        .map_err(anyhow::Error::from)?;
    url.set_fragment(Some(&token));
    let ttl = if invite {
        "24 часа"
    } else {
        "15 минут"
    };
    if delivery == Delivery::Mail {
        let email = email.ok_or_else(|| bad("Укажите адрес для письма."))?;
        let sent = mail::send_admin_access(&s.config.primary_origin, &email, &url, invite)
            .await
            .is_ok();
        if !sent {
            sqlx::query("DELETE FROM admin_access_grants WHERE user_id=$1 AND token_hash=$2")
                .bind(id)
                .bind(hash.as_slice())
                .execute(&s.db)
                .await?;
        }
        let mut tx = s.db.begin().await?;
        audited(
            &mut tx,
            OWNER,
            id,
            if sent { "mail_accepted" } else { "mail_failed" },
        )
        .await?;
        tx.commit().await?;
        return Ok(result(
            if sent {
                "Письмо передано почтовому серверу"
            } else {
                "Отправить письмо не удалось"
            },
            if sent {
                &email
            } else {
                "Вернитесь в список и выпустите новую ссылку. Вы можете передать её лично."
            },
            "",
            "",
        ));
    }
    Ok(result(
        if invite {
            "Приглашение готово"
        } else {
            "Ссылка для восстановления готова"
        },
        ttl,
        url.as_str(),
        "Скопировать ссылку",
    ))
}
fn result(title: &str, note: &str, secret: &str, label: &str) -> Response {
    session::no_store(HtmlTemplate(AdminAccessResult {
        lang: "ru".into(),
        title: title.into(),
        note: note.into(),
        secret: secret.into(),
        label: label.into(),
    }))
}
#[derive(Deserialize)]
pub struct Change {
    action: Action,
    delivery: Option<Delivery>,
    #[serde(default)]
    email: String,
    mode: Option<Mode>,
    percent: Option<String>,
}
#[derive(Copy, Clone, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    Issue,
    Revoke,
    Fee,
    Mode,
    Code,
}
pub async fn change(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
    Path(id): Path<Uuid>,
    Form(f): Form<Change>,
) -> Result<Response, AppError> {
    let mut tx = management(&s, a).await?;
    if id == OWNER && !matches!(f.action, Action::Mode) {
        return Err(AppError::Forbidden);
    }
    let (active,old,email):(bool,bool,Option<String>)=sqlx::query_as("SELECT password_hash IS NOT NULL,admin_password_only,email FROM users WHERE id=$1 AND role_code='superadmin' AND NOT is_anonymized FOR UPDATE")
        .bind(id).fetch_optional(&mut *tx).await?.ok_or(AppError::NotFound)?;
    match f.action {
        Action::Issue => {
            let delivery = f
                .delivery
                .ok_or_else(|| bad("Выберите способ передачи ссылки."))?;
            let email = if delivery == Delivery::Mail {
                let input = address(&f.email, delivery)?
                    .ok_or_else(|| bad("Укажите адрес для письма."))?;
                if email
                    .as_ref()
                    .is_some_and(|stored| !stored.eq_ignore_ascii_case(&input))
                {
                    return Err(bad("Введите почту этого администратора."));
                }
                if sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS(SELECT 1 FROM users WHERE id<>$1 AND lower(btrim(email))=$2)",
                )
                .bind(id)
                .bind(&input)
                .fetch_one(&mut *tx)
                .await?
                {
                    return Err(conflict());
                }
                Some(input)
            } else {
                None
            };
            return grant(&s, tx, id, !active, email, delivery).await;
        }
        Action::Revoke => {
            clear_grants(&mut tx, id).await?;
            audited(&mut tx, OWNER, id, "revoke").await?;
        }
        Action::Fee => {
            let percent = f.percent.as_deref().ok_or_else(|| AppError::BadRequest("Укажите ставку или оставьте поле пустым для общего тарифа.".into()))?.trim().replace(',', ".");
            let bps = staff_rate(&percent)?;
            sqlx::query("UPDATE users SET staff_fee_bps=$2, updated_at=now() WHERE id=$1")
                .bind(id)
                .bind(bps)
                .execute(&mut *tx)
                .await?;
            audited(
                &mut tx,
                OWNER,
                id,
                &format!(
                    "commission:{}",
                    bps.map_or_else(|| "default".into(), |v| v.to_string())
                ),
            )
            .await?;
        }
        Action::Mode => {
            let only = matches!(
                f.mode.ok_or_else(|| bad("Выберите способ входа."))?,
                Mode::Password
            );
            if old != only {
                if id == OWNER
                    && !only
                    && !sqlx::query_scalar::<_, bool>(
                        "SELECT EXISTS(SELECT 1 FROM user_passkeys WHERE user_id=$1)",
                    )
                    .bind(id)
                    .fetch_one(&mut *tx)
                    .await?
                {
                    return Err(bad("Сначала добавьте свой ключ в разделе «Безопасность»."));
                }
                sqlx::query(
                    "UPDATE users SET admin_password_only=$2,auth_epoch=auth_epoch+1 WHERE id=$1",
                )
                .bind(id)
                .bind(only)
                .execute(&mut *tx)
                .await?;
                clear_grants(&mut tx, id).await?;
                clear_sessions(&mut tx, id).await?;
                audited(
                    &mut tx,
                    OWNER,
                    id,
                    if only {
                        "password_only"
                    } else {
                        "key_required"
                    },
                )
                .await?;
                let has_key = sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS(SELECT 1 FROM user_passkeys WHERE user_id=$1)",
                )
                .bind(id)
                .fetch_one(&mut *tx)
                .await?;
                if !active {
                    return grant(&s, tx, id, true, None, Delivery::Copy).await;
                }
                if !only && !has_key {
                    return code(tx, id).await;
                }
            }
        }
        Action::Code => {
            if !active || old {
                return Err(bad(
                    "Код нужен администратору с паролем и обязательным ключом.",
                ));
            }
            return code(tx, id).await;
        }
    }
    tx.commit().await?;
    Ok(Redirect::to(LIST).into_response())
}
async fn code(mut tx: Tx<'_>, id: Uuid) -> Result<Response, AppError> {
    clear_grants(&mut tx, id).await?;
    let token = passwords::issue_token()?;
    let hash = passwords::token_hash(&token)
        .ok_or_else(|| anyhow::anyhow!("generated admin setup code failed hash"))?;
    sqlx::query("INSERT INTO admin_key_codes VALUES($1,$2,'setup',now()+interval '15 minutes')")
        .bind(hash.as_slice())
        .bind(id)
        .execute(&mut *tx)
        .await?;
    audited(&mut tx, OWNER, id, "setup_code").await?;
    tx.commit().await?;
    Ok(result(
        "Код привязки готов",
        "Действует 15 минут. Администратор вводит его после пароля при привязке нового ключа.",
        &token,
        "Скопировать код",
    ))
}
pub async fn accept_page() -> Response {
    session::no_store(HtmlTemplate(AdminAccessAccept { lang: "ru".into() }))
}
#[derive(Deserialize)]
pub struct Accept {
    token: String,
    password: String,
    confirm: String,
}
pub async fn accept(
    State(s): State<AppState>,
    h: HeaderMap,
    Form(f): Form<Accept>,
) -> Result<Response, AppError> {
    auth::require_same_origin(&s, &h)?;
    let digest = passwords::token_hash(&f.token).ok_or_else(expired)?;
    if f.password.chars().count() < 16
        || f.password.len() > passwords::MAX_PASSWORD_BYTES
        || f.password != f.confirm
    {
        return Err(bad("Введите два одинаковых пароля длиной от 16 символов."));
    }
    let id: Uuid = sqlx::query_scalar(
        "SELECT user_id FROM admin_access_grants WHERE token_hash=$1 AND expires_at>now()",
    )
    .bind(digest.as_slice())
    .fetch_optional(&s.db)
    .await?
    .ok_or_else(expired)?;
    let hash = passwords::customer_password(&s, f.password).await?;
    let mut tx = s.db.begin().await?;
    let (only,epoch):(bool,i64)=sqlx::query_as("SELECT admin_password_only,auth_epoch FROM users WHERE id=$1 AND id<>$2 AND role_code='superadmin' AND NOT is_anonymized FOR UPDATE").bind(id).bind(OWNER).fetch_optional(&mut *tx).await?.ok_or_else(expired)?;
    if only {
        consume(&mut tx, id, &digest, &hash).await?;
        for q in [
            "DELETE FROM staff_identities WHERE user_id=$1",
            "DELETE FROM user_passkeys WHERE user_id=$1",
            "DELETE FROM admin_key_codes WHERE user_id=$1",
        ] {
            sqlx::query(sqlx::AssertSqlSafe(q))
                .bind(id)
                .execute(&mut *tx)
                .await?;
        }
        clear_sessions(&mut tx, id).await?;
        let token = auth::new_admin_session(&mut tx, id, auth::Factor::Password).await?;
        tx.commit().await?;
        return auth::logged_in(&s, token);
    }
    let pending = passwords::issue_token()?;
    let pending_hash = passwords::token_hash(&pending)
        .ok_or_else(|| anyhow::anyhow!("generated pending auth token failed hash"))?;
    let result=sqlx::query("INSERT INTO admin_pending_auth(token_hash,user_id,auth_epoch,purpose,expires_at,grant_hash,new_password_hash)
        SELECT $1,user_id,auth_epoch,'access',least(expires_at,now()+interval '5 minutes'),token_hash,$2 FROM admin_access_grants WHERE user_id=$3 AND auth_epoch=$4 AND token_hash=$5 AND expires_at>now()")
        .bind(pending_hash.as_slice()).bind(hash).bind(id).bind(epoch).bind(digest.as_slice()).execute(&mut *tx).await?;
    if result.rows_affected() != 1 {
        return Err(expired());
    }
    tx.commit().await?;
    session::redirect(
        "/admin/passkey",
        Kind::AdminPending.cookie(&s, pending, Duration::from_secs(300)),
    )
}
pub(super) async fn consume(
    tx: &mut Tx<'_>,
    id: Uuid,
    digest: &[u8],
    password: &str,
) -> Result<(), AppError> {
    let purpose:Option<String>=sqlx::query_scalar("DELETE FROM admin_access_grants g USING users u WHERE g.user_id=$1 AND g.token_hash=$2 AND g.expires_at>clock_timestamp() AND u.id=g.user_id AND u.auth_epoch=g.auth_epoch AND u.id<>$3 RETURNING g.purpose")
        .bind(id).bind(digest).bind(OWNER).fetch_optional(&mut **tx).await?;
    let purpose = purpose.ok_or_else(expired)?;
    sqlx::query(
        "UPDATE users SET password_hash=$2,auth_epoch=auth_epoch+1,updated_at=now() WHERE id=$1",
    )
    .bind(id)
    .bind(password)
    .execute(&mut **tx)
    .await?;
    audited(
        tx,
        id,
        id,
        if purpose == "invite" {
            "activated"
        } else {
            "recovered"
        },
    )
    .await
}

fn staff_rate(percent: &str) -> Result<Option<i16>, AppError> {
    if percent.is_empty() {
        return Ok(None);
    }
    let invalid = || bad("Укажите процент от 0 до 50 с точностью до сотых.");
    let (whole, frac) = percent.split_once('.').unwrap_or((percent, ""));
    if whole.len() > 2
        || whole.is_empty()
        || frac.len() > 2
        || !whole
            .bytes()
            .chain(frac.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return Err(invalid());
    }
    let bps = whole.parse::<i16>().map_err(|_| invalid())? * 100
        + format!("{frac:0<2}")
            .parse::<i16>()
            .map_err(|_| invalid())?;
    if bps > 5000 {
        return Err(invalid());
    }
    Ok(Some(bps))
}
