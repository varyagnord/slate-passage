use std::time::Duration;

use axum::{
    Form,
    extract::{Extension, Multipart, Path, Query, State},
    http::HeaderMap,
    response::{IntoResponse, Redirect, Response},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use miropencart_templates::{OAuthSettingsTemplate, ProviderSettingsView, RussianCaCertView};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use url::Url;
use uuid::Uuid;

use super::{
    auth::require_same_origin,
    customer, email_access,
    session::{self, Kind},
};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    services::{
        auth::{issue_token, token_hash},
        mail, oauth_secret, sber_identity,
    },
    state::AppState,
};

const SBER_TOKEN_ENDPOINT: &str = "https://oauth.sber.ru/ru/prod/tokens/v2/oidc";

const TTL: Duration = Duration::from_secs(600);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Provider {
    Yandex,
    Vk,
    Sber,
}

impl Provider {
    fn parse(name: &str) -> Result<Self, AppError> {
        match name {
            "yandex" => Ok(Self::Yandex),
            "vk" => Ok(Self::Vk),
            "sber" => Ok(Self::Sber),
            _ => Err(AppError::NotFound),
        }
    }
    fn code(self) -> &'static str {
        match self {
            Self::Yandex => "yandex",
            Self::Vk => "vk",
            Self::Sber => "sber",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Yandex => "Яндекс ID",
            Self::Vk => "VK ID",
            Self::Sber => "Сбер ID",
        }
    }
    fn callback(self, state: &AppState) -> Url {
        let mut url = state.config.primary_origin.clone();
        url.set_path(&format!("/auth/{}/callback", self.code()));
        url
    }
    fn endpoints(self, state: &AppState) -> Result<(Url, Url, Url), AppError> {
        let origin = &state.config.primary_origin;
        // A loopback-only fake provider enables end-to-end testing without live credentials.
        if cfg!(debug_assertions)
            && origin.scheme() == "http"
            && matches!(origin.host_str(), Some("localhost" | "127.0.0.1"))
            && let Ok(value) = std::env::var("DEV_OAUTH_MOCK_ORIGIN")
        {
            let mock = Url::parse(&value).map_err(anyhow::Error::from)?;
            if mock.scheme() == "http"
                && mock.host_str() == Some("127.0.0.1")
                && mock.path() == "/"
                && mock.username().is_empty()
                && mock.password().is_none()
            {
                let base = format!("{}/", self.code());
                return Ok((
                    mock.join(&format!("{base}authorize"))
                        .map_err(anyhow::Error::from)?,
                    mock.join(&format!("{base}token"))
                        .map_err(anyhow::Error::from)?,
                    mock.join(&format!("{base}info"))
                        .map_err(anyhow::Error::from)?,
                ));
            }
            return Err(AppError::Forbidden);
        }
        let (authorize, token, info) = match self {
            Self::Yandex => (
                "https://oauth.yandex.ru/authorize",
                "https://oauth.yandex.ru/token",
                "https://login.yandex.ru/info",
            ),
            Self::Vk => (
                "https://id.vk.ru/authorize",
                "https://id.vk.ru/oauth2/auth",
                "https://id.vk.ru/oauth2/user_info",
            ),
            Self::Sber => (
                "https://id.sber.ru/CSAFront/oidc/authorize.do",
                SBER_TOKEN_ENDPOINT,
                "https://oauth.sber.ru/ru/prod/sberbankid/v2.1/userinfo",
            ),
        };
        Ok((
            Url::parse(authorize).map_err(anyhow::Error::from)?,
            Url::parse(token).map_err(anyhow::Error::from)?,
            Url::parse(info).map_err(anyhow::Error::from)?,
        ))
    }
}

#[derive(sqlx::FromRow)]
struct Config {
    pilot_only: bool,
    enabled: bool,
    auto_register: bool,
    request_email: bool,
    request_phone: bool,
    request_inn: bool,
    sber_scope_tier: String,
    client_id: String,
    secret_ciphertext: Option<Vec<u8>>,
    trust_native_email: bool,
    revision: i64,
}

async fn config(state: &AppState, provider: Provider) -> Result<Config, AppError> {
    Ok(sqlx::query_as(
        "SELECT pilot_only,enabled,auto_register,request_email,request_phone,request_inn,sber_scope_tier,client_id,secret_ciphertext,trust_native_email,revision
         FROM customer_oauth_config WHERE provider=$1",
    )
    .bind(provider.code())
    .fetch_one(&state.db)
    .await?)
}

fn encrypt(secret: &str, client_id: &str) -> Result<Vec<u8>, AppError> {
    if !oauth_secret::configured() {
        return Err(AppError::BadRequest("Настройте AUTH_SETTINGS_KEY на сервере.".into()));
    }
    Ok(oauth_secret::seal(secret.as_bytes(), client_id)?)
}

fn decrypt(value: &[u8], client_id: &str) -> Result<String, AppError> {
    String::from_utf8(oauth_secret::open(value, client_id)?).map_err(|_| AppError::Forbidden)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Availability { Ready, Disabled, Unavailable }

impl Availability {
    pub(super) fn ready(self) -> bool { self == Self::Ready }
    pub(super) fn message(self) -> &'static str {
        match self {
            Self::Ready => "",
            Self::Disabled => "Вход отключён администратором",
            Self::Unavailable => "Вход временно недоступен",
        }
    }
}

async fn availability(state: &AppState, provider: Provider, enabled: bool, client_ready: bool, secret_ready: bool) -> Availability {
    if !enabled {
        return Availability::Disabled;
    }
    if !client_ready || (provider != Provider::Vk && !secret_ready)
        || (provider == Provider::Sber && state.russian_ca.client().await.is_none()) {
        return Availability::Unavailable;
    }
    Availability::Ready
}

pub(super) async fn availability_list(state: &AppState, register: bool) -> Result<[Availability; 3], AppError> {
    let rows: Vec<(String, bool, bool, bool)> = sqlx::query_as(
        "SELECT provider, enabled AND NOT pilot_only AND (NOT $1 OR auto_register),
                client_id<>'',secret_ciphertext IS NOT NULL FROM customer_oauth_config",
    ).bind(register).fetch_all(&state.db).await?;
    let mut result = [Availability::Disabled; 3];
    for (code, enabled, client, secret) in rows {
        let provider = Provider::parse(&code)?;
        let index = match provider { Provider::Yandex => 0, Provider::Vk => 1, Provider::Sber => 2 };
        result[index] = availability(state, provider, enabled, client, secret).await;
    }
    Ok(result)
}

