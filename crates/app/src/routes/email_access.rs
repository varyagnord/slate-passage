use std::time::Duration;

use axum::{
    Form,
    extract::{Extension, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Redirect, Response},
};
use serde::Deserialize;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::{
    auth::require_same_origin,
    customer::{self, TokenQuery},
    oauth,
    session::{self, Kind},
};
use crate::{
    error::AppError,
    i18n::ActiveLang,
    services::{auth, mail},
    state::AppState,
};

pub(super) const TTL: Duration = Duration::from_secs(30 * 60);
const SENT: &str = "Проверьте почту. Письмо со ссылкой может попасть в «Спам».";
const EXPIRED: &str = "Ссылка устарела или уже использована.";
const SOCIAL_BROWSER: &str =
    "Чтобы привязать соцвход, откройте ссылку в браузере, где начали вход.";
const ACCOUNT_OPEN: &str =
    "У вас уже открыт другой кабинет. Выйдите из него и снова откройте ссылку.";

pub(super) async fn domains(state: &AppState) -> sqlx::Result<(i64, Vec<String>)> {
    sqlx::query_as("SELECT revision,domains FROM customer_email_login_settings WHERE singleton")
        .fetch_one(&state.db)
        .await
}

pub(super) async fn has_domains(state: &AppState) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT cardinality(domains)>0 FROM customer_email_login_settings WHERE singleton",
    )
    .fetch_one(&state.db)
    .await
}

fn allowed(email: &str, domains: &[String]) -> bool {
    email
        .rsplit_once('@')
        .is_some_and(|(_, domain)| domains.iter().any(|entry| entry == domain))
}

fn domain_list(input: &str) -> Option<Vec<String>> {
    let mut domains = Vec::new();
    for domain in input
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|value| !value.is_empty())
    {
        let domain = domain.to_ascii_lowercase();
        if domain.len() > 253
            || !domain.contains('.')
            || !domain.split('.').all(|label| {
                (1..=63).contains(&label.len())
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
        {
            return None;
        }
        domains.push(domain);
    }
    domains.sort_unstable();
    domains.dedup();
    (domains.len() <= 256).then_some(domains)
}

#[derive(Deserialize)]
pub struct DomainForm {
    revision: i64,
    domains: String,
}

pub async fn save_domains(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<DomainForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let domains = domain_list(&form.domains).ok_or_else(|| {
        AppError::BadRequest("Укажите до 256 точных доменов, например yandex.ru. Для кириллических доменов используйте Punycode.".into())
    })?;
    let mut tx = state.db.begin().await?;
    if sqlx::query("UPDATE customer_email_login_settings SET domains=$1,revision=revision+1 WHERE singleton AND revision=$2")
        .bind(&domains).bind(form.revision).execute(&mut *tx).await?.rows_affected() == 0
    {
        return Ok((StatusCode::CONFLICT, "Список уже изменился. Обновите страницу.").into_response());
    }
    sqlx::query("DELETE FROM customer_email_signins WHERE user_id IS NOT NULL AND NOT (substring(email FROM '[^@]+$')=ANY($1))")
        .bind(&domains).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Redirect::to("/admin/auth?saved=true").into_response())
}

#[derive(Deserialize)]
pub struct EmailForm {
    email: String,
}

pub async fn login_page(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    if customer::current(&state, &headers).await?.is_some() {
        return Ok(session::no_store(Redirect::to("/account")));
    }
    if !has_domains(&state).await? {
        return Ok(session::no_store(Redirect::to("/auth/login")));
    }
    customer::entry(
        &state,
        lang,
        "email_login",
        String::new(),
        "",
        String::new(),
    )
    .await
}

