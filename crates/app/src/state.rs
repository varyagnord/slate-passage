use reqwest::Client;
use sqlx::PgPool;
use std::{sync::Arc, time::Duration};
use tokio::sync::{Semaphore, broadcast};

use crate::config::AppConfig;

#[derive(Clone)]
pub struct AppState {
    pub db: PgPool,
    pub config: AppConfig,
    pub http: Client,
    pub password_checks: Arc<Semaphore>,
    pub chat_tx: broadcast::Sender<String>,
}

impl AppState {
    pub fn new(db: PgPool, config: AppConfig) -> anyhow::Result<Self> {
        let (chat_tx, _) = broadcast::channel(256);

        Ok(Self {
            db,
            config,
            http: Client::builder().timeout(Duration::from_secs(30)).build()?,
            password_checks: Arc::new(Semaphore::new(4)),
            chat_tx,
        })
    }
}