pub async fn buttons(state: &AppState, register: bool) -> Result<(bool, bool, bool), AppError> {
    let [yandex, vk, sber] = availability_list(state, register).await?;
    Ok((yandex.ready(), vk.ready(), sber.ready()))
}

fn view(state: &AppState, p: Provider, c: Config) -> ProviderSettingsView {
    ProviderSettingsView {
        code: p.code(),
        label: p.label(),
        client_id: c.client_id,
        enabled: c.enabled,
        auto_register: c.auto_register,
        request_email: c.request_email,
        request_phone: c.request_phone,
        request_inn: c.request_inn,
        trust_native_email: c.trust_native_email,
        sber_scope_tier: c.sber_scope_tier,
        secret_set: c.secret_ciphertext.is_some(),
        callback: p.callback(state).to_string(),
    }
}

pub async fn settings(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Query(query): Query<super::admin::DashboardQuery>,
) -> Result<impl IntoResponse, AppError> {
    let mut providers = Vec::new();
    for p in [Provider::Yandex, Provider::Vk, Provider::Sber] {
        providers.push(view(&state, p, config(&state, p).await?));
    }
    let ca_certs = state
        .russian_ca
        .status_list(&state.db)
        .await?
        .into_iter()
        .map(|cert| RussianCaCertView {
            id: cert.id,
            common_name: cert.common_name,
            sha256_short: cert.sha256.chars().take(16).collect(),
            updated_at: cert.updated_at,
            last_checked_at: cert.last_checked_at,
        })
        .collect();
    let sber_certificate = sqlx::query_as(
        "SELECT left(c.certificate_sha256, 16),to_char(c.expires_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI'),c.expires_at>now()
         FROM sber_client_certificate c JOIN customer_oauth_config p ON p.provider='sber' AND p.client_id=c.client_id
         WHERE c.singleton",
    ).fetch_optional(&state.db).await?;
    let (email_domains_revision, domains) = email_access::domains(&state).await?;
    Ok(HtmlTemplate(OAuthSettingsTemplate {
        email_domains: domains.join("\n"),
        email_domains_revision,
        lang,
        providers,
        ca_certs,
        sber_certificate,
        sber_ready: state.russian_ca.client().await.is_some(),
        saved: query.saved,
        key_ready: oauth_secret::configured(),
    }))
}

pub async fn save_sber_certificate(
    State(state): State<AppState>,
    Extension(admin): Extension<super::auth::AdminSession>,
    mut parts: Multipart,
) -> Result<Redirect, AppError> {
    if admin.user_id!=super::admin_access::OWNER || !admin.fresh { return Err(AppError::Unauthorized); }
    if !oauth_secret::configured() {
        return Err(AppError::BadRequest("Настройте AUTH_SETTINGS_KEY на сервере.".into()));
    }
    let id: String = sqlx::query_scalar("SELECT client_id FROM customer_oauth_config WHERE provider='sber'")
        .fetch_one(&state.db).await?;
    if id.is_empty() {
        return Err(AppError::BadRequest("Сохраните Client ID приложения Сбер ID перед загрузкой.".into()));
    }
    let invalid = || AppError::BadRequest("Нужен файл .p12, .pfx или .pem размером до 256 КБ.".into());
    let mut file = None;
    let mut passphrase = None;
    while let Some(field) = parts.next_field().await.map_err(|_| invalid())? {
        match field.name() {
            Some("certificate") if file.is_none() => file = Some(field.bytes().await.map_err(|_| invalid())?.to_vec()),
            Some("passphrase") if passphrase.is_none() => passphrase = Some(field.text().await.map_err(|_| invalid())?),
            _ => return Err(invalid()),
        }
    }
    let identity = sber_identity::parse(file.ok_or_else(invalid)?, passphrase.as_deref().unwrap_or_default())
        .await.map_err(|error| {
            tracing::info!(%error, "Sber ID certificate upload refused");
            AppError::BadRequest("Не удалось прочитать сертификат. Проверьте пароль, срок действия и наличие закрытого ключа.".into())
        })?;
    let encrypted = oauth_secret::seal(&identity.pem, &sber_identity::storage_context(&id))?;
    let mut tx = state.db.begin().await?;
    let latest: String = sqlx::query_scalar("SELECT client_id FROM customer_oauth_config WHERE provider='sber' FOR SHARE")
        .fetch_one(&mut *tx).await?;
    if latest != id { return Err(AppError::BadRequest("Client ID изменился. Обновите страницу и загрузите сертификат к действующему приложению.".into())); }
    sqlx::query(
        "INSERT INTO sber_client_certificate(singleton,client_id,sealed_identity,certificate_sha256,expires_at,uploaded_by)
         VALUES(true,$1,$2,$3,to_timestamp($4),$5)
         ON CONFLICT(singleton) DO UPDATE SET client_id=excluded.client_id,sealed_identity=excluded.sealed_identity,
             certificate_sha256=excluded.certificate_sha256,expires_at=excluded.expires_at,uploaded_by=excluded.uploaded_by,updated_at=now()",
    ).bind(id).bind(encrypted).bind(identity.sha256).bind(identity.expires_at as f64).bind(admin.user_id)
        .execute(&mut *tx).await?;
    tx.commit().await?;
    if let Err(error) = state.russian_ca.bootstrap_from_db(&state.db).await {
        tracing::info!(%error, "Sber ID identity saved. Refresh the server CA configuration before enabling.");
    }
    Ok(Redirect::to("/admin/auth?saved=true"))
}

pub async fn refresh_russian_ca(State(state): State<AppState>) -> Result<Redirect, AppError> {
    state.russian_ca.refresh_from_mincifry(&state.db).await.map_err(|error| {
        tracing::warn!(%error, "Sber ID CA refresh failed");
        AppError::BadRequest("Не удалось обновить сертификаты Сбер ID. Проверьте конфигурацию на сервере.".into())
    })?;
    Ok(Redirect::to("/admin/auth?saved=true"))
}

#[derive(Deserialize)]
pub struct SettingsForm {
    client_id: String,
    #[serde(default)]
    secret: String,
    enabled: Option<String>,
    auto_register: Option<String>,
    request_email: Option<String>,
    request_phone: Option<String>,
    request_inn: Option<String>,
    trust_native_email: Option<String>,
    #[serde(default)]
    sber_scope_tier: String,
}

