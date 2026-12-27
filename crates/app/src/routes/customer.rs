use std::time::Duration;

use axum::{
    Form,
    extract::{Extension, Query, State},
    http::{HeaderMap, StatusCode},
    response::{Redirect, Response},
};
use miropencart_templates::{
    AccountLicenseView, AccountSubscriptionView, CustomerAccountTemplate, CustomerEntryTemplate,
    Kopecks,
};
use serde::Deserialize;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::{
    auth::require_same_origin,
    oauth,
    session::{self, Kind},
};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    services::{
        auth::{self, issue_token, token_hash},
        mail,
    },
    state::AppState,
};

const TTL: Duration = Duration::from_secs(30 * 24 * 60 * 60);
const REGISTER_SENT: &str = "Дальше — почта. Проверьте входящие. Если письма нет, загляните в «Спам» — оно иногда выбирает живописный маршрут.";
const RESET_SENT: &str = "Проверьте почту. Письмо со ссылкой может попасть в «Спам».";
const INVALID_LOGIN: &str =
    "Проверьте email и пароль. Для входа по почте адрес должен быть подтверждён.";

#[derive(Clone, sqlx::FromRow)]
pub struct Customer {
    pub id: Uuid,
    pub email: Option<String>,
    pub email_verified: bool,
    pub photo: String,
    pub display_name: String,
    pub has_password: bool,
    pub fresh: bool,
    pub auth_epoch: i64,
    pub is_seller: bool,
    pub dm_email_notifications: bool,
    #[sqlx(skip)]
    pub digest: [u8; 32],
}

tokio::task_local! { pub static PAGE_CUSTOMER: Option<Customer>; }

pub async fn current(state: &AppState, headers: &HeaderMap) -> Result<Option<Customer>, AppError> {
    if let Ok(customer) = PAGE_CUSTOMER.try_with(Clone::clone) {
        return Ok(customer);
    }
    let Some(digest) = Kind::Customer.digest(state, headers) else {
        return Ok(None);
    };
    let user = sqlx::query_as::<_,Customer>(
        "SELECT u.id, u.email, u.email_verified_at IS NOT NULL AS email_verified, u.display_name,coalesce(u.photo_id::text,'') AS photo,
                u.password_hash IS NOT NULL AS has_password, s.fresh_until > now() AS fresh, u.auth_epoch,
                (u.is_seller AND u.seller_status='approved') AS is_seller,
                u.dm_email_notifications
         FROM customer_sessions s JOIN users u ON u.id=s.user_id
         WHERE s.token_hash=$1 AND s.expires_at>now() AND u.role_code IN ('buyer','seller')
           AND NOT u.is_anonymized AND NOT u.is_ai_bot",
    )
    .bind(digest.as_slice()).fetch_optional(&state.db).await?;
    Ok(user.map(|user| Customer { digest, ..user }))
}

pub(super) async fn issue_session(
    tx: &mut Transaction<'_, Postgres>,
    user: Uuid,
) -> Result<String, AppError> {
    let token = issue_token()?;
    let digest = token_hash(&token).ok_or(AppError::Forbidden)?;
    sqlx::query(
        "INSERT INTO customer_sessions VALUES ($1,$2,now()+interval '10 minutes',now()+interval '30 days')"
    ).bind(digest.as_slice()).bind(user).execute(&mut **tx).await?;
    Ok(token)
}

pub(super) fn account_redirect(state: &AppState, token: String) -> Result<Response, AppError> {
    account_redirect_to(state, token, "/account")
}

pub(super) fn account_redirect_to(state: &AppState, token: String, path: &str) -> Result<Response, AppError> {
    let lang = crate::i18n::PAGE.try_with(|page| page.locale.clone()).unwrap_or_else(|_| "ru".into());
    session::redirect(&miropencart_templates::locale::path(&lang, path), Kind::Customer.cookie(state, token, TTL))
}

pub(super) async fn entry(
    state: &AppState,
    lang: String,
    mode: &'static str,
    email: String,
    note: &'static str,
    token: String,
) -> Result<Response, AppError> {
    let (yandex, vk, sber) = if matches!(mode, "login" | "register") {
        oauth::buttons(state, mode == "register").await?
    } else {
        (false, false, false)
    };
    let mut response = session::no_store(HtmlTemplate(CustomerEntryTemplate {
        lang,
        mode,
        email,
        note,
        token,
        yandex,
        vk,
        sber,
        email_links: mode == "login" && super::email_access::has_domains(state).await?,
    }));
    if note == INVALID_LOGIN {response.extensions_mut().insert(crate::monitor::Cause("credentials"));}
    Ok(response)
}

#[derive(Deserialize)]
pub struct NoticeQuery {
    orders_page:Option<u32>,library_page:Option<u32>,
    notice: Option<String>,
    next: Option<String>,
}