pub async fn request_login(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
    Form(form): Form<EmailForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let email = valid_address(&form.email)?;
    if customer::current(&state, &headers).await?.is_some() {
        return Ok(session::no_store(Redirect::to("/account")));
    }
    let (_, domains) = domains(&state).await?;
    if !allowed(&email, &domains) {
        return customer::entry(
            &state,
            lang,
            "email_login",
            email,
            "Для этого домена доступен вход с паролем или через привязанный сервис.",
            String::new(),
        )
        .await;
    }
    let browser = auth::issue_token()?;
    let browser_hash = auth::token_hash(&browser).ok_or(AppError::Forbidden)?;
    if permit(&state, &headers, &email).await? {
        let token = auth::issue_token()?;
        let digest = auth::token_hash(&token).ok_or(AppError::Forbidden)?;
        let mut tx = state.db.begin().await?;
        let domains = locked_domains(&mut tx).await?;
        if allowed(&email, &domains) && sqlx::query(
            "INSERT INTO customer_email_signins (token_hash,browser_hash,email,user_id,auth_epoch,expires_at)
             SELECT $1,$2,$3,id,auth_epoch,now()+interval '30 minutes' FROM users
             WHERE lower(btrim(email))=$3 AND email_verified_at IS NOT NULL
               AND role_code IN ('buyer','seller') AND NOT is_anonymized AND NOT is_ai_bot",
        ).bind(digest.as_slice()).bind(browser_hash.as_slice()).bind(&email)
            .execute(&mut *tx).await?.rows_affected() == 1
        {
            tx.commit().await?;
            deliver(&state, &email, mail::AccountAction::SignIn, &token, &digest, &lang).await?;
        }
    }
    let mut response =
        customer::entry(&state, lang, "message", String::new(), SENT, String::new()).await?;
    session::append_cookie(&mut response, Kind::EmailLogin.cookie(&state, browser, TTL))?;
    Ok(response)
}

pub async fn social_page(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let pending = social_browser(&state, &headers).await?;
    match pending {
        Some((_, suggested)) => {
            customer::entry(
                &state,
                lang,
                "social_email",
                suggested.unwrap_or_default(),
                "",
                String::new(),
            )
            .await
        }
        None => {
            customer::entry(
                &state,
                lang,
                "message",
                String::new(),
                SOCIAL_BROWSER,
                String::new(),
            )
            .await
        }
    }
}

pub async fn request_social(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
    Form(form): Form<EmailForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let email = valid_address(&form.email)?;
    let Some((browser, _)) = social_browser(&state, &headers).await? else {
        return customer::entry(
            &state,
            lang,
            "message",
            String::new(),
            SOCIAL_BROWSER,
            String::new(),
        )
        .await;
    };
    if permit(&state, &headers, &email).await? {
        let token = auth::issue_token()?;
        let digest = auth::token_hash(&token).ok_or(AppError::Forbidden)?;
        if sqlx::query(
            "WITH pending AS (
                 UPDATE customer_oauth_email_pending p SET email=$3 FROM customer_oauth_config c
                 WHERE p.browser_hash=$2 AND p.expires_at>now() AND c.provider=p.provider
                   AND c.client_id=p.client_id AND c.revision=p.config_revision AND c.enabled AND c.auto_register
                 RETURNING p.browser_hash,p.expires_at
             )
             INSERT INTO customer_email_signins (token_hash,browser_hash,email,oauth_browser_hash,expires_at)
             SELECT $1,browser_hash,$3,browser_hash,expires_at FROM pending",
        ).bind(digest.as_slice()).bind(browser.as_slice()).bind(&email)
            .execute(&state.db).await?.rows_affected() == 1
        {
            deliver(&state, &email, mail::AccountAction::ConnectProvider, &token, &digest, &lang).await?;
        }
    }
    customer::entry(&state, lang, "social_sent", email, SENT, String::new()).await
}

