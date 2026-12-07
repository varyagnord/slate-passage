use reqwest::Client;
use sqlx::PgPool;
use std::{sync::Arc, time::Duration};
use tokio::sync::Semaphore;

use crate::config::AppConfig;

#[derive(Clone)]
pub struct AppState {
    pub db: PgPool,
    pub config: AppConfig,
    pub http: Client,
    pub ai_http: Client,
    pub media_jobs: Arc<Semaphore>,
    pub presentation: Arc<crate::routes::presentation::Cache>,
    pub password_checks: Arc<Semaphore>,
    pub speech_jobs: Arc<Semaphore>,
}

impl AppState {
    pub fn new(db: PgPool, config: AppConfig) -> anyhow::Result<Self> {
        Ok(Self {
            db,
            config,
            http: Client::builder().timeout(Duration::from_secs(30)).build()?,
            ai_http: crate::services::ai_provider::client()?,
            media_jobs: Arc::new(Semaphore::new(1)),
            presentation: Arc::default(),
            password_checks: Arc::new(Semaphore::new(4)),
            speech_jobs: Arc::new(Semaphore::new(2)),
        })
    }
}