pub async fn login(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Query(query): Query<NoticeQuery>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let next = query.next.as_deref().and_then(checkout_slug);
    let exchange = query.next.as_deref().and_then(exchange_return);
    if current(&state, &headers).await?.is_some() {
        if let Some((_,path))=&exchange {
            return Ok(session::no_store(Redirect::to(&miropencart_templates::locale::path(&lang,path))));
        }
        return Ok(session::no_store(Redirect::to(next
            .map(|slug|format!("/checkout/{slug}")).as_deref().unwrap_or("/account"))));
    }
    let note = match query.notice.as_deref() {
        Some("link") => "Войдите в существующий аккаунт и привяжите этот способ входа в кабинете.",
        Some("reset") => "Пароль обновлён. Теперь можно войти.",
        Some("oauth") => {
            "Вход через провайдера не завершён. Начните заново или выберите вход по почте."
        }
        _ => "",
    };
    let mut response = entry(&state, lang, "login", String::new(), note, String::new()).await?;
    if let Some((target,_))=exchange {
        session::append_cookie(&mut response,Kind::ForumReturn.clear(&state))?;
        session::append_cookie(&mut response,Kind::AuthorReturn.clear(&state))?;
        session::append_cookie(&mut response,Kind::ExchangeReturn.cookie(&state,target.into(),Duration::from_secs(900)))?;
    } else if Kind::ExchangeReturn.value(&state,&headers).is_some(){
        session::append_cookie(&mut response,Kind::ExchangeReturn.clear(&state))?;
    }
    if let Some(slug) = next {
        session::append_cookie(&mut response,Kind::ForumReturn.clear(&state))?;
        if Kind::AuthorReturn.value(&state, &headers).is_some() { session::append_cookie(&mut response,Kind::AuthorReturn.clear(&state))?; }
        session::append_cookie(&mut response,Kind::CheckoutReturn.cookie(&state,slug.into(),Duration::from_secs(30*60)))?;
    }
    Ok(response)
}

// Only internal destinations. Never redirect directly to a query or cookie value.
fn exchange_return(path: &str) -> Option<(&str,String)> {
    if path=="/exchange" || path=="/exchange/new" {return Some(("new","/exchange/new".into()))}
    let slug=path.strip_prefix("/exchange/tasks/")?;
    (!slug.is_empty() && slug.len()<=80 && slug.bytes().all(|b|b.is_ascii_lowercase() || b.is_ascii_digit() || b==b'-') && slug!="new")
        .then(||(slug,format!("/exchange/tasks/{slug}#bid-submit-form")))
}

#[test]
fn exchange_navigation_only_allows_local_tasks(){
    assert!(exchange_return("/exchange").is_some());
    assert!(exchange_return("/exchange/new").is_some());
    assert!(exchange_return("/exchange/tasks/task-123").is_some());
    for path in ["//example.com","/exchange/tasks/..","/exchange/tasks/new","/exchange/tasks/abc?next=evil","/exchange/tasks/x/y"] {
        assert!(exchange_return(path).is_none());
    }
}

fn checkout_slug(path: &str) -> Option<&str> {
    let slug = path.strip_prefix("/checkout/")?;
    (!slug.is_empty() && slug.len()<=80 &&
        slug.bytes().all(|b|b.is_ascii_lowercase() || b.is_ascii_digit() || b==b'-')).then_some(slug)
}

pub async fn register(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
) -> Result<Response, AppError> {
    entry(&state, lang, "register", String::new(), "", String::new()).await
}

pub async fn forgot(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
) -> Result<Response, AppError> {
    entry(&state, lang, "forgot", String::new(), "", String::new()).await
}

#[derive(Deserialize)]
pub struct LoginForm {
    email: String,
    password: String,
}

pub async fn login_post(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
    Form(form): Form<LoginForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let Some(email) = mail::email_address(&form.email) else {
        return entry(
            &state,
            lang,
            "login",
            String::new(),
            INVALID_LOGIN,
            String::new(),
        )
        .await;
    };
    if form.password.len() > auth::MAX_PASSWORD_BYTES
        || !auth::permit(&state.db, "customer-password", &email, 10, 600).await?
    {
        return entry(&state, lang, "login", email, INVALID_LOGIN, String::new()).await;
    }
    let row: Option<(Uuid, Option<String>, i64)> = sqlx::query_as(
        "SELECT id,password_hash,auth_epoch FROM users
         WHERE lower(btrim(email))=$1 AND email_verified_at IS NOT NULL
           AND role_code IN ('buyer','seller') AND NOT is_anonymized AND NOT is_ai_bot",
    )
    .bind(&email)
    .fetch_optional(&state.db)
    .await?;
    let valid = auth::check_password(
        &state,
        form.password,
        row.as_ref().and_then(|row| row.1.clone()),
    )
    .await?;
    let Some((id, _, epoch)) = row.filter(|_| valid) else {
        return entry(&state, lang, "login", email, INVALID_LOGIN, String::new()).await;
    };
    let mut tx = state.db.begin().await?;
    let guard: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM users WHERE id=$1 AND auth_epoch=$2 AND role_code IN ('buyer','seller') AND NOT is_anonymized FOR SHARE"
    ).bind(id).bind(epoch).fetch_optional(&mut *tx).await?;
    if guard.is_none() {
        return Err(AppError::Unauthorized);
    }
    if let Some(old) = Kind::Customer.digest(&state, &headers) {
        sqlx::query("DELETE FROM customer_sessions WHERE token_hash=$1")
            .bind(old.as_slice())
            .execute(&mut *tx)
            .await?;
    }
    let token = issue_session(&mut tx, id).await?;
    tx.commit().await?;
    account_redirect(&state, token)
}

#[derive(Deserialize)]
pub struct RequestMail {
    email: String,
    #[serde(default)]
    display_name: String,
}

pub async fn register_post(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
    Form(form): Form<RequestMail>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let email = valid_address(&form.email)?;
    let name = form.display_name.trim();
    if !(1..=80).contains(&name.chars().count()) {
        return Err(AppError::BadRequest("Укажите имя до 80 символов.".into()));
    }
    if auth::permit(&state.db, "customer-register", &email, 2, 900).await?
        && permit_mail_source(&state, &headers).await?
        && !email_occupied(&state, &email).await?
    {
        mail_action(&state, "register", &email, name, None, &lang).await?;
    }
    entry(&state, lang, "message", String::new(), REGISTER_SENT, String::new()).await
}