async fn social_browser(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<Option<([u8; 32], Option<String>)>, AppError> {
    let Some(browser) = Kind::OAuthEmail.digest(state, headers) else {
        return Ok(None);
    };
    let email: Option<Option<String>> = sqlx::query_scalar(
        "SELECT p.email FROM customer_oauth_email_pending p JOIN customer_oauth_config c ON c.provider=p.provider
         WHERE p.browser_hash=$1 AND p.expires_at>now() AND c.client_id=p.client_id
           AND c.revision=p.config_revision AND c.enabled AND c.auto_register",
    ).bind(browser.as_slice()).fetch_optional(&state.db).await?;
    Ok(email.map(|address| (browser, address)))
}

fn valid_address(email: &str) -> Result<String, AppError> {
    mail::email_address(email)
        .ok_or_else(|| AppError::BadRequest("Укажите корректный email.".into()))
}

async fn permit(state: &AppState, headers: &HeaderMap, email: &str) -> Result<bool, AppError> {
    if !customer::permit_mail_source(state, headers).await?
        || !auth::permit(&state.db, "customer-email-access", email, 2, 900).await?
        || !auth::permit(&state.db, "customer-email-total", "", 60, 60).await?
    {
        return Ok(false);
    }
    sqlx::query("DELETE FROM customer_email_signins WHERE expires_at<=now()")
        .execute(&state.db)
        .await?;
    Ok(true)
}

async fn deliver(
    state: &AppState,
    email: &str,
    action: mail::AccountAction,
    token: &str,
    digest: &[u8; 32],
    lang: &str,
) -> Result<(), AppError> {
    if mail::send_action(&state.config.primary_origin, email, action, token, lang)
        .await
        .is_err()
    {
        sqlx::query("DELETE FROM customer_email_signins WHERE token_hash=$1")
            .bind(digest.as_slice())
            .execute(&state.db)
            .await?;
        tracing::warn!("Не удалось доставить письмо для входа в аккаунт.");
    }
    Ok(())
}

#[derive(sqlx::FromRow)]
struct SignIn {
    email: String,
    user_id: Option<Uuid>,
    auth_epoch: Option<i64>,
    oauth_browser_hash: Option<Vec<u8>>,
}

impl SignIn {
    fn kind(&self) -> Kind {
        if self.oauth_browser_hash.is_some() {
            Kind::OAuthEmail
        } else {
            Kind::EmailLogin
        }
    }
}

async fn sign_in(state: &AppState, token: &str) -> Result<Option<([u8; 32], SignIn)>, AppError> {
    let Some(digest) = auth::token_hash(token) else {
        return Ok(None);
    };
    let sign_in: Option<SignIn> = sqlx::query_as(
        "SELECT email,user_id,auth_epoch,oauth_browser_hash
         FROM customer_email_signins WHERE token_hash=$1 AND expires_at>now()",
    )
    .bind(digest.as_slice())
    .fetch_optional(&state.db)
    .await?;
    Ok(sign_in.map(|link| (digest, link)))
}

fn browser_notice(link: &SignIn, state: &AppState, headers: &HeaderMap) -> Option<&'static str> {
    let oauth_browser = link.oauth_browser_hash.as_deref()?;
    let same_browser = Kind::OAuthEmail
        .digest(state, headers)
        .is_some_and(|digest| digest.as_slice() == oauth_browser);
    (!same_browser).then_some(SOCIAL_BROWSER)
}

async fn existing_account(
    state: &AppState,
    headers: &HeaderMap,
    link: &SignIn,
    lang: &str,
) -> Result<Option<Response>, AppError> {
    let Some(actor) = customer::current(state, headers).await? else {
        return Ok(None);
    };
    if Some(actor.id) == link.user_id {
        return Ok(Some(session::no_store(Redirect::to(
            &miropencart_templates::locale::path(lang, "/account"),
        ))));
    }
    Ok(Some(
        customer::entry(
            state,
            lang.to_owned(),
            "message",
            String::new(),
            ACCOUNT_OPEN,
            String::new(),
        )
        .await?,
    ))
}

async fn invalid_link(
    state: &AppState,
    lang: String,
    notice: &'static str,
) -> Result<Response, AppError> {
    let mode = if notice == EXPIRED {
        "email_expired"
    } else {
        "message"
    };
    let mut res = customer::entry(state, lang, mode, String::new(), notice, String::new()).await?;
    if notice == EXPIRED {
        *res.status_mut() = StatusCode::GONE;
        res.extensions_mut().insert(crate::recovery::RecoveryForm);
        res.extensions_mut().insert(crate::monitor::Cause("expired"));
    }
    Ok(res)
}