pub async fn save(
    Extension(actor):Extension<super::auth::AdminSession>,
    State(state): State<AppState>,
    Path(name): Path<String>,
    Form(form): Form<SettingsForm>,
) -> Result<Redirect, AppError> {
    if actor.user_id!=super::admin_access::OWNER || !actor.fresh {return Err(AppError::Forbidden);}
    let provider = Provider::parse(&name)?;
    let id = form.client_id.trim();
    let valid_id = id.len() <= 128
        && id.bytes().all(|b| match provider {
            Provider::Yandex | Provider::Sber => b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'),
            Provider::Vk => b.is_ascii_digit(),
        });
    let enabled = form.enabled.is_some();
    if enabled && provider == Provider::Sber && state.russian_ca.client().await.is_none() {
        return Err(AppError::BadRequest(
            "Для Сбер ID подключите клиентский сертификат, цепочку доверия и ключ проверки подписи.".into(),
        ));
    }
    if !valid_id || (enabled && id.is_empty()) || form.secret.len() > 512 {
        return Err(AppError::BadRequest(
            "Проверьте ID приложения и секрет.".into(),
        ));
    }
    let mut tx = state.db.begin().await?;
    let previous: Config = sqlx::query_as(
        "SELECT pilot_only,enabled,auto_register,request_email,request_phone,request_inn,sber_scope_tier,client_id,secret_ciphertext,trust_native_email,revision
         FROM customer_oauth_config WHERE provider=$1 FOR UPDATE",
    )
    .bind(provider.code())
    .fetch_one(&mut *tx)
    .await?;
    let id_changed = previous.client_id != id;
    if id_changed {
        if enabled && provider == Provider::Sber {
            return Err(AppError::BadRequest("Сохраните новый Client ID с выключенным входом и загрузите его сертификат.".into()));
        }
        let linked: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM oauth_accounts WHERE provider=$1) OR EXISTS(SELECT 1 FROM staff_identities WHERE provider=$1)")
                .bind(provider.code())
                .fetch_one(&mut *tx)
                .await?;
        if linked {
            return Err(AppError::BadRequest(
                "С этим приложением уже связаны аккаунты. ID приложения менять нельзя.".into(),
            ));
        }
    }
    let uses_secret = matches!(provider, Provider::Yandex | Provider::Sber);
    let secret = if uses_secret && !form.secret.is_empty() {
        Some(encrypt(&form.secret, id)?)
    } else if uses_secret && previous.client_id == id {
        previous.secret_ciphertext
    } else {
        None
    };
    if uses_secret && enabled {
        decrypt(
            secret
                .as_deref()
                .ok_or_else(|| AppError::BadRequest(format!("Введите секрет {}.", provider.label())))?,
            id,
        )?;
    }
    let tier = match form.sber_scope_tier.as_str() {
        "light" => "light",
        "professional" => "professional",
        _ => "standard",
    };
    sqlx::query(
        "UPDATE customer_oauth_config
         SET enabled=$2,auto_register=$3,request_email=$4,request_phone=$5,request_inn=$6,
             sber_scope_tier=$7,client_id=$8,secret_ciphertext=$9,trust_native_email=$10,revision=revision+1
         WHERE provider=$1",
    )
    .bind(provider.code())
    .bind(enabled)
    .bind(form.auto_register.is_some())
    .bind(form.request_email.is_some())
    .bind(form.request_phone.is_some())
    .bind(form.request_inn.is_some())
    .bind(tier)
    .bind(id)
    .bind(secret)
    .bind(provider == Provider::Yandex && form.trust_native_email.is_some())
    .execute(&mut *tx)
    .await?;
    // In-flight callbacks keep the exact settings used when the browser left the site.
    sqlx::query("DELETE FROM customer_oauth_states WHERE provider=$1")
        .bind(provider.code())
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    if id_changed && provider == Provider::Sber {
        state.russian_ca.clear().await;
    }
    Ok(Redirect::to("/admin/auth?saved=true"))
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
#[derive(Copy,Clone)]
enum Intent {
    #[serde(rename="admin_login")] AdminLogin,
    #[serde(rename="admin_link")] AdminLink,
    Login,
    Link,
    Reauth,
}

#[derive(Deserialize)]
pub struct Start {
    pilot_ticket: Option<String>,
    purpose: Intent,
}

