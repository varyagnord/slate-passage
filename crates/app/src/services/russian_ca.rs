use std::{sync::Arc, time::Duration};

use anyhow::{Context, ensure};
use reqwest::{Certificate, Client, redirect::Policy};
use sqlx::PgPool;
use tokio::sync::{Mutex, RwLock};
use x509_parser::pem::Pem;

use super::{
    sber_identity,
    signature_crypto::{allows_sber_mtls_token, gost_ready, secret_file, sha256},
};
use crate::state::AppState;

const MAX_PEM_BYTES: usize = 64 * 1024;
const SOURCES: [(&str, &str, &str); 2] = [
    (
        "russian_trusted_root_ca",
        "russian_trusted_root_ca_pem.crt",
        "SBER_ROOT_CA_SHA256",
    ),
    (
        "russian_trusted_sub_ca",
        "russian_trusted_sub_ca_pem.crt",
        "SBER_SUB_CA_SHA256",
    ),
];

#[derive(sqlx::FromRow)]
pub struct RussianCaCertStatus {
    pub id: String,
    pub common_name: String,
    pub sha256: String,
    pub updated_at: String,
    pub last_checked_at: String,
}

#[derive(Clone, Default)]
pub struct RussianCaStore {
    client: Arc<RwLock<Option<Client>>>,
    refresh: Arc<Mutex<()>>,
}

impl RussianCaStore {
    pub async fn client(&self) -> Option<Client> {
        self.client.read().await.clone()
    }

    pub async fn clear(&self) {
        *self.client.write().await = None;
    }

    fn configured() -> bool {
        SOURCES.iter().all(|(_, _, pin)| {
            std::env::var(pin)
                .ok()
                .is_some_and(|pin| pin.len() == 64 && pin.bytes().all(|b| b.is_ascii_hexdigit()))
        }) && (allows_sber_mtls_token() || secret_file("SBER_SIGNING_PUBLIC_KEY_PEM").is_some())
            && std::env::var("SBER_OIDC_ISSUER").is_ok_and(|value| {
                value == "id.sber.ru"
                    || reqwest::Url::parse(&value).is_ok_and(|url| url.scheme() == "https")
            })
    }

    async fn build_client(db: &PgPool, root: &str) -> anyhow::Result<Client> {
        if secret_file("SBER_SIGNING_PUBLIC_KEY_PEM").is_some() {
            ensure!(gost_ready().await, "GOST OpenSSL engine is unavailable");
        }
        Ok(Client::builder()
            .redirect(Policy::none())
            .https_only(true)
            .no_proxy()
            .timeout(Duration::from_secs(15))
            .tls_certs_only([Certificate::from_pem(root.as_bytes())?])
            .identity(sber_identity::load(db).await?)
            .build()?)
    }

    pub async fn bootstrap_from_db(&self, db: &PgPool) -> anyhow::Result<()> {
        let mut root = None;
        for (id, _, pin) in SOURCES {
            let pem: String =
                sqlx::query_scalar("SELECT pem_body FROM russian_ca_certificates WHERE id=$1")
                    .bind(id)
                    .fetch_one(db)
                    .await?;
            fingerprint(&pem, pin)?;
            if root.is_none() {
                root = Some(pem);
            }
        }
        let client = Self::build_client(db, &root.context("Missing Russian CA root")?).await?;
        *self.client.write().await = Some(client);
        Ok(())
    }

    pub async fn refresh_from_mincifry(&self, db: &PgPool) -> anyhow::Result<()> {
        ensure!(
            Self::configured(),
            "Configure Sber mTLS, CA fingerprints and signing key"
        );
        let _lock = self.refresh.lock().await;
        let fetcher = Client::builder()
            .redirect(Policy::none())
            .timeout(Duration::from_secs(15))
            .build()?;
        let mut downloaded = Vec::new();
        for (id, file, pin) in SOURCES {
            let url = format!("https://gu-st.ru/content/lending/{file}");
            let local = sqlx::query_as::<_, (String, bool)>(
                "SELECT pem_body, auto_update_enabled FROM russian_ca_certificates WHERE id=$1",
            )
            .bind(id)
            .fetch_optional(db)
            .await?;
            let pem = if let Some((cached, false)) = local {
                cached
            } else {
                let mut response = fetcher.get(&url).send().await?.error_for_status()?;
                let mut bytes = Vec::new();
                while let Some(chunk) = response.chunk().await? {
                    ensure!(
                        bytes.len() + chunk.len() <= MAX_PEM_BYTES,
                        "CA response too large"
                    );
                    bytes.extend_from_slice(&chunk);
                }
                String::from_utf8(bytes)?
            };
            let (sha, name) = fingerprint(&pem, pin)?;
            downloaded.push((id, url, pem, sha, name));
        }
        let client = Self::build_client(db, &downloaded[0].2).await?;
        let mut tx = db.begin().await?;
        for (id, url, pem, sha, name) in downloaded {
            sqlx::query(
                "INSERT INTO russian_ca_certificates(id,common_name,source_url,pem_body,sha256)
                 VALUES($1,$2,$3,$4,$5)
                 ON CONFLICT(id) DO UPDATE SET common_name=excluded.common_name,
                    source_url=excluded.source_url, pem_body=excluded.pem_body, sha256=excluded.sha256,
                    last_checked_at=now(), updated_at=CASE WHEN russian_ca_certificates.sha256<>excluded.sha256
                        THEN now() ELSE russian_ca_certificates.updated_at END",
            ).bind(id).bind(name).bind(url).bind(pem).bind(sha).execute(&mut *tx).await?;
        }
        tx.commit().await?;
        *self.client.write().await = Some(client);
        Ok(())
    }

    pub async fn status_list(&self, db: &PgPool) -> Result<Vec<RussianCaCertStatus>, sqlx::Error> {
        sqlx::query_as(
            "SELECT id,common_name,sha256,
             to_char(updated_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI') AS updated_at,
             to_char(last_checked_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI') AS last_checked_at
             FROM russian_ca_certificates ORDER BY id",
        ).fetch_all(db).await
    }
}

pub(super) fn fingerprint(pem: &str, pin: &str) -> anyhow::Result<(String, String)> {
    ensure!(pem.len() <= MAX_PEM_BYTES, "CA PEM too large");
    let mut pems = Pem::iter_from_buffer(pem.as_bytes());
    let cert = pems.next().context("Missing CA PEM")??;
    ensure!(
        pems.next().is_none() && cert.label == "CERTIFICATE",
        "Expected one CA PEM"
    );
    let sha = sha256(&cert.contents);
    ensure!(
        sha.eq_ignore_ascii_case(&std::env::var(pin)?),
        "CA fingerprint mismatch ({pin})"
    );
    let parsed = cert.parse_x509()?;
    ensure!(
        parsed.is_ca() && parsed.validity().is_valid(),
        "CA certificate is invalid or expired"
    );
    Ok((sha, parsed.subject().to_string()))
}

pub async fn run_auto_updater(state: AppState) {
    if !RussianCaStore::configured() {
        return;
    }
    if let Err(error) = state.russian_ca.bootstrap_from_db(&state.db).await {
        tracing::info!(%error, "Sber ID CA cache is not ready");
    }
    loop {
        if let Err(error) = state.russian_ca.refresh_from_mincifry(&state.db).await {
            tracing::warn!(%error, "Sber ID CA refresh failed");
        }
        tokio::time::sleep(Duration::from_secs(24 * 60 * 60)).await;
    }
}