pub async fn confirmation(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
    Query(query): Query<TokenQuery>,
) -> Result<Response, AppError> {
    let Some((_, link)) = sign_in(&state, &query.token).await? else {
        return invalid_link(&state, lang, EXPIRED).await;
    };
    if let Some(notice) = browser_notice(&link, &state, &headers) {
        return invalid_link(&state, lang, notice).await;
    }
    if let Some(response) = existing_account(&state, &headers, &link, &lang).await? {
        return Ok(response);
    }
    let mut response =
        customer::entry(&state, lang, "email_confirm", link.email, "", query.token).await?;
    // Send only the site origin so browsers preserve the POST Origin without leaking the token.
    response.headers_mut().insert(
        axum::http::header::REFERRER_POLICY,
        axum::http::HeaderValue::from_static("origin"),
    );
    Ok(response)
}

async fn locked_domains(tx: &mut Transaction<'_, Postgres>) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar(
        "SELECT domains FROM customer_email_login_settings WHERE singleton FOR SHARE",
    )
    .fetch_one(&mut **tx)
    .await
}

pub async fn confirm(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
    Form(form): Form<TokenQuery>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let Some((digest, link)) = sign_in(&state, &form.token).await? else {
        return invalid_link(&state, lang, EXPIRED).await;
    };
    if let Some(notice) = browser_notice(&link, &state, &headers) {
        return invalid_link(&state, lang, notice).await;
    }
    if let Some(response) = existing_account(&state, &headers, &link, &lang).await? {
        return Ok(response);
    }
    let mut tx = state.db.begin().await?;
    let (user, linked) = if let Some(browser) = &link.oauth_browser_hash {
        let Some(result) = oauth::finish_email_link(&mut tx, &digest, browser, &link.email).await?
        else {
            tx.commit().await?;
            return session::redirect("/auth/login?notice=link", Kind::OAuthEmail.clear(&state));
        };
        result
    } else {
        let domains = locked_domains(&mut tx).await?;
        if !allowed(&link.email, &domains)
            || sqlx::query(
                "DELETE FROM customer_email_signins WHERE token_hash=$1 AND expires_at>now()",
            )
            .bind(digest.as_slice())
            .execute(&mut *tx)
            .await?
            .rows_affected()
                == 0
        {
            return invalid_link(&state, lang, EXPIRED).await;
        }
        let user: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM users WHERE id=$1 AND auth_epoch=$2 AND lower(btrim(email))=$3
               AND email_verified_at IS NOT NULL AND role_code IN ('buyer','seller')
               AND NOT is_anonymized AND NOT is_ai_bot FOR SHARE",
        )
        .bind(link.user_id)
        .bind(link.auth_epoch)
        .bind(&link.email)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(user) = user else {
            tx.commit().await?;
            return invalid_link(&state, lang, EXPIRED).await;
        };
        (user, false)
    };
    let token = customer::issue_session(&mut tx, user).await?;
    tx.commit().await?;
    let path = if linked {
        "/account?notice=linked"
    } else {
        "/account"
    };
    let mut response = customer::account_redirect_to(&state, token, path)?;
    session::append_cookie(&mut response, link.kind().clear(&state))?;
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_domains_are_normalized_and_reject_wildcards() {
        let entries = domain_list("vk.ru, Mail.RU\nmail.ru\nxn--e1afmkfd.xn--p1ai").unwrap();
        assert_eq!(entries, ["mail.ru", "vk.ru", "xn--e1afmkfd.xn--p1ai"]);
        assert!(allowed("name@mail.ru", &entries));
        assert!(!allowed("name@mx.mail.ru", &entries));
        assert!(!allowed("name@mail.ru.example", &entries));
        for invalid in [
            "*.mail.ru",
            "https://mail.ru",
            "name@mail.ru",
            "mail..ru",
            "-mail.ru",
            "mail",
        ] {
            assert!(domain_list(invalid).is_none());
        }
    }
}