pub async fn forgot_post(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
    Form(form): Form<RequestMail>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let email = valid_address(&form.email)?;
    if auth::permit(&state.db, "customer-reset", &email, 2, 900).await?
        && permit_mail_source(&state, &headers).await?
    {
        let user: Option<(Uuid,i64)> = sqlx::query_as(
            "SELECT id,auth_epoch FROM users WHERE lower(btrim(email))=$1 AND email_verified_at IS NOT NULL
             AND role_code IN ('buyer','seller') AND NOT is_anonymized AND NOT is_ai_bot"
        ).bind(&email).fetch_optional(&state.db).await?;
        if let Some(user) = user {
            mail_action(&state, "reset", &email, "", Some(user), &lang).await?;
        }
    }
    entry(&state, lang, "message", String::new(), RESET_SENT, String::new()).await
}

pub async fn add_email(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
    Form(form): Form<RequestMail>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let user = fresh(&state, &headers).await?;
    let email = valid_address(&form.email)?;
    if !user.email_verified && auth::permit(&state.db, "customer-add-email", &email, 2, 900).await?
        && permit_mail_source(&state, &headers).await?
    {
        if email_occupied(&state, &email).await? && user.email.as_deref() != Some(&email) {
            return entry(
                &state,
                lang,
                "message",
                String::new(),
                "Этот адрес занят. Войдите в существующий аккаунт, чтобы привязать способ входа.",
                String::new(),
            )
            .await;
        }
        mail_action(
            &state,
            "add_email",
            &email,
            "",
            Some((user.id, user.auth_epoch)),
            &lang,
        )
        .await?;
    }
    entry(&state, lang, "message", String::new(), RESET_SENT, String::new()).await
}

async fn email_occupied(state: &AppState, email: &str) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM users WHERE lower(btrim(email))=$1)")
        .bind(email)
        .fetch_one(&state.db)
        .await
}

fn valid_address(email: &str) -> Result<String, AppError> {
    mail::email_address(email)
        .ok_or_else(|| AppError::BadRequest("Укажите корректный email.".into()))
}

pub(super) async fn permit_mail_source(state: &AppState, headers: &HeaderMap) -> Result<bool, AppError> {
    if std::env::var("TRUST_PROXY_REAL_IP").as_deref() != Ok("1") {
        return Ok(true);
    }
    let Some(address) = headers.get("x-real-ip").and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<std::net::IpAddr>().ok()) else {
        return Ok(true);
    };
    Ok(auth::permit(&state.db, "customer-email-source", &address.to_canonical().to_string(), 12, 900).await?)
}

async fn mail_action(
    state: &AppState,
    purpose: &str,
    email: &str,
    name: &str,
    user: Option<(Uuid, i64)>,
    lang: &str,
) -> Result<(), AppError> {
    if !auth::permit(&state.db, "customer-email-total", "", 60, 60).await? {
        return Ok(());
    }
    let token = issue_token()?;
    let digest = token_hash(&token).ok_or(AppError::Forbidden)?;
    sqlx::query("DELETE FROM customer_email_actions WHERE expires_at<=now()")
        .execute(&state.db)
        .await?;
    sqlx::query(
        "INSERT INTO customer_email_actions VALUES ($1,$2,$3,$4,$5,$6,now()+interval '30 minutes')",
    )
    .bind(digest.as_slice())
    .bind(purpose)
    .bind(email)
    .bind(name)
    .bind(user.map(|u| u.0))
    .bind(user.map(|u| u.1))
    .execute(&state.db)
    .await?;
    let action = match purpose {
        "reset" => mail::AccountAction::Reset,
        "add_email" => mail::AccountAction::AddAddress,
        _ => mail::AccountAction::Register,
    };
    if mail::send_action(
        &state.config.primary_origin,
        email,
        action,
        &token,
        lang,
    )
    .await
    .is_err()
    {
        sqlx::query("DELETE FROM customer_email_actions WHERE token_hash=$1")
            .bind(digest.as_slice())
            .execute(&state.db)
            .await?;
        tracing::warn!("Не удалось доставить письмо аккаунта. Проверьте конфигурацию SMTP.");
    }
    Ok(())
}

#[derive(Deserialize)]
pub struct TokenQuery {
    pub(super) token: String,
}

pub async fn email_form(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Query(query): Query<TokenQuery>,
) -> Result<Response, AppError> {
    let digest = token_hash(&query.token).ok_or(AppError::NotFound)?;
    if !pending_email_action(&state, &digest).await? {
        return Err(AppError::NotFound);
    }
    entry(&state, lang, "finish", String::new(), "", query.token).await
}

async fn pending_email_action(state: &AppState, digest: &[u8; 32]) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM customer_email_actions WHERE token_hash=$1 AND expires_at>now())")
        .bind(digest.as_slice()).fetch_one(&state.db).await
}

#[derive(Deserialize)]
pub struct FinishForm {
    token: String,
    password: String,
    confirmation: String,
}

