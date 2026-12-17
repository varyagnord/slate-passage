use std::{
    collections::BTreeMap,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use hmac::{Hmac, KeyInit, Mac};
use serde::Deserialize;
use sha2::Sha256;
use url::Url;
use uuid::Uuid;

use crate::state::AppState;

#[derive(Clone, Deserialize)]
pub struct Issuer {
    endpoint: Url,
    signing_key: String,
    #[serde(default)]
    pub(crate) test_domains: bool,
}

impl Issuer {
    fn valid(&self) -> bool {
        self.endpoint.scheme() == "https"
            && self.endpoint.has_host()
            && self.endpoint.username().is_empty()
            && self.endpoint.password().is_none()
            && self.endpoint.query().is_none()
            && self.endpoint.fragment().is_none()
            && self.signing_key.len() >= 32
    }
}

pub fn issuers() -> anyhow::Result<BTreeMap<String, Issuer>> {
    let mut issuers: BTreeMap<String, Issuer> = std::env::var("MIROPENCART_ACTIVATION_ISSUERS")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .map(|v| serde_json::from_str(&v))
        .transpose()
        .map_err(|_| anyhow::anyhow!("Проверьте конфигурацию сервисов активации"))?
        .unwrap_or_default();
    if let (Ok(endpoint), Ok(key)) = (
        std::env::var("STRIZH_MARKETPLACE_URL"),
        std::env::var("STRIZH_MARKETPLACE_KEY"),
    ) && let Ok(endpoint) = Url::parse(&endpoint)
    {
        let issuer = Issuer {
            endpoint,
            signing_key: key,
            // Strizh keys its grants by (sku, purchase, domain).
            test_domains: std::env::var("STRIZH_MARKETPLACE_CATALOG").as_deref()==Ok("1"),
        };
        if issuer.valid() {
            let skus: &[&str] = if std::env::var("STRIZH_MARKETPLACE_CATALOG").as_deref()==Ok("1") {
                &["tbank_acquiring","index_now","indexing_google_api","batch_edit_sapsan","social_login"]
            } else { &["tbank_acquiring"] };
            for sku in skus { issuers.entry((*sku).into()).or_insert_with(||issuer.clone()); }
        }
    }
    anyhow::ensure!(
        issuers.iter().all(|(sku, issuer)| !sku.is_empty()
            && sku.len() <= 100
            && sku
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
            && issuer.valid()),
        "Некорректный адрес или ключ сервиса активации"
    );
    Ok(issuers)
}

pub fn configured(state: &AppState) -> bool {
    !state.config.activation_issuers.is_empty()
}
pub fn can_deliver(state: &AppState, sku: &str) -> bool {
    state.config.activation_issuers.contains_key(sku)
}

#[derive(sqlx::FromRow)]
struct Event {
    id: Uuid,
    item_id: Uuid,
    domain: String,
    kind: String,
    sku: String,
    active_purchase: bool,
}

impl Event {
    fn payload(&self) -> anyhow::Result<Vec<u8>> {
        Ok(serde_json::to_vec(&serde_json::json!({
            "event":self.id,"purchase":self.item_id,"domain":self.domain,
            "action":self.kind,"sku":self.sku,
        }))?)
    }
}

pub async fn run(state: AppState) {
    if !configured(&state) {
        return;
    }
    let Ok(http) = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(8))
        .build()
    else {
        return;
    };
    loop {
        let delay = match deliver(&state, &http).await {
            Ok(true) => Duration::from_millis(100),
            Ok(false) => Duration::from_secs(3),
            Err(error) => {
                tracing::warn!(%error,"Marketplace activation worker could not update outbox");
                Duration::from_secs(10)
            }
        };
        tokio::time::sleep(delay).await;
    }
}

async fn deliver(state: &AppState, http: &reqwest::Client) -> anyhow::Result<bool> {
    let skus: Vec<_> = state.config.activation_issuers.keys().collect();
    let mut tx = state.db.begin().await?;
    let event: Option<Event> = sqlx::query_as(
        "SELECT a.id,a.item_id,a.domain,a.kind,m.activation_sku AS sku,(o.status='paid' AND i.refunded_by IS NULL) AS active_purchase
         FROM marketplace_activation_events a JOIN order_items i ON i.id=a.item_id
         JOIN modules m ON m.id=i.module_id JOIN orders o ON o.id=i.order_id
         WHERE a.delivered_at IS NULL AND a.next_attempt_at<=now() AND m.activation_sku=ANY($1)
         ORDER BY a.next_attempt_at,a.id LIMIT 1 FOR UPDATE OF a SKIP LOCKED"
    ).bind(skus).fetch_optional(&mut *tx).await?;
    let Some(event) = event else {
        return Ok(false);
    };
    let success = if event.kind == "grant" && !event.active_purchase {
        true
    } else {
        let issuer = state
            .config
            .activation_issuers
            .get(&event.sku)
            .ok_or_else(|| anyhow::anyhow!("Issuer missing"))?;
        let body = event.payload()?;
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)?
            .as_secs()
            .to_string();
        let mut mac = Hmac::<Sha256>::new_from_slice(issuer.signing_key.as_bytes())
            .map_err(|_| anyhow::anyhow!("invalid marketplace key"))?;
        mac.update(timestamp.as_bytes());
        mac.update(b".");
        mac.update(&body);
        let tag = STANDARD.encode(mac.finalize().into_bytes());
        http.post(issuer.endpoint.clone())
            .header("X-Marketplace-Timestamp", timestamp)
            .header("X-Marketplace-Signature", tag)
            .header("Content-Type", "application/json")
            .body(body)
            .send()
            .await
            .is_ok_and(|r| r.status() == reqwest::StatusCode::NO_CONTENT)
    };
    sqlx::query(
        "UPDATE marketplace_activation_events SET attempts=attempts+1,
           next_attempt_at=now()+make_interval(secs=>least(3600,5*(1<<least(attempts,10)))),
           delivered_at=CASE WHEN $2 THEN now() END WHERE id=$1",
    )
    .bind(event.id)
    .bind(success)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}