pub async fn start(
    State(state): State<AppState>,
    Path(name): Path<String>,
    headers: HeaderMap,
    Form(form): Form<Start>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let provider = Provider::parse(&name)?;
    let cfg = config(&state, provider).await?;
    if !availability(&state, provider, cfg.enabled, !cfg.client_id.is_empty(), cfg.secret_ciphertext.is_some()).await.ready() {
        return Err(AppError::NotFound);
    }
    if cfg.pilot_only {
        if provider != Provider::Sber || !matches!(form.purpose, Intent::Login) {
            return Err(AppError::NotFound);
        }
        let hash = form.pilot_ticket.as_deref().and_then(token_hash).ok_or(AppError::NotFound)?;
        let used = sqlx::query("DELETE FROM sber_login_pilot WHERE singleton AND client_id=$1 AND ticket_hash=$2 AND expires_at>now()")
            .bind(&cfg.client_id).bind(hash.as_slice()).execute(&state.db).await?;
        if used.rows_affected() != 1 {
            return Err(AppError::NotFound);
        }
    }
    let staff=if matches!(form.purpose,Intent::AdminLink) {
        let session=super::auth::admin_session(&state,&headers).await?.ok_or(AppError::Unauthorized)?;
        if !session.fresh || !can_change_identity(&state.db, session.digest.as_slice()).await? {
            return Err(confirm_first());
        }
        Some(session)
    } else {None};
    let (purpose, user) = match form.purpose {
        Intent::AdminLogin => ("admin_login",None),
        Intent::AdminLink => ("admin_link",None),
        Intent::Login => ("login", None),
        Intent::Link => ("link", Some(customer::fresh(&state, &headers).await?)),
        Intent::Reauth => (
            "reauth",
            Some(
                customer::current(&state, &headers)
                    .await?
                    .ok_or(AppError::Unauthorized)?,
            ),
        ),
    };
    let nonce = issue_token()?;
    let browser = issue_token()?;
    let verifier = issue_token()?;
    let state_hash = token_hash(&nonce).ok_or(AppError::Forbidden)?;
    let browser_hash = token_hash(&browser).ok_or(AppError::Forbidden)?;
    sqlx::query("DELETE FROM customer_oauth_states WHERE expires_at<=now()")
        .execute(&state.db)
        .await?;
    sqlx::query(
        "INSERT INTO customer_oauth_states (state_hash,browser_hash,provider,client_id,verifier,purpose,user_id,customer_session_hash,admin_session_hash,expires_at)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,now()+interval '10 minutes')"
    ).bind(state_hash.as_slice()).bind(browser_hash.as_slice()).bind(provider.code()).bind(&cfg.client_id)
    .bind(&verifier).bind(purpose).bind(staff.as_ref().map(|a|a.user_id).or_else(||user.as_ref().map(|u|u.id))).bind(user.as_ref().map(|u|u.digest.as_slice())).bind(staff.as_ref().map(|a|a.digest.as_slice()))
    .execute(&state.db).await?;
    let (mut authorize, _, _) = provider.endpoints(&state)?;
    let callback = provider.callback(&state);
    let pkce = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let mut args = authorize.query_pairs_mut();
    args.append_pair("client_id", &cfg.client_id)
        .append_pair("response_type", "code")
        .append_pair("redirect_uri", callback.as_str())
        .append_pair("state", &nonce)
        .append_pair("code_challenge", &pkce)
        .append_pair(
            "code_challenge_method",
            if provider == Provider::Vk {
                "s256"
            } else {
                "S256"
            },
        );
    match provider {
        Provider::Yandex => {
            args.append_pair("scope", "login:info");
            let mut optional = Vec::new();
            if cfg.request_email {
                optional.push("login:email");
            }
            if cfg.request_phone {
                optional.push("login:default_phone");
            }
            if !optional.is_empty() {
                args.append_pair("optional_scope", &optional.join(" "));
            }
            if matches!(purpose,"link"|"admin_link"|"admin_login") {
                args.append_pair("force_confirm", "yes");
            }
        }
        Provider::Vk => {
            let mut scopes = Vec::new();
            if cfg.request_email {
                scopes.push("email");
            }
            if cfg.request_phone {
                scopes.push("phone");
            }
            args.append_pair("app_id", &cfg.client_id)
                .append_pair("scope", &scopes.join(" "));
            if purpose != "login" {
                args.append_pair("prompt", "login");
            }
        }
        Provider::Sber => {
            let mut scopes = vec!["openid"];
            if cfg.sber_scope_tier != "light" {
                scopes.push("name");
            }
            if cfg.request_email {
                scopes.push("email");
            }
            if cfg.request_phone {
                scopes.push("mobile");
            }
            if cfg.request_inn && cfg.sber_scope_tier == "professional" {
                scopes.push("inn");
            }
            args.append_pair("scope", &scopes.join(" "))
                .append_pair("nonce", &nonce).append_pair("client_type", "PRIVATE").append_pair("app", "false");
            if purpose != "login" {
                args.append_pair("prompt", "login");
            }
        }
    }
    drop(args);
    session::redirect(authorize.as_str(), Kind::OAuth.cookie(&state, browser, TTL))
}

#[derive(Deserialize)]
pub struct Callback {
    state: Option<String>,
    code: Option<String>,
    device_id: Option<String>,
    error: Option<String>,
}

#[derive(sqlx::FromRow)]
struct Flow {
    admin_session_hash:Option<Vec<u8>>,
    client_id: String,
    verifier: String,
    purpose: String,
    user_id: Option<Uuid>,
    customer_session_hash: Option<Vec<u8>>,
}

#[derive(sqlx::FromRow)]
struct Profile {
    subject: String,
    name: String,
    email: Option<String>,
    phone: Option<String>,
    inn: Option<String>,
    #[sqlx(skip)]
    native_email: bool,
}

