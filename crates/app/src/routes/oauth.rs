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
    customer,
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
    enabled: bool,
    auto_register: bool,
    request_email: bool,
    request_phone: bool,
    request_inn: bool,
    sber_scope_tier: String,
    client_id: String,
    secret_ciphertext: Option<Vec<u8>>,
}

async fn config(state: &AppState, provider: Provider) -> Result<Config, AppError> {
    Ok(sqlx::query_as(
        "SELECT enabled,auto_register,request_email,request_phone,request_inn,sber_scope_tier,client_id,secret_ciphertext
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

pub async fn buttons(state: &AppState, register: bool) -> Result<(bool, bool, bool), AppError> {
    let uses: Vec<String> = sqlx::query_scalar(
        "SELECT provider FROM customer_oauth_config WHERE enabled AND ($1=false OR auto_register)",
    )
    .bind(register)
    .fetch_all(&state.db)
    .await?;
    Ok((
        uses.iter().any(|p| p == "yandex"),
        uses.iter().any(|p| p == "vk"),
        uses.iter().any(|p| p == "sber") && state.russian_ca.client().await.is_some(),
    ))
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
    Ok(HtmlTemplate(OAuthSettingsTemplate {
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
    if !admin.fresh { return Err(AppError::Unauthorized); }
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
    #[serde(default)]
    sber_scope_tier: String,
}

pub async fn save(
    State(state): State<AppState>,
    Path(name): Path<String>,
    Form(form): Form<SettingsForm>,
) -> Result<Redirect, AppError> {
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
        "SELECT enabled,auto_register,request_email,request_phone,request_inn,sber_scope_tier,client_id,secret_ciphertext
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
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM oauth_accounts WHERE provider=$1)")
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
             sber_scope_tier=$7,client_id=$8,secret_ciphertext=$9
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
enum Intent {
    Login,
    Link,
    Reauth,
}

#[derive(Deserialize)]
pub struct Start {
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
    if !cfg.enabled || provider == Provider::Sber && state.russian_ca.client().await.is_none() {
        return Err(AppError::NotFound);
    }
    let (purpose, user) = match form.purpose {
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
        "INSERT INTO customer_oauth_states (state_hash,browser_hash,provider,client_id,verifier,purpose,user_id,customer_session_hash,expires_at)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,now()+interval '10 minutes')"
    ).bind(state_hash.as_slice()).bind(browser_hash.as_slice()).bind(provider.code()).bind(&cfg.client_id)
    .bind(&verifier).bind(purpose).bind(user.as_ref().map(|u|u.id)).bind(user.as_ref().map(|u|u.digest.as_slice()))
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
            if cfg.request_email {
                args.append_pair("optional_scope", "login:email");
            }
            if purpose == "link" {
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
    client_id: String,
    verifier: String,
    purpose: String,
    user_id: Option<Uuid>,
    customer_session_hash: Option<Vec<u8>>,
}

struct Profile {
    subject: String,
    name: String,
    email: Option<String>,
    phone: Option<String>,
    inn: Option<String>,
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
         RETURNING client_id,verifier,purpose,user_id,customer_session_hash",
    ).bind(state_hash.as_slice()).bind(browser_hash.as_slice()).bind(provider.code()).fetch_optional(&state.db).await?.ok_or(AppError::Forbidden)?;
    let clear = Kind::OAuth.clear(&state);
    let cfg = config(&state, provider).await?;
    if !cfg.enabled || cfg.client_id != flow.client_id || query.error.is_some() {
        return session::redirect("/auth/login?notice=oauth", clear);
    }
    let profile = match profile(&state, provider, &cfg, &flow, nonce, &query).await {
        Ok(value) => value,
        Err(_) => {
            tracing::warn!(
                provider = provider.code(),
                "OAuth callback: provider exchange failed"
            );
            return session::redirect("/auth/login?notice=oauth", clear);
        }
    };
    let actor = customer::current(&state, &headers).await?;
    let mut tx = state.db.begin().await?;
    let unchanged: Option<bool> = sqlx::query_scalar(
        "SELECT enabled AND auto_register=$3 AND request_email=$4 AND secret_ciphertext IS NOT DISTINCT FROM $5
           AND request_phone=$6 AND request_inn=$7 AND sber_scope_tier=$8
         FROM customer_oauth_config WHERE provider=$1 AND client_id=$2 FOR SHARE",
    )
    .bind(provider.code())
    .bind(&flow.client_id)
    .bind(cfg.auto_register)
    .bind(cfg.request_email)
    .bind(cfg.secret_ciphertext.as_deref())
    .bind(cfg.request_phone)
    .bind(cfg.request_inn)
    .bind(&cfg.sber_scope_tier)
    .fetch_optional(&mut *tx)
    .await?;
    if unchanged != Some(true) {
        return Err(AppError::Forbidden);
    }
    // Serialize creation and attachment of one provider identity, including first logins racing each other.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("oauth:{}:{}", provider.code(), profile.subject))
        .execute(&mut *tx)
        .await?;
    let linked: Option<Uuid> = sqlx::query_scalar(
        "SELECT user_id FROM oauth_accounts WHERE provider=$1 AND provider_user_id=$2",
    )
    .bind(provider.code())
    .bind(&profile.subject)
    .fetch_optional(&mut *tx)
    .await?;

    if flow.purpose != "login" {
        let user = actor
            .as_ref()
            .filter(|user| {
                Some(user.id) == flow.user_id
                    && Some(user.digest.as_slice()) == flow.customer_session_hash.as_deref()
            })
            .ok_or(AppError::Unauthorized)?;
        lock_actor(&mut tx, user, flow.purpose == "link").await?;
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

    let id = if let Some(id) = linked {
        lock_customer(&mut tx, id).await?;
        id
    } else {
        if actor.is_some() || !cfg.auto_register {
            return session::redirect("/auth/login?notice=oauth", clear);
        }
        if let Some(email) = &profile.email {
            let occupied: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM users WHERE lower(btrim(email))=$1)",
            )
            .bind(email)
            .fetch_one(&mut *tx)
            .await?;
            if occupied {
                return session::redirect("/auth/login?notice=link", clear);
            }
        }
        let id = sqlx::query_scalar(
            "WITH new_user AS (SELECT uuidv7() AS id)
             INSERT INTO users (id,username,ref_code,display_name)
             SELECT id,'customer_'||id,id::text,$1 FROM new_user RETURNING id",
        )
        .bind(&profile.name)
        .fetch_one(&mut *tx)
        .await?;
        insert_link(&mut tx, id, provider, &profile).await?;
        id
    };
    if let Some(actor) = actor {
        sqlx::query("DELETE FROM customer_sessions WHERE token_hash=$1")
            .bind(actor.digest.as_slice())
            .execute(&mut *tx)
            .await?;
    }
    let token = customer::issue_session(&mut tx, id).await?;
    tx.commit().await?;
    let mut response = customer::account_redirect(&state, token)?;
    session::append_cookie(&mut response, clear)?;
    Ok(response)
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
    fresh: bool,
) -> Result<(), AppError> {
    lock_customer(tx, user.id).await?;
    let active: Option<bool> = sqlx::query_scalar(
        "SELECT true FROM customer_sessions WHERE token_hash=$1 AND user_id=$2
         AND expires_at>now() AND (NOT $3 OR fresh_until>now()) FOR SHARE",
    )
    .bind(user.digest.as_slice())
    .bind(user.id)
    .bind(fresh)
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
    lock_actor(&mut tx, &user, true).await?;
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
