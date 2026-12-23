use reqwest::Client;
use sqlx::PgPool;
use std::{sync::Arc, time::Duration};
use tokio::sync::Semaphore;

use crate::config::AppConfig;

#[derive(Clone)]
pub struct AppState {
    pub db: PgPool,
    pub priority: Arc<crate::priority::Priority>,
    pub config: AppConfig,
    pub http: Client,
    pub russian_ca: crate::services::russian_ca::RussianCaStore,
    pub oauth_http: Client,
    pub ai_http: Client,
    pub media_jobs: Arc<Semaphore>,
    pub presentation: Arc<crate::routes::presentation::Cache>,
    pub cache: Arc<crate::services::cache::SiteCache>,
    pub password_checks: Arc<Semaphore>,
    pub speech_jobs: Arc<Semaphore>,
    pub chat_hub: Arc<crate::services::chat_hub::ChatHub>,
    pub polite_http: Arc<crate::services::polite_http::PoliteHostHub>,
}

impl AppState {
    pub fn new(db: PgPool, config: AppConfig) -> anyhow::Result<Self> {
        Ok(Self {
            priority: Arc::new(crate::priority::Priority::new(db.clone())),
            db,
            config,
            http: Client::builder().timeout(Duration::from_secs(30)).build()?,
            russian_ca: crate::services::russian_ca::RussianCaStore::default(),
            oauth_http: Client::builder().redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(15)).build()?,
            ai_http: crate::services::ai_provider::client()?,
            media_jobs: Arc::new(Semaphore::new(1)),
            presentation: Arc::default(),
            cache: Arc::new(crate::services::cache::SiteCache::from_env()),
            password_checks: Arc::new(Semaphore::new(4)),
            speech_jobs: Arc::new(Semaphore::new(2)),
            chat_hub: Arc::new(crate::services::chat_hub::ChatHub::from_env()),
            polite_http: Arc::new(crate::services::polite_http::PoliteHostHub::from_env()?),
        })
    }

    /// Creates a handle sharing all caches and HTTP clients while using a dedicated DB pool
    /// (used to isolate background workers from live HTTP traffic).
    pub fn with_db(&self, db: PgPool) -> Self {
        Self {
            db,
            priority: self.priority.clone(),
            config: self.config.clone(),
            http: self.http.clone(),
            russian_ca: self.russian_ca.clone(),
            oauth_http: self.oauth_http.clone(),
            ai_http: self.ai_http.clone(),
            media_jobs: self.media_jobs.clone(),
            presentation: self.presentation.clone(),
            cache: self.cache.clone(),
            password_checks: self.password_checks.clone(),
            speech_jobs: self.speech_jobs.clone(),
            chat_hub: self.chat_hub.clone(),
            polite_http: self.polite_http.clone(),
        }
    }
}