#[derive(Deserialize)]
struct Token {
    access_token: String,
    id_token: Option<String>,
    state: Option<String>,
    user_id: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct YandexInfo {
    id: String,
    login: Option<String>,
    client_id: String,
    display_name: Option<String>,
    real_name: Option<String>,
    default_email: Option<String>,
    default_phone: Option<YandexPhone>,
}

#[derive(Deserialize)]
struct YandexPhone {
    number: Option<String>,
}

#[derive(Deserialize)]
struct VkInfo {
    user: VkUser,
}
#[derive(Deserialize)]
struct VkUser {
    user_id: serde_json::Value,
    first_name: Option<String>,
    last_name: Option<String>,
    email: Option<String>,
    phone: Option<String>,
}

#[derive(Deserialize)]
struct SberInfo {
    sub: String,
    given_name: Option<String>,
    family_name: Option<String>,
    email: Option<String>,
    phone_number: Option<String>,
    inn: Option<serde_json::Value>,
}

fn vk_subject(value: &serde_json::Value) -> Option<String> {
    let value = value
        .as_str()
        .map(str::to_owned)
        .or_else(|| value.as_u64().map(|u| u.to_string()))?;
    (!value.is_empty() && value.len() <= 64 && value.bytes().all(|b| b.is_ascii_digit()))
        .then_some(value)
}

fn yandex_native_email(login: &str, email: &str) -> bool {
    let Some(email) = mail::email_address(email) else { return false };
    email.split_once('@').is_some_and(|(local, domain)| {
        domain == "yandex.ru" && local.eq_ignore_ascii_case(login)
    })
}

async fn profile(
    state: &AppState,
    p: Provider,
    cfg: &Config,
    flow: &Flow,
    nonce: &str,
    request: &Callback,
) -> anyhow::Result<Profile> {
    let (_, token_url, mut info) = p.endpoints(state)?;
    let callback = p.callback(state);
    let code = request
        .code
        .as_deref()
        .filter(|v| !v.is_empty() && v.len() < 4096)
        .ok_or_else(|| anyhow::anyhow!("Missing authorization code"))?;
    let mut form = vec![
        ("grant_type", "authorization_code"),
        ("code", code),
        ("client_id", &cfg.client_id),
        ("redirect_uri", callback.as_str()),
        ("code_verifier", &flow.verifier),
    ];
    let secret;
    let client = if p == Provider::Sber {
        anyhow::ensure!(token_url.as_str() == SBER_TOKEN_ENDPOINT, "Unexpected Sber token endpoint");
        state.russian_ca.client().await.ok_or_else(|| anyhow::anyhow!("Sber mTLS is not configured"))?
    } else {
        state.oauth_http.clone()
    };
    match p {
        Provider::Yandex | Provider::Sber => {
            secret = decrypt(
                cfg.secret_ciphertext
                    .as_deref()
                    .ok_or_else(|| anyhow::anyhow!("Missing provider credentials"))?,
                &cfg.client_id,
            )?;
            form.push(("client_secret", &secret));
        }
        Provider::Vk => {
            let device = request
                .device_id
                .as_deref()
                .filter(|v| !v.is_empty() && v.len() <= 256)
                .ok_or_else(|| anyhow::anyhow!("Missing VK device ID"))?;
            form.push(("device_id", device));
            form.push(("state", nonce));
        }
    }
    let rq_uid = Uuid::new_v4().simple().to_string();
    let mut token_req = client.post(token_url).form(&form);
    if p == Provider::Sber {
        token_req = token_req.header("RqUID", &rq_uid);
    }
    let token: Token = token_req
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let mut native_email = false;
    let (subject, name, provider_email, provider_phone, provider_inn) = match p {
        Provider::Yandex => {
            info.query_pairs_mut().append_pair("format", "json");
            let user: YandexInfo = client
                .get(info)
                .header("Authorization", format!("OAuth {}", token.access_token))
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?;
            anyhow::ensure!(
                user.client_id == cfg.client_id && !user.id.is_empty() && user.id.len() <= 128,
                "OAuth profile mismatch"
            );
            native_email = cfg.trust_native_email && user.login.as_deref().zip(user.default_email.as_deref())
                .is_some_and(|(login, email)| yandex_native_email(login, email));
            (
                user.id,
                user.display_name.or(user.real_name).unwrap_or_default(),
                user.default_email,
                user.default_phone.and_then(|p| p.number),
                None,
            )
        }
        Provider::Vk => {
            anyhow::ensure!(
                token.state.as_deref() == Some(nonce),
                "OAuth state mismatch"
            );
            let result: VkInfo = client
                .post(info)
                .form(&[
                    ("client_id", cfg.client_id.as_str()),
                    ("access_token", token.access_token.as_str()),
                ])
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?;
            let subject = vk_subject(&result.user.user_id)
                .ok_or_else(|| anyhow::anyhow!("Invalid VK user"))?;
            if let Some(subject_from_token) = token.user_id {
                anyhow::ensure!(
                    vk_subject(&subject_from_token).as_deref() == Some(&subject),
                    "VK user mismatch"
                );
            }
            let name = format!(
                "{} {}",
                result.user.first_name.unwrap_or_default(),
                result.user.last_name.unwrap_or_default()
            );
            (subject, name, result.user.email, result.user.phone, None)
        }
        Provider::Sber => {
            let subject = crate::services::signature_crypto::sber_subject_from_token_endpoint(
                token.id_token.as_deref().ok_or_else(|| anyhow::anyhow!("Sber ID token missing"))?,
                &cfg.client_id, nonce,
            ).await?;
            let user: SberInfo = client
                .get(info)
                .bearer_auth(&token.access_token)
                .header("X-Introspect-RqUID", &rq_uid)
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?;
            anyhow::ensure!(
                user.sub == subject,
                "Sber ID UserInfo subject mismatch"
            );
            let name = format!(
                "{} {}",
                user.given_name.unwrap_or_default(),
                user.family_name.unwrap_or_default()
            );
            let extracted_inn = user.inn.as_ref().and_then(|val| {
                val.as_str()
                    .map(str::to_owned)
                    .or_else(|| val.get("number").and_then(|v| v.as_str()).map(str::to_owned))
            }).filter(|digits| {
                (digits.len() == 10 || digits.len() == 12) && digits.bytes().all(|b| b.is_ascii_digit())
            });
            (user.sub, name, user.email, user.phone_number, extracted_inn)
        }
    };
    let name: String = name
        .trim()
        .chars()
        .filter(|ch| !ch.is_control())
        .take(80)
        .collect();
    let name = if name.is_empty() {
        "Покупатель".into()
    } else {
        name
    };
    let email = provider_email
        .as_deref()
        .filter(|_| cfg.request_email)
        .and_then(mail::email_address);
    let phone = provider_phone
        .filter(|_| cfg.request_phone)
        .map(|s| s.trim().chars().take(32).collect::<String>())
        .filter(|s| !s.is_empty());
    let inn = provider_inn.filter(|_| cfg.request_inn);
    Ok(Profile {
        subject,
        name,
        email,
        phone,
        inn,
        native_email,
    })
}

pub async fn callback(
    State(state): State<AppState>,
    Path(name): Path<String>,
    headers: HeaderMap,
    Query(query): Query<Callback>,
) -> Result<Response, AppError> {
    let provider = Provider::parse(&name)?;
    let nonce = query.state.as_deref().ok_or(AppError::Forbidden)?;
    let state_hash = token_hash(nonce).ok_or(AppError::Forbidden)?;
    let browser_hash = Kind::OAuth
        .digest(&state, &headers)
        .ok_or(AppError::Forbidden)?;
    let flow:Flow=sqlx::query_as(
        "DELETE FROM customer_oauth_states WHERE state_hash=$1 AND browser_hash=$2 AND provider=$3 AND expires_at>now()
         RETURNING client_id,verifier,purpose,user_id,customer_session_hash,admin_session_hash",
    ).bind(state_hash.as_slice()).bind(browser_hash.as_slice()).bind(provider.code()).fetch_optional(&state.db).await?.ok_or(AppError::Forbidden)?;
    let clear = Kind::OAuth.clear(&state);
    let cfg = config(&state, provider).await?;
    let failed = match flow.purpose.as_str() {
        "admin_link"=>"/admin/security?notice=oauth",
        "admin_login"=>"/admin/login?notice=oauth",
        _=>"/auth/login?notice=oauth",
    };
    if !cfg.enabled || cfg.client_id != flow.client_id || query.error.is_some() {
        return session::redirect(failed, clear);
    }
    let profile = match profile(&state, provider, &cfg, &flow, nonce, &query).await {
        Ok(value) => value,
        Err(_) => {
            tracing::warn!(
                provider = provider.code(),
                "OAuth callback: provider exchange failed"
            );
            let mut res=session::redirect(failed, clear)?;
            res.extensions_mut().insert(crate::monitor::Cause("oauth_exchange"));
            return Ok(res);
        }
    };
    if matches!(flow.purpose.as_str(),"admin_login"|"admin_link") {
        return staff_callback(&state,&headers,provider,&cfg,flow,profile).await;
    }
    let actor = customer::current(&state, &headers).await?;
    if flow.purpose == "login" {
        sqlx::query("DELETE FROM customer_oauth_email_pending WHERE expires_at<=now()")
            .execute(&state.db).await?;
    }
    let mut tx = state.db.begin().await?;
    if !current_provider(&mut tx, provider, &flow.client_id, cfg.revision, false).await? {
        return Err(AppError::Forbidden);
    }
    let linked = lock_identity(&mut tx, provider, &profile.subject).await?;

    if flow.purpose != "login" {
        let user = actor
            .as_ref()
            .filter(|user| {
                Some(user.id) == flow.user_id
                    && Some(user.digest.as_slice()) == flow.customer_session_hash.as_deref()
            })
            .ok_or(AppError::Unauthorized)?;
        lock_actor(&mut tx, user).await?;
        if flow.purpose == "reauth" {
            if Some(user.id) != linked {
                return session::redirect("/account?notice=invalid", clear);
            }
            sqlx::query("UPDATE customer_sessions SET fresh_until=now()+interval '10 minutes' WHERE token_hash=$1 AND expires_at>now()")
                .bind(user.digest.as_slice()).execute(&mut *tx).await?;
            tx.commit().await?;
            return session::redirect("/account?notice=confirmed", clear);
        }
        if linked.is_some_and(|id| id != user.id) {
            return session::redirect("/account?notice=invalid", clear);
        }
        if linked.is_none() {
            let existing: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM oauth_accounts WHERE user_id=$1 AND provider=$2)",
            )
            .bind(user.id)
            .bind(provider.code())
            .fetch_one(&mut *tx)
            .await?;
            if existing {
                return session::redirect("/account?notice=invalid", clear);
            }
            insert_link(&mut tx, user.id, provider, &profile).await?;
        }
        tx.commit().await?;
        return session::redirect("/account?notice=linked", clear);
    }

    let (id, added) = if let Some(id) = linked {
        if actor.as_ref().is_some_and(|user| user.id != id) {
            return session::redirect("/account?notice=invalid", clear);
        }
        lock_customer(&mut tx, id).await?;
        (id, false)
    } else {
        if actor.is_some() || !cfg.auto_register {
            return session::redirect("/auth/login?notice=oauth", clear);
        }
        if let Some(email) = profile.email.as_deref().filter(|_| profile.native_email) {
            let Some(result) = resolve_email(&mut tx, provider, &profile, email).await? else {
                return session::redirect("/auth/login?notice=link", clear);
            };
            result
        } else {
            let browser = issue_token()?;
            let browser_hash = token_hash(&browser).ok_or(AppError::Forbidden)?;
            sqlx::query(
                "INSERT INTO customer_oauth_email_pending
                 (browser_hash,provider,client_id,config_revision,subject,name,email,phone,inn,expires_at)
                 VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,now()+interval '30 minutes')",
            ).bind(browser_hash.as_slice()).bind(provider.code()).bind(&cfg.client_id)
            .bind(cfg.revision).bind(&profile.subject).bind(&profile.name).bind(&profile.email)
            .bind(&profile.phone).bind(&profile.inn).execute(&mut *tx).await?;
            tx.commit().await?;
            let path = miropencart_templates::locale::path(
                &crate::i18n::PAGE.try_with(|page| page.locale.clone()).unwrap_or_else(|_| "ru".into()),
                "/auth/social-email",
            );
            let mut response = session::redirect(
                &path, Kind::OAuthEmail.cookie(&state, browser, email_access::TTL),
            )?;
            session::append_cookie(&mut response, clear)?;
            return Ok(response);
        }
    };
    if let Some(actor) = actor {
        sqlx::query("DELETE FROM customer_sessions WHERE token_hash=$1")
            .bind(actor.digest.as_slice())
            .execute(&mut *tx)
            .await?;
    }
    let token = customer::issue_session(&mut tx, id).await?;
    tx.commit().await?;
    let path = if added { "/account?notice=linked" } else { "/account" };
    let mut response = customer::account_redirect_to(&state, token, path)?;
    session::append_cookie(&mut response, clear)?;
    Ok(response)
}