pub async fn email_finish(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
    Form(form): Form<FinishForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let digest = token_hash(&form.token).ok_or(AppError::NotFound)?;
    let actor = current(&state, &headers).await?;
    // Check an opaque token before running the expensive password hash. Consume it under a row lock later.
    if !pending_email_action(&state, &digest).await? {
        return Err(AppError::NotFound);
    }
    let note = if form.password != form.confirmation {
        Some("Пароли не совпадают.")
    } else if !auth::valid_customer_password(&form.password) {
        Some("Проверьте требования к паролю.")
    } else {
        None
    };
    if let Some(note) = note {
        let mut response = entry(&state, lang, "finish", String::new(), note, form.token).await?;
        *response.status_mut() = StatusCode::UNPROCESSABLE_ENTITY;
        return Ok(response);
    }
    let password = auth::customer_password(&state, form.password).await?;
    let mut tx = state.db.begin().await?;
    let (purpose, email, name, user, epoch): (String, String, String, Option<Uuid>, Option<i64>) =
        sqlx::query_as(
            "DELETE FROM customer_email_actions WHERE token_hash=$1 AND expires_at>now()
         RETURNING purpose,email,display_name,user_id,auth_epoch",
        )
        .bind(digest.as_slice())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(AppError::NotFound)?;
    let id: Uuid = match purpose.as_str() {
        "register" => sqlx::query_scalar(
            "WITH new_user AS (SELECT uuidv7() AS id)
             INSERT INTO users (id,username,ref_code,email,email_verified_at,password_hash,display_name)
             SELECT id,'customer_'||id,id::text,$1,now(),$2,$3 FROM new_user
             ON CONFLICT DO NOTHING RETURNING id",
        ).bind(&email).bind(&password).bind(name).fetch_optional(&mut *tx).await?
         .ok_or_else(|| AppError::BadRequest("Email уже используется. Войдите или восстановите пароль.".into()))?,
        "add_email" => {
            if !actor.as_ref().is_some_and(|actor| Some(actor.id) == user && actor.fresh) {
                return Err(AppError::Unauthorized);
            }
            let occupied: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM users WHERE lower(btrim(email))=$1 AND id<>$2)")
                .bind(&email).bind(user).fetch_one(&mut *tx).await?;
            if occupied { return Err(AppError::BadRequest("Этот адрес уже используется другим аккаунтом.".into())); }
            sqlx::query_scalar(
                "UPDATE users SET email=$3,email_verified_at=now(),password_hash=$4,auth_epoch=auth_epoch+1,updated_at=now()
                 WHERE id=$1 AND auth_epoch=$2 AND email_verified_at IS NULL AND role_code IN ('buyer','seller')
                   AND NOT is_anonymized RETURNING id",
            ).bind(user).bind(epoch).bind(email).bind(password).fetch_optional(&mut *tx).await?.ok_or(AppError::Forbidden)?
        }
        "reset" => sqlx::query_scalar(
            "UPDATE users SET password_hash=$4,auth_epoch=auth_epoch+1,updated_at=now()
             WHERE id=$1 AND auth_epoch=$2 AND lower(btrim(email))=$3 AND email_verified_at IS NOT NULL
               AND role_code IN ('buyer','seller') AND NOT is_anonymized RETURNING id",
        ).bind(user).bind(epoch).bind(email).bind(password).fetch_optional(&mut *tx).await?.ok_or(AppError::NotFound)?,
        _ => return Err(AppError::Forbidden),
    };
    sqlx::query("DELETE FROM customer_email_actions WHERE user_id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM customer_sessions WHERE user_id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    if purpose == "reset" {
        tx.commit().await?;
        return session::redirect(&miropencart_templates::locale::path(&lang, "/auth/login?notice=reset"), Kind::Customer.clear(&state));
    }
    if let Some(previous) = actor.filter(|actor| actor.id != id) {
        sqlx::query("DELETE FROM customer_sessions WHERE token_hash=$1")
            .bind(previous.digest.as_slice())
            .execute(&mut *tx)
            .await?;
    }
    let token = issue_session(&mut tx, id).await?;
    tx.commit().await?;
    account_redirect(&state, token)
}

pub(super) async fn fresh(state: &AppState, headers: &HeaderMap) -> Result<Customer, AppError> {
    current(state, headers)
        .await?
        .filter(|user| user.fresh)
        .ok_or(AppError::Unauthorized)
}

