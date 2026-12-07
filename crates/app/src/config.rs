use std::{env, path::PathBuf};

use anyhow::{Context, ensure};
use url::Url;

#[derive(Clone)]
pub struct AppConfig {
    pub app_host: String,
    pub app_port: u16,
    pub primary_origin: Url,
    pub docs_origin: Url,
    pub static_dir: PathBuf,
    pub media_dir: PathBuf,
    pub media_ffmpeg_enabled: bool,
    pub release_dir: PathBuf,
    pub database_url: String,
    pub platform_fee_bps: i64,
    pub referral_reward_bps: i64,
    pub default_hold_days: i64,
    pub ai_base_url: String,
    pub ai_api_key: String,
    pub ai_chat_model: String,
    pub ai_translate_model: String,
    pub cloudpayments_public_id: String,
    pub cloudpayments_api_secret: String,
    pub cloudpayments_retired_test_public_id: String,
    pub cloudpayments_retired_test_secret: String,
    pub cloudpayments_fiscal_mode: String,
    pub cloudpayments_mode: String,
    pub cloudkassir_api_secret: String,
    pub cloudpayments_live_scope: String,
    pub cloudpayments_smoke_buyer: Option<uuid::Uuid>,
    pub cloudpayments_smoke_email: String,
    pub cloudpayments_test_buyer: Option<uuid::Uuid>,
    pub cloudpayments_smoke_module: String,
    pub cloudpayments_company_card: bool,
    pub activation_issuers: std::collections::BTreeMap<String,crate::services::marketplace_activation::Issuer>,
    pub yookassa_shop_id: String,
    pub yookassa_secret_key: String,
}

impl AppConfig {
    pub fn from_env() -> anyhow::Result<Self> {
        Ok(Self {
            app_host: env::var("APP_HOST").unwrap_or_else(|_| "0.0.0.0".into()),
            app_port: env::var("APP_PORT")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(8080),
            primary_origin: site_origin("PRIMARY_ORIGIN", "PRIMARY_DOMAIN", "miropencart.ru")?,
            docs_origin: site_origin("DOCS_ORIGIN", "DOCS_DOMAIN", "docs.miropencart.ru")?,
            static_dir: env::var_os("STATIC_DIR")
                .map_or_else(|| PathBuf::from("crates/templates/static"), PathBuf::from),
            media_dir: env::var_os("MEDIA_DIR")
                .map_or_else(|| PathBuf::from("storage/public"), PathBuf::from),
            media_ffmpeg_enabled: env::var("MEDIA_FFMPEG_ENABLED").map_or(true, |value| matches!(value.as_str(), "1" | "true")),
            release_dir: env::var_os("RELEASE_DIR")
                .map_or_else(|| PathBuf::from("storage/releases"), PathBuf::from),
            database_url: env::var("DATABASE_URL")?,
            platform_fee_bps: env::var("PLATFORM_FEE_BPS")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(1500),
            referral_reward_bps: env::var("REFERRAL_REWARD_BPS")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(500),
            default_hold_days: env::var("DEFAULT_HOLD_DAYS")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(14),
            ai_base_url: env::var("AI_BASE_URL")
                .unwrap_or_else(|_| "https://api.openai.com/v1".into()),
            ai_api_key: env::var("AI_API_KEY").unwrap_or_default(),
            ai_chat_model: env::var("AI_CHAT_MODEL").unwrap_or_else(|_| "gpt-4o-mini".into()),
            ai_translate_model: env::var("AI_TRANSLATE_MODEL")
                .unwrap_or_else(|_| "gpt-4o-mini".into()),
            cloudpayments_public_id: env::var("CLOUDPAYMENTS_PUBLIC_ID").unwrap_or_default(),
            cloudpayments_api_secret: env::var("CLOUDPAYMENTS_API_SECRET").unwrap_or_default(),
            cloudpayments_retired_test_public_id: env::var("CLOUDPAYMENTS_RETIRED_TEST_PUBLIC_ID").unwrap_or_default(),
            cloudpayments_retired_test_secret: env::var("CLOUDPAYMENTS_RETIRED_TEST_API_SECRET").unwrap_or_default(),
            cloudpayments_fiscal_mode: env::var("CLOUDPAYMENTS_FISCAL_MODE")
                .unwrap_or_else(|_| "cloud_kassir_own_kkt".into()),
            cloudpayments_mode: env::var("CLOUDPAYMENTS_MODE").unwrap_or_default(),
            cloudkassir_api_secret: env::var("CLOUDKASSIR_API_SECRET").unwrap_or_default(),
            cloudpayments_live_scope: env::var("CLOUDPAYMENTS_LIVE_SCOPE").unwrap_or_default(),
            cloudpayments_smoke_buyer: env::var("CLOUDPAYMENTS_SMOKE_BUYER").ok()
                .filter(|value| !value.is_empty()).map(|value| value.parse())
                .transpose().context("Некорректный CLOUDPAYMENTS_SMOKE_BUYER")?,
            cloudpayments_test_buyer: env::var("CLOUDPAYMENTS_TEST_BUYER").ok()
                .filter(|value| !value.is_empty()).map(|value| value.parse())
                .transpose().context("Некорректный CLOUDPAYMENTS_TEST_BUYER")?,
            cloudpayments_smoke_email: env::var("CLOUDPAYMENTS_SMOKE_EMAIL").unwrap_or_default(),
            cloudpayments_smoke_module: env::var("CLOUDPAYMENTS_SMOKE_MODULE").unwrap_or_default(),
            cloudpayments_company_card: env::var("CLOUDPAYMENTS_COMPANY_CARD").as_deref() == Ok("1"),
            activation_issuers: crate::services::marketplace_activation::issuers()?,
            yookassa_shop_id: env::var("YOOKASSA_SHOP_ID").unwrap_or_default(),
            yookassa_secret_key: env::var("YOOKASSA_SECRET_KEY").unwrap_or_default(),
        })
    }

    pub fn check_release_storage(&self) -> anyhow::Result<()> {
        std::fs::create_dir_all(&self.release_dir)?;
        let private = self.release_dir.canonicalize()?;
        for public in [&self.static_dir,&self.media_dir] {
            std::fs::create_dir_all(public)?;
            ensure!(!private.starts_with(public.canonicalize()?),
                "RELEASE_DIR должен находиться вне STATIC_DIR и MEDIA_DIR");
        }
        Ok(())
    }

}

fn site_origin(origin_var: &str, domain_var: &str, default_domain: &str) -> anyhow::Result<Url> {
    let value = env::var(origin_var).unwrap_or_else(|_| {
        let host = env::var(domain_var).unwrap_or_else(|_| default_domain.into());
        format!("https://{host}")
    });
    let origin = Url::parse(&value).with_context(|| format!("Некорректный {origin_var}"))?;
    let local = origin.host_str().is_some_and(|host| {
        matches!(host, "localhost" | "127.0.0.1" | "[::1]") || host.ends_with(".localhost")
    });
    ensure!(
        (origin.scheme() == "https" || (origin.scheme() == "http" && local))
            && origin.has_host()
            && origin.username().is_empty()
            && origin.password().is_none()
            && origin.path() == "/"
            && origin.query().is_none()
            && origin.fragment().is_none(),
        "{origin_var} должен содержать HTTPS-адрес сайта или локальный HTTP-адрес без пути"
    );
    Ok(origin)
}