async fn current_provider(
    tx: &mut Transaction<'_, Postgres>,
    provider: Provider,
    client_id: &str,
    revision: i64,
    require_registration: bool,
) -> sqlx::Result<bool> {
    let current: Option<bool> = sqlx::query_scalar(
        "SELECT enabled AND (NOT $4 OR auto_register) FROM customer_oauth_config
         WHERE provider=$1 AND client_id=$2 AND revision=$3 FOR SHARE",
    ).bind(provider.code()).bind(client_id).bind(revision).bind(require_registration)
      .fetch_optional(&mut **tx).await?;
    Ok(current == Some(true))
}

async fn lock_identity(
    tx: &mut Transaction<'_, Postgres>,
    provider: Provider,
    subject: &str,
) -> sqlx::Result<Option<Uuid>> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("oauth:{}:{subject}", provider.code()))
        .execute(&mut **tx).await?;
    sqlx::query_scalar(
        "SELECT user_id FROM oauth_accounts WHERE provider=$1 AND provider_user_id=$2",
    ).bind(provider.code()).bind(subject).fetch_optional(&mut **tx).await
}

async fn resolve_email(
    tx: &mut Transaction<'_, Postgres>,
    provider: Provider,
    profile: &Profile,
    email: &str,
) -> Result<Option<(Uuid, bool)>, AppError> {
    let created: Option<Uuid> = sqlx::query_scalar(
        "WITH new_user AS (SELECT uuidv7() AS id)
         INSERT INTO users (id,username,ref_code,email,email_verified_at,display_name)
         SELECT id,'customer_'||id,id::text,$1,now(),$2 FROM new_user
         ON CONFLICT DO NOTHING RETURNING id",
    ).bind(email).bind(&profile.name).fetch_optional(&mut **tx).await?;
    let id = match created {
        Some(id) => id,
        None => {
            let existing: Option<Uuid> = sqlx::query_scalar(
                "SELECT id FROM users WHERE lower(btrim(email))=$1 AND email_verified_at IS NOT NULL
                   AND role_code IN ('buyer','seller') AND NOT is_anonymized AND NOT is_ai_bot FOR UPDATE",
            ).bind(email).fetch_optional(&mut **tx).await?;
            let Some(id) = existing else { return Ok(None) };
            let has_provider: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM oauth_accounts WHERE user_id=$1 AND provider=$2)",
            ).bind(id).bind(provider.code()).fetch_one(&mut **tx).await?;
            if has_provider {
                return Ok(None);
            }
            id
        }
    };
    insert_link(tx, id, provider, profile).await?;
    Ok(Some((id, created.is_none())))
}

#[derive(sqlx::FromRow)]
struct PendingEmailLink {
    provider: String,
    client_id: String,
    config_revision: i64,
    #[sqlx(flatten)]
    profile: Profile,
}