pub async fn account(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Query(query): Query<NoticeQuery>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let Some(user) = current(&state, &headers).await? else {
        return Ok(session::no_store(Redirect::to(&miropencart_templates::locale::path(&lang, "/auth/login"))));
    };
    if let Some(path) = Kind::ForumReturn.value(&state,&headers).and_then(|v|super::forum::return_path(&v)) {
        return session::redirect(&miropencart_templates::locale::path(&lang,&path),Kind::ForumReturn.clear(&state));
    }
    if Kind::AuthorReturn.value(&state, &headers).as_deref() == Some("apply") {
        return session::redirect(&miropencart_templates::locale::path(&lang,"/authors/apply"), Kind::AuthorReturn.clear(&state));
    }
    if let Some(code)=Kind::ExchangeReturn.value(&state,&headers) {
        let path=if code=="new" {"/exchange".to_owned()} else {format!("/exchange/tasks/{code}")};
        if let Some((_,target))=exchange_return(&path) {
            return session::redirect(&miropencart_templates::locale::path(&lang,&target),Kind::ExchangeReturn.clear(&state));
        }
    }
    let checkout = Kind::CheckoutReturn.value(&state,&headers).and_then(|slug| {
        let path = format!("/checkout/{slug}");
        checkout_slug(&path).map(|_| slug)
    });
    let orders_page = query.orders_page.unwrap_or(1).clamp(1, 100000);
    let library_page = query.library_page.unwrap_or(1).clamp(1, 100000);
    let needs_suggested_email = user.email.is_none();
    let (
        [yandex, vk, sber],
        links,
        suggested,
        domain_pairs,
        (library, library_more),
        purchases,
        outstanding,
        raw_licenses,
        raw_subscriptions,
    ) = tokio::try_join!(
        oauth::availability_list(&state, false),
        async {
            sqlx::query_scalar::<_, String>("SELECT provider FROM oauth_accounts WHERE user_id=$1")
                .bind(user.id)
                .fetch_all(&state.db)
                .await
                .map_err(AppError::from)
        },
        async {
            if needs_suggested_email {
                sqlx::query_scalar::<_, String>(
                    "SELECT a.email FROM oauth_accounts a JOIN customer_oauth_config c ON c.provider=a.provider
                     WHERE a.user_id=$1 AND a.email IS NOT NULL AND c.request_email
                     ORDER BY a.created_at DESC LIMIT 1",
                )
                .bind(user.id)
                .fetch_optional(&state.db)
                .await
                .map_err(AppError::from)
            } else {
                Ok(None)
            }
        },
        domain_pairs(&state,user.id,None),
        super::activity::library(&state, user.id, &lang, library_page),
        async {
            sqlx::query_as::<_, (Uuid, String, String, bool, i64, String)>(
                "SELECT o.id,l.title,CASE WHEN o.status='pending' AND (c.checked_at IS NOT NULL OR c.checked_transaction_id IS NOT NULL) THEN 'checking'
                 WHEN o.status='pending' AND c.expires_at<=clock_timestamp() THEN 'expired' ELSE o.status END,
                 coalesce(c.is_test,b.is_test,true),o.total_kopecks,to_char(o.created_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI')
                 FROM orders o LEFT JOIN cloudpayments_orders c ON c.order_id=o.id
                 LEFT JOIN business_orders b ON b.order_id=o.id
                 JOIN LATERAL (SELECT string_agg(m.title, ' · ' ORDER BY i.receipt_position,i.id) title
                    FROM order_items i JOIN modules m ON m.id=i.module_id WHERE i.order_id=o.id) l ON l.title IS NOT NULL
                 WHERE o.buyer_id=$1 AND (c.order_id IS NOT NULL OR b.order_id IS NOT NULL) ORDER BY o.created_at DESC,o.id DESC LIMIT 21 OFFSET $2",
            )
            .bind(user.id).bind(i64::from(orders_page - 1) * 20).fetch_all(&state.db).await.map_err(AppError::from)
        },
        async {
            sqlx::query_as::<_,(Uuid,String,Option<String>,String,i64,String,bool,bool)>(
                "SELECT o.id,l.title,l.cover,l.domains,o.total_kopecks,to_char(c.expires_at AT TIME ZONE 'Europe/Moscow','DD.MM HH24:MI'),
                 c.checked_at IS NOT NULL OR c.checked_transaction_id IS NOT NULL,c.is_test
                 FROM orders o JOIN cloudpayments_orders c ON c.order_id=o.id
                 JOIN LATERAL (SELECT string_agg(m.title,' · ' ORDER BY i.receipt_position,i.id) title,
                    (array_agg(m.cover_url ORDER BY i.receipt_position,i.id))[1] cover,
                    coalesce(string_agg(i.bound_domains[1] || coalesce(' · тестовый ' || (i.license_domains->0->>'test'),''),', ' ORDER BY i.receipt_position,i.id),'') domains
                    FROM order_items i JOIN modules m ON m.id=i.module_id WHERE i.order_id=o.id) l ON l.title IS NOT NULL
                 WHERE o.buyer_id=$1 AND o.status='pending' AND (c.expires_at>clock_timestamp() OR c.checked_at IS NOT NULL OR c.checked_transaction_id IS NOT NULL)
                 ORDER BY o.created_at DESC,o.id DESC LIMIT 3")
            .bind(user.id)
            .fetch_all(&state.db)
            .await
            .map_err(AppError::from)
        },
        async {
            sqlx::query_as::<_, (Uuid, String, String, String, Vec<u8>, String, Option<String>, Option<String>, i16, i16, bool)>(
                "SELECT g.id, m.title, m.slug, g.license_key_masked, g.license_key_cipher, g.status, g.main_domain, g.test_domain,
                        g.domain_changes_used, m.max_domain_changes,i.test_copy
                 FROM license_grants g JOIN order_items i ON i.id=g.order_item_id
                 JOIN modules m ON m.id = g.module_id
                 WHERE g.buyer_id = $1 AND g.status <> 'revoked'
                 ORDER BY g.created_at DESC LIMIT 50",
            )
            .bind(user.id)
            .fetch_all(&state.db)
            .await
            .map_err(AppError::from)
        },
        async {
            sqlx::query_as::<_, (Uuid, String, String, String, String, String, String, i64, String, bool, bool, String, String, bool, bool)>(
                "SELECT s.id, m.title, m.slug, p.title, p.billing_model, p.interval_unit, s.status, s.price_kopecks,
                        to_char(s.current_period_end AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY'),
                        NOT s.auto_renew, s.auto_renew, s.card_last4, s.last_charge_error,
                        (s.status IN ('paused', 'canceled') AND s.current_period_end > now()) AS can_resume,
                        (s.status <> 'pending_payment') AS can_renew
                 FROM module_subscriptions s
                 JOIN module_subscription_plans p ON p.id = s.plan_id
                 JOIN modules m ON m.id = s.module_id
                 WHERE s.buyer_id = $1
                 ORDER BY s.created_at DESC LIMIT 30",
            )
            .bind(user.id)
            .fetch_all(&state.db)
            .await
            .map_err(AppError::from)
        },
    )?;
    let yandex_linked = links.iter().any(|name| name == "yandex");
    let vk_linked = links.iter().any(|name| name == "vk");
    let sber_linked = links.iter().any(|name| name == "sber");
    let note = match query.notice.as_deref() {
        Some("linked") => "Способ входа привязан.",
        Some("unlinked") => "Способ входа отвязан.",
        Some("confirm") => "Сначала подтвердите личность.",
        Some("confirmed") => "Личность подтверждена.",
        Some("invalid") => "Не удалось подтвердить вход. Проверьте способ входа.",
        Some("last") => "Оставьте хотя бы один доступный способ входа.",
        Some("dm_email_saved") => "Настройка уведомлений о сообщениях сохранена.",
        Some("domain_assigned") => "Домен привязан, лицензия активирована и вебхук отправлен автору.",
        Some("domain_transfer_submitted") => "Запрос на перенос домена обработан.",
        Some("subscription_updated") => "Статус подписки обновлён.",
        Some("subscription_paused") => "Подписка поставлена на паузу. Автопродление остановлено, доступ сохраняется до конца оплаченного периода.",
        Some("subscription_canceled") => "Автопродление отменено. Доступ сохраняется до конца оплаченного периода.",
        Some("subscription_resumed") => "Подписка возобновлена. Для автоматических списаний подтвердите оплату при следующем продлении.",
        Some("subscription_auto_off") => "Автопродление отключено. Текущий оплаченный период остаётся активным.",
        Some("subscription_expired") => "Срок оплаченного периода истёк — нажмите «Продлить сейчас» для оплаты нового периода.",
        Some("subscription_pay_unavailable") => "Оплата продления временно недоступна: эквайринг ещё не настроен.",
        _ => "",
    };
    let orders_more=purchases.len()>20;
    let purchases = purchases.into_iter().take(20).map(|(id,title,status,sandbox,total,date)| {
        let status = match status.as_str() {
            "checking"=>"Проверяем платёж", "expired"=>"Срок оплаты истёк", "paid" => "Оплачен", "refunded" => "Возвращён", "pending" => "Ожидает оплаты",
            "failed" => "Оплата отклонена", _ => "Отменён",
        };
        (id.to_string(),title,status,sandbox,Kopecks(total),date)
    }).collect();
    let licenses = raw_licenses
        .into_iter()
        .map(
            |(id, module_title, module_slug, masked, sealed, status, main_domain, test_domain, domain_changes_used, max_domain_changes,test_copy)| {
                let status_label = match status.as_str() {
                    "pending_domain" => "Ждёт указания домена",
                    "active" => "Активна",
                    "grace" => "Льготный период (grace)",
                    "suspended" => "Приостановлена",
                    _ => "Закрыта",
                };
                AccountLicenseView {
                    id: id.to_string(),
                    module_title,
                    module_slug,
                    license_key: crate::services::licensing_hub::buyer_key(&sealed).unwrap_or(masked),
                    status,
                    status_label,
                    main_domain: main_domain.unwrap_or_default(),
                    test_copy, test_domain: test_domain.unwrap_or_default(),
                    domain_changes_used,
                    max_domain_changes,
                }
            },
        )
        .collect();
    let sub_ids: Vec<Uuid> = raw_subscriptions.iter().map(|r| r.0).collect();
    let mut inv_by_sub: std::collections::HashMap<Uuid, Vec<miropencart_templates::AccountSubscriptionInvoiceView>> =
        std::collections::HashMap::new();
    if !sub_ids.is_empty() {
        let inv_rows: Vec<(Uuid, Uuid, i32, String, String, i64, String, String, Option<String>)> =
            sqlx::query_as(
                "SELECT subscription_id, id, cycle_number, kind, status, amount_kopecks,
                        to_char(period_start AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY') || '–' ||
                        to_char((period_end - interval '1 microsecond') AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY'),
                        fiscal_receipt_status, fiscal_receipt_url
                 FROM subscription_invoices
                 WHERE subscription_id = ANY($1)
                 ORDER BY created_at DESC LIMIT 60",
            )
            .bind(&sub_ids)
            .fetch_all(&state.db)
            .await
            .unwrap_or_default();
        for (sid, inv_id, cycle, kind, st, amt, p_label, f_st, f_url) in inv_rows {
            let kind_label = match kind.as_str() {
                "initial" => "Оформление",
                "manual_renewal" => "Продление",
                _ => "Автопродление",
            };
            let st_label = match st.as_str() {
                "pending" => "Ожидает оплаты",
                "paid" => "Оплачен",
                "failed" => "Отклонён",
                "refunded" => "Возвращён",
                _ => "В обработке",
            };
            let entry = inv_by_sub.entry(sid).or_default();
            if entry.len() < 5 {
                entry.push(miropencart_templates::AccountSubscriptionInvoiceView {
                    id: inv_id.to_string(),
                    cycle,
                    kind_label,
                    status: st,
                    status_label: st_label,
                    amount: Kopecks(amt),
                    period_label: p_label,
                    fiscal_label: crate::services::subscription_billing::fiscal_status_label_ru(&f_st),
                    receipt_url: f_url.unwrap_or_default(),
                });
            }
        }
    }
    let subscriptions = raw_subscriptions
        .into_iter()
        .map(
            |(id, module_title, module_slug, plan_title, billing_model, interval_unit, status, price_kopecks, period_end, cancel_at_period_end, auto_renew, card_last4, last_error, can_resume, can_renew)| {
                let sb_label = crate::services::subscription_billing::status_label_ru(&status);
                let model_label = crate::services::subscription_billing::model_label_ru(&billing_model);
                let interval_label = crate::services::subscription_billing::interval_label_ru(&interval_unit);
                let can_manage = matches!(status.as_str(), "trialing" | "active" | "past_due");
                let invoices = inv_by_sub.remove(&id).unwrap_or_default();
                AccountSubscriptionView {
                    id: id.to_string(),
                    module_title,
                    module_slug,
                    plan_title,
                    billing_model,
                    model_label,
                    interval_label,
                    status,
                    status_label: sb_label,
                    price_kopecks: Kopecks(price_kopecks),
                    period_end,
                    cancel_at_period_end,
                    auto_renew,
                    card_last4,
                    last_error,
                    can_resume,
                    can_renew,
                    can_manage,
                    invoices,
                }
            },
        )
        .collect();
    let seller = user.is_seller;
    Ok(session::no_store(HtmlTemplate(CustomerAccountTemplate {
        lang,
        display_name: user.display_name,
        email: user.email.or(suggested).unwrap_or_default(),
        verified: user.email_verified,
        has_password: user.has_password,
        fresh: user.fresh,
        yandex_enabled: yandex.ready(),
        vk_enabled: vk.ready(),
        sber_enabled: sber.ready(),
        provider_status: [yandex.message(), vk.message(), sber.message()],
        yandex_linked,
        vk_linked,
        sber_linked,
        note,
        outstanding:outstanding.into_iter().map(|(id,title,cover,domains,total,until,checking,test)|
            miropencart_templates::AccountPayment{id:id.to_string(),title,cover:super::cloud_checkout::cover_path(cover),domains,total:Kopecks(total),until,checking,test}).collect(),
        domain_pairs, purchases,library,library_more,orders_more,library_page,orders_page,
        licenses,
        subscriptions,
        seller,
        checkout,
        dm_email_notifications: user.dm_email_notifications,
    })))
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct DmEmailPrefForm {
    dm_email_notifications: Option<String>,
}

pub async fn save_dm_email_pref(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<DmEmailPrefForm>,
) -> Result<Response, AppError> {
    use axum::response::IntoResponse;
    require_same_origin(&state, &headers)?;
    let user = current(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    let enabled = form.dm_email_notifications.is_some();
    sqlx::query("UPDATE users SET dm_email_notifications = $2, updated_at = now() WHERE id = $1")
        .bind(user.id)
        .bind(enabled)
        .execute(&state.db)
        .await?;
    if headers.get("hx-request").and_then(|v| v.to_str().ok()) == Some("true") {
        let mut resp = StatusCode::NO_CONTENT.into_response();
        let msg = if enabled {
            "Уведомления о сообщениях на почту включены"
        } else {
            "Уведомления о сообщениях на почту отключены"
        };
        if let Ok(val) = axum::http::HeaderValue::from_str(
            &serde_json::json!({ "miro:toast": { "message": msg, "tone": "success" } }).to_string(),
        ) {
            resp.headers_mut()
                .insert(axum::http::HeaderName::from_static("hx-trigger"), val);
        }
        return Ok(session::no_store(resp));
    }
    Ok(Redirect::to("/account?notice=dm_email_saved").into_response())
}

#[derive(Deserialize)]
pub struct ConfirmForm {
    password: String,
}

pub async fn confirm(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<ConfirmForm>,
) -> Result<Redirect, AppError> {
    require_same_origin(&state, &headers)?;
    let user = current(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    if form.password.len() > auth::MAX_PASSWORD_BYTES
        || !auth::permit(&state.db, "customer-confirm", &user.id.to_string(), 10, 600).await?
    {
        return Ok(Redirect::to("/account?notice=invalid"));
    }
    let hash: Option<String> = sqlx::query_scalar(
        "SELECT password_hash FROM users WHERE id=$1 AND email_verified_at IS NOT NULL",
    )
    .bind(user.id)
    .fetch_optional(&state.db)
    .await?
    .flatten();
    if !auth::check_password(&state, form.password, hash).await? {
        return Ok(Redirect::to("/account?notice=invalid"));
    }
    confirm_session(&state, &user).await?;
    Ok(Redirect::to("/account?notice=confirmed"))
}

pub(super) async fn confirm_session(state: &AppState, user: &Customer) -> Result<(), AppError> {
    sqlx::query("UPDATE customer_sessions SET fresh_until=now()+interval '10 minutes' WHERE token_hash=$1 AND expires_at>now()")
        .bind(user.digest.as_slice()).execute(&state.db).await?;
    Ok(())
}

pub async fn logout(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    if let Some(digest) = Kind::Customer.digest(&state, &headers) {
        sqlx::query("DELETE FROM customer_sessions WHERE token_hash=$1")
            .bind(digest.as_slice())
            .execute(&state.db)
            .await?;
    }
    session::redirect("/auth/login", Kind::Customer.clear(&state))
}

fn test_issuers(state: &AppState) -> Vec<&str> {
    state.config.activation_issuers.iter()
        .filter(|(_, issuer)| issuer.test_domains)
        .map(|(sku, _)| sku.as_str()).collect()
}

pub(super) async fn domain_pairs(state: &AppState, buyer: Uuid, order: Option<Uuid>)
    -> Result<Vec<miropencart_templates::DomainPair>, AppError>
{
    let rows = sqlx::query_as::<_, (Uuid, Uuid, String, String, String, bool, bool, bool)>(
        "SELECT i.id,o.id,m.title,d.main,coalesce(d.test,''),
           coalesce(m.activation_sku=ANY($3) AND i.test_copy
             AND o.status='paid' AND i.refunded_by IS NULL AND NOT c.is_test AND NOT c.smoke
             AND NOT i.builtin_license AND d.test IS NULL AND EXISTS (SELECT FROM marketplace_activation_events a
                 WHERE a.item_id=i.id AND a.domain=d.main AND a.kind='grant'),false),
           i.refunded_by IS NOT NULL OR o.status='refunded',
           EXISTS(SELECT FROM marketplace_activation_events a WHERE a.item_id=i.id
               AND a.domain=d.test AND a.kind='grant' AND a.delivered_at IS NULL)
         FROM orders o JOIN order_items i ON i.order_id=o.id JOIN modules m ON m.id=i.module_id
         LEFT JOIN cloudpayments_orders c ON c.order_id=o.id
         CROSS JOIN LATERAL jsonb_to_recordset(i.license_domains) d(main text,test text)
         WHERE o.buyer_id=$1 AND d.main IS NOT NULL AND
           (o.id=$2 OR ($2 IS NULL AND o.status='paid' AND i.refunded_by IS NULL
               AND NOT c.is_test AND NOT c.smoke AND m.activation_sku IS NOT NULL AND NOT i.builtin_license))
         ORDER BY o.created_at DESC,i.receipt_position,i.id,d.main LIMIT 100")
        .bind(buyer).bind(order).bind(test_issuers(state)).fetch_all(&state.db).await?;
    Ok(rows.into_iter().map(|(id,order,title,main,test,can_add,returned,waiting)|
        miropencart_templates::DomainPair {id:id.to_string(),order:order.to_string(),title,main,test,can_add,returned,waiting}).collect())
}

#[derive(Deserialize)]
pub struct TestDomainForm {
    main: String,
    test: String,
    confirm: String,
}

pub async fn add_test_domain(
    State(state): State<AppState>,
    axum::extract::Path(item): axum::extract::Path<Uuid>,
    headers: HeaderMap,
    Form(form): Form<TestDomainForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let buyer=current(&state,&headers).await?.ok_or(AppError::Unauthorized)?;
    let order=attach_test(&state,buyer.id,item,form).await?;
    if headers.contains_key("x-miro-binding") {
        return Ok(session::no_store(axum::Json(serde_json::json!({"order":order}))));
    }
    Ok(session::no_store(Redirect::to(&format!("/account/orders/{order}#domains"))))
}

async fn attach_test(state:&AppState,buyer:Uuid,item:Uuid,form:TestDomainForm)->Result<Uuid,AppError>{
    let main=super::cloud_checkout::parse_domain(&form.main)?;
    let test=super::cloud_checkout::parse_domain(form.test.trim())?;
    if main==test || form.confirm!="yes" {
        return Err(AppError::BadRequest("Подтвердите отдельный адрес тестовой копии.".into()));
    }
    let mut tx=state.db.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
        .bind(buyer.to_string()).execute(&mut *tx).await?;
    // Take the order lock before its line, as in the refund path.
    let order:Uuid=sqlx::query_scalar(
        "SELECT o.id FROM orders o JOIN order_items i ON i.order_id=o.id
         JOIN cloudpayments_orders c ON c.order_id=o.id JOIN modules m ON m.id=i.module_id
         WHERE i.id=$1 AND o.buyer_id=$2 AND o.status='paid' AND NOT c.is_test AND NOT c.smoke
           AND m.activation_sku=ANY($3) AND i.test_copy
           AND i.refunded_by IS NULL AND NOT i.builtin_license
           AND EXISTS(SELECT FROM marketplace_activation_events a WHERE a.item_id=i.id AND a.domain=$4 AND a.kind='grant')
         FOR UPDATE OF o")
        .bind(item).bind(buyer).bind(test_issuers(state)).bind(&main)
        .fetch_optional(&mut *tx).await?.ok_or(AppError::NotFound)?;
    let updated=sqlx::query(
        "UPDATE order_items i SET license_domains=jsonb_set(i.license_domains,
           ARRAY[(d.n-1)::text,'test'],to_jsonb($3::text))
         FROM order_items x CROSS JOIN LATERAL jsonb_array_elements(x.license_domains) WITH ORDINALITY d(pair,n)
         WHERE i.id=$1 AND x.id=i.id AND i.refunded_by IS NULL AND d.pair->>'main'=$2
           AND d.pair->>'test' IS NULL AND $2=ANY(i.bound_domains)
           AND NOT EXISTS(SELECT FROM order_items j CROSS JOIN LATERAL jsonb_array_elements(j.license_domains) p
                WHERE j.order_id=i.order_id AND j.module_id=i.module_id AND $3 IN (p->>'main',p->>'test'))")
        .bind(item).bind(&main).bind(&test).execute(&mut *tx).await?;
    if updated.rows_affected()!=1 {
        return Err(AppError::BadRequest("Адрес уже занят или тестовый домен привязан. Обновите заказ.".into()));
    }
    sqlx::query("INSERT INTO marketplace_activation_events(item_id,domain,kind) VALUES($1,$2,'grant')")
        .bind(item).bind(&test).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(order)
}