pub(super) async fn finish_email_link(
    tx: &mut Transaction<'_, Postgres>,
    digest: &[u8; 32],
    browser: &[u8],
    email: &str,
) -> Result<Option<(Uuid, bool)>, AppError> {
    let pending: Option<PendingEmailLink> = sqlx::query_as(
        "SELECT provider,client_id,config_revision,subject,name,email,phone,inn
         FROM customer_oauth_email_pending WHERE browser_hash=$1 AND email=$2 AND expires_at>now() FOR UPDATE",
    ).bind(browser).bind(email).fetch_optional(&mut **tx).await?;
    let pending = pending.ok_or(AppError::NotFound)?;
    let provider = Provider::parse(&pending.provider)?;
    if !current_provider(tx, provider, &pending.client_id, pending.config_revision, true).await? {
        return Err(AppError::NotFound);
    }
    if sqlx::query("DELETE FROM customer_email_signins WHERE token_hash=$1 AND expires_at>now()")
        .bind(digest.as_slice()).execute(&mut **tx).await?.rows_affected() == 0
    {
        return Err(AppError::NotFound);
    }
    let result = if let Some(id) = lock_identity(tx, provider, &pending.profile.subject).await? {
        let matches: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM users WHERE id=$1 AND lower(btrim(email))=$2
               AND email_verified_at IS NOT NULL AND role_code IN ('buyer','seller')
               AND NOT is_anonymized AND NOT is_ai_bot FOR UPDATE)",
        ).bind(id).bind(email).fetch_one(&mut **tx).await?;
        matches.then_some((id, false))
    } else {
        resolve_email(tx, provider, &pending.profile, email).await?
    };
    sqlx::query("DELETE FROM customer_oauth_email_pending WHERE browser_hash=$1")
        .bind(browser).execute(&mut **tx).await?;
    Ok(result)
}

async fn lock_customer(tx: &mut Transaction<'_, Postgres>, id: Uuid) -> Result<(), AppError> {
    let id:Option<Uuid>=sqlx::query_scalar(
        "SELECT id FROM users WHERE id=$1 AND role_code IN ('buyer','seller') AND NOT is_anonymized AND NOT is_ai_bot FOR UPDATE"
    ).bind(id).fetch_optional(&mut **tx).await?;
    if id.is_none() {
        return Err(AppError::Forbidden);
    }
    Ok(())
}

async fn lock_actor(
    tx: &mut Transaction<'_, Postgres>,
    user: &customer::Customer,
) -> Result<(), AppError> {
    lock_customer(tx, user.id).await?;
    let active: Option<bool> = sqlx::query_scalar(
        "SELECT true FROM customer_sessions WHERE token_hash=$1 AND user_id=$2
         AND expires_at>now() FOR SHARE",
    )
    .bind(user.digest.as_slice())
    .bind(user.id)
    .fetch_optional(&mut **tx)
    .await?;
    if active.is_none() {
        return Err(AppError::Unauthorized);
    }
    Ok(())
}

async fn insert_link(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    provider: Provider,
    profile: &Profile,
) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO oauth_accounts (user_id,provider,provider_user_id,email,phone,provider_inn)
         VALUES ($1,$2,$3,$4,$5,$6)",
    )
    .bind(id)
    .bind(provider.code())
    .bind(&profile.subject)
    .bind(&profile.email)
    .bind(&profile.phone)
    .bind(&profile.inn)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn unlink(
    State(state): State<AppState>,
    Path(name): Path<String>,
    headers: HeaderMap,
) -> Result<Redirect, AppError> {
    require_same_origin(&state, &headers)?;
    let user = customer::fresh(&state, &headers).await?;
    let provider = Provider::parse(&name)?;
    let mut tx = state.db.begin().await?;
    lock_actor(&mut tx, &user).await?;
    let alternative:bool=sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM users WHERE id=$1 AND email_verified_at IS NOT NULL AND password_hash IS NOT NULL)
         OR EXISTS(SELECT 1 FROM oauth_accounts a JOIN customer_oauth_config c ON c.provider=a.provider
           WHERE a.user_id=$1 AND a.provider<>$2 AND c.enabled)"
    ).bind(user.id).bind(provider.code()).fetch_one(&mut *tx).await?;
    if !alternative {
        return Ok(Redirect::to("/account?notice=last"));
    }
    sqlx::query("DELETE FROM oauth_accounts WHERE user_id=$1 AND provider=$2")
        .bind(user.id)
        .bind(provider.code())
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Redirect::to("/account?notice=unlinked"))
}

pub(super) async fn staff_providers(state:&AppState,id:Option<Uuid>) -> Result<Vec<miropencart_templates::StaffProvider>,AppError> {
    let rows: Vec<(String,bool,bool,bool,bool)>=sqlx::query_as("SELECT c.provider,c.enabled AND NOT c.pilot_only,c.client_id<>'',c.secret_ciphertext IS NOT NULL,
        EXISTS(SELECT 1 FROM staff_identities i WHERE i.user_id=$1 AND i.provider=c.provider AND i.client_id=c.client_id)
        FROM customer_oauth_config c ORDER BY CASE c.provider WHEN 'yandex' THEN 1 WHEN 'vk' THEN 2 ELSE 3 END")
        .bind(id).fetch_all(&state.db).await?;
    let mut result=Vec::new();
    for (code,active,client,secret,linked) in rows {
        let p=Provider::parse(&code)?;
        let status=availability(state,p,active,client,secret).await;
        result.push(miropencart_templates::StaffProvider{code,name:p.label().into(),enabled:status.ready(),linked,status:status.message()});
    }
    Ok(result)
}
// A social login alone must never authorize adding another sign-in method.
async fn can_change_identity(
    db: impl sqlx::Executor<'_, Database = Postgres>,
    digest: &[u8],
) -> Result<bool, AppError> {
    Ok(sqlx::query_scalar("SELECT EXISTS (
        SELECT 1 FROM admin_live_sessions live
        JOIN admin_sessions s USING(token_hash)
        WHERE live.token_hash=$1 AND live.confirmed AND
          (live.key_fresh OR (live.admin_password_only AND s.password_at > now()-interval '10 minutes'))
    )").bind(digest).fetch_one(db).await?)
}

fn confirm_first()->AppError {
    AppError::Classified(axum::http::StatusCode::PRECONDITION_REQUIRED,"Для изменения способов входа войдите заново с паролем или ключом доступа.","admin_step_up")
}
async fn staff_callback(s:&AppState,h:&HeaderMap,p:Provider,c:&Config,flow:Flow,profile:Profile)->Result<Response,AppError>{
    let mut tx=s.db.begin().await?;
    if !current_provider(&mut tx,p,&flow.client_id,c.revision,false).await? {return Err(AppError::Forbidden);}
    let clear=Kind::OAuth.clear(s);
    if flow.purpose=="admin_link" {
        if !can_change_identity(&mut *tx, flow.admin_session_hash.as_deref().ok_or_else(confirm_first)?).await? {
            return Err(confirm_first());
        }
        let token=issue_token()?;
        sqlx::query("DELETE FROM staff_link_confirmations WHERE expires_at<=now()").execute(&mut *tx).await?;
        let rows=sqlx::query("INSERT INTO staff_link_confirmations SELECT $1,token_hash,$2,$3,$4,now()+interval '5 minutes'
            FROM admin_live_sessions WHERE token_hash=$5 AND user_id=$6 AND confirmed")
            .bind(token_hash(&token).ok_or(AppError::Forbidden)?.as_slice()).bind(p.code()).bind(&flow.client_id)
            .bind(&profile.subject).bind(flow.admin_session_hash).bind(flow.user_id).execute(&mut *tx).await?;
        if rows.rows_affected()!=1 {return Err(confirm_first());}
        tx.commit().await?;
        return session::with_cookie(HtmlTemplate(miropencart_templates::StaffOAuthResult{lang:"ru".into(),
            heading:format!("Подключить {}?",p.label()),message:profile.name,token,destination:String::new()}),clear);
    }
    let linked:Option<(Uuid,i64,bool)>=sqlx::query_as("SELECT u.id,u.auth_epoch,u.admin_password_only FROM staff_identities i JOIN users u ON u.id=i.user_id
        WHERE i.provider=$1 AND i.client_id=$2 AND i.subject=$3 AND u.role_code='superadmin' AND NOT u.is_anonymized AND u.password_hash IS NOT NULL FOR SHARE OF i FOR UPDATE OF u")
        .bind(p.code()).bind(&flow.client_id).bind(&profile.subject).fetch_optional(&mut *tx).await?;
    let Some((id,epoch,only))=linked else {
        return session::with_cookie(HtmlTemplate(miropencart_templates::StaffOAuthResult{lang:"ru".into(),
            heading:"Войдите с паролем".into(),message:"Этот способ входа можно подключить в разделе «Безопасность» вашего административного кабинета.".into(),
            token:String::new(),destination:"/admin/login".into()}),clear);
    };
    let (cookies,passkey)=if only {
        let token=super::auth::new_admin_session(&mut tx,id,super::auth::Factor::Social).await?;
        tx.commit().await?;
        (super::auth::logged_in(s,token)?,false)
    } else {
        tx.commit().await?;
        (super::auth::start_pending(s,h,id,epoch,"login").await?,true)
    };
    // Finish navigation on the site's own origin to preserve SameSite=Strict admin cookies.
    let mut response = session::with_cookie(
        HtmlTemplate(miropencart_templates::StaffOAuthResume { passkey }), clear,
    )?;
    response.headers_mut().insert(
        axum::http::header::REFERRER_POLICY,
        axum::http::HeaderValue::from_static("no-referrer"),
    );
    for v in cookies.headers().get_all(axum::http::header::SET_COOKIE) {response.headers_mut().append(axum::http::header::SET_COOKIE,v.clone());}
    Ok(response)
}
#[derive(Deserialize)]
pub struct StaffConfirm { token:String }
pub async fn confirm_staff_link(State(s):State<AppState>,Extension(actor):Extension<super::auth::AdminSession>,Form(f):Form<StaffConfirm>)->Result<Redirect,AppError>{
    let mut tx=s.db.begin().await?;
    if !can_change_identity(&mut *tx, actor.digest.as_slice()).await? { return Err(confirm_first()); }
    let entry:Option<(String,String,String)>=sqlx::query_as("DELETE FROM staff_link_confirmations t USING admin_live_sessions s,customer_oauth_config c
        WHERE t.token_hash=$1 AND t.session_hash=$2 AND s.token_hash=t.session_hash AND s.user_id=$3 AND s.confirmed AND t.expires_at>now() AND c.provider=t.provider AND c.client_id=t.client_id AND c.enabled RETURNING t.provider,t.client_id,t.subject")
        .bind(token_hash(&f.token).ok_or(AppError::Forbidden)?.as_slice()).bind(actor.digest.as_slice()).bind(actor.user_id).fetch_optional(&mut *tx).await?;
    let (provider,client,subject)=entry.ok_or_else(confirm_first)?;
    let result=sqlx::query("INSERT INTO staff_identities VALUES($1,$2,$3,$4) ON CONFLICT DO NOTHING")
        .bind(actor.user_id).bind(&provider).bind(client).bind(subject).execute(&mut *tx).await?;
    if result.rows_affected()!=1 {return Err(AppError::BadRequest("Этот способ уже подключён. Проверьте раздел «Безопасность».".into()));}
    super::admin_access::audited(&mut tx,actor.user_id,actor.user_id,&format!("link:{provider}")).await?;
    tx.commit().await?;
    Ok(Redirect::to("/admin/security"))
}
pub async fn unlink_staff(State(s):State<AppState>,Extension(a):Extension<super::auth::AdminSession>,Path(name):Path<String>)->Result<Redirect,AppError>{
    let p=Provider::parse(&name)?;
    let mut tx=s.db.begin().await?;
    if !can_change_identity(&mut *tx, a.digest.as_slice()).await? { return Err(confirm_first()); }
    let rows=sqlx::query("DELETE FROM staff_identities i USING admin_live_sessions s WHERE s.token_hash=$1 AND s.confirmed AND i.user_id=s.user_id AND i.provider=$2")
        .bind(a.digest.as_slice()).bind(p.code()).execute(&mut *tx).await?;
    if rows.rows_affected()!=1 {return Err(confirm_first());}
    sqlx::query("DELETE FROM admin_sessions WHERE user_id=$1 AND token_hash<>$2").bind(a.user_id).bind(a.digest.as_slice()).execute(&mut *tx).await?;
    sqlx::query("DELETE FROM admin_pending_auth WHERE user_id=$1").bind(a.user_id).execute(&mut *tx).await?;
    super::admin_access::audited(&mut tx,a.user_id,a.user_id,&format!("unlink:{}",p.code())).await?;
    tx.commit().await?;
    Ok(Redirect::to("/admin/security"))
}
