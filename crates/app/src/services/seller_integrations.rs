use std::{
    net::{IpAddr, SocketAddr},
    time::Duration,
};

use aes_gcm::{
    Aes256Gcm, KeyInit, Nonce,
    aead::{Aead, Payload},
};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use hmac::{Hmac, Mac};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::Sha256;
use sqlx::{Postgres, Transaction};
use url::Url;
use uuid::Uuid;

use crate::{error::AppError, state::AppState};

const RETRIES: [i64; 6] = [60, 300, 900, 3600, 21600, 86400];
const REPLY_LIMIT: usize = 8192;
const KEY_AAD: &[u8] = b"miropencart/seller-webhook/v1";

fn cipher() -> anyhow::Result<Aes256Gcm> {
    let encoded = std::env::var("SELLER_WEBHOOK_KEY")
        .map_err(|_| anyhow::anyhow!("SELLER_WEBHOOK_KEY is missing"))?;
    let key = URL_SAFE_NO_PAD.decode(encoded.trim())?;
    Aes256Gcm::new_from_slice(&key).map_err(|_| anyhow::anyhow!("Invalid SELLER_WEBHOOK_KEY"))
}

pub fn seal(value: &str) -> anyhow::Result<Vec<u8>> {
    let mut nonce = [0; 12];
    getrandom::fill(&mut nonce).map_err(|_| anyhow::anyhow!("Failed to generate nonce"))?;
    let bytes = cipher()?
        .encrypt(
            Nonce::from(nonce).as_ref(),
            Payload {
                msg: value.as_bytes(),
                aad: KEY_AAD,
            },
        )
        .map_err(|_| anyhow::anyhow!("Failed to encrypt webhook key"))?;
    Ok([nonce.as_slice(), &bytes].concat())
}

fn unseal(value: &[u8]) -> anyhow::Result<String> {
    let (nonce, bytes) = value
        .split_at_checked(12)
        .ok_or_else(|| anyhow::anyhow!("Invalid webhook key"))?;
    let nonce: [u8; 12] = nonce.try_into()?;
    let secret = cipher()?
        .decrypt(
            Nonce::from(nonce).as_ref(),
            Payload {
                msg: bytes,
                aad: KEY_AAD,
            },
        )
        .map_err(|_| anyhow::anyhow!("Failed to decrypt webhook key"))?;
    Ok(String::from_utf8(secret)?)
}

pub fn new_secret() -> anyhow::Result<String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|_| anyhow::anyhow!("Failed to generate webhook key"))?;
    Ok(format!("whsec_{}", STANDARD.encode(bytes)))
}

pub fn endpoint(value: &str) -> Result<Url, AppError> {
    let invalid = || AppError::BadRequest("Укажите публичный HTTPS-адрес вебхука".into());
    let url = Url::parse(value).map_err(|_| invalid())?;
    if value.len() > 1024
        || url.scheme() != "https"
        || url.port_or_known_default() != Some(443)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || !matches!(url.host(), Some(url::Host::Domain(host)) if host.contains('.') && !host.ends_with('.'))
    {
        return Err(invalid());
    }
    Ok(url)
}

fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !(a == 0
                || a == 10
                || a == 127
                || a >= 224
                || (a == 100 && (64..128).contains(&b))
                || (a == 169 && b == 254)
                || (a == 172 && (16..32).contains(&b))
                || (a == 192 && b == 168)
                || (a == 192 && b == 0 && (c == 0 || c == 2))
                || (a == 192 && b == 88 && c == 99)
                || (a == 198 && (b == 18 || b == 19 || (b == 51 && c == 100)))
                || (a == 203 && b == 0 && c == 113))
        }
        IpAddr::V6(ip) => {
            let [a, b, ..] = ip.segments();
            a & 0xE000 == 0x2000
                && a != 0x2002
                && a != 0x3fff
                && !(a == 0x2001 && (b < 0x200 || b == 0xdb8))
        }
    }
}

async fn destination(url: &Url) -> Result<reqwest::Client, &'static str> {
    let host = url.host_str().ok_or("invalid_address")?;
    let addresses: Vec<SocketAddr> =
        tokio::time::timeout(Duration::from_secs(3), tokio::net::lookup_host((host, 443)))
            .await
            .map_err(|_| "dns_timeout")?
            .map_err(|_| "dns_failure")?
            .collect();
    if addresses.is_empty() || addresses.iter().any(|address| !public_ip(address.ip())) {
        return Err("blocked_address");
    }
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(4))
        .timeout(Duration::from_secs(9))
        .resolve_to_addrs(host, &addresses)
        .build()
        .map_err(|_| "transport_error")
}

fn signature(secret: &str, id: Uuid, time: u64, body: &[u8]) -> anyhow::Result<String> {
    let key = STANDARD.decode(
        secret
            .strip_prefix("whsec_")
            .ok_or_else(|| anyhow::anyhow!("Invalid webhook key"))?,
    )?;
    let mut mac =
        <Hmac<Sha256> as hmac::KeyInit>::new_from_slice(&key).expect("HMAC accepts all lengths");
    mac.update(format!("{id}.{time}.").as_bytes());
    mac.update(body);
    Ok(format!(
        "v1,{}",
        STANDARD.encode(mac.finalize().into_bytes())
    ))
}

type DbTx<'a> = Transaction<'a, Postgres>;

pub async fn purchase_message(
    tx: &mut DbTx<'_>,
    item: Uuid,
    owner: Uuid,
    key: &str,
    language: &str,
    body: &str,
) -> Result<Uuid, AppError> {
    let body = body.trim();
    if body.is_empty() || body.chars().count() > 2000 {
        return Err(AppError::BadRequest(
            "Сообщение должно содержать от 1 до 2000 символов".into(),
        ));
    }
    let row: Option<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT i.module_id,o.buyer_id FROM order_items i JOIN orders o ON o.id=i.order_id
         JOIN cloudpayments_orders c ON c.order_id=o.id
         JOIN modules m ON m.id=i.module_id AND m.seller_id=i.seller_id
         WHERE i.id=$1 AND i.seller_id=$2 AND o.status='paid' AND NOT c.is_test
         FOR NO KEY UPDATE OF o, i",
    )
    .bind(item)
    .bind(owner)
    .fetch_optional(&mut **tx)
    .await?;
    let (module, buyer) = row.ok_or(AppError::NotFound)?;
    if let Some(id) = sqlx::query_scalar(
        "SELECT message_id FROM seller_purchase_messages WHERE item_id=$1 AND message_key=$2",
    )
    .bind(item)
    .bind(key)
    .fetch_optional(&mut **tx)
    .await?
    {
        return Ok(id);
    }
    let thread: Uuid = sqlx::query_scalar(
        "INSERT INTO conversations(module_id,buyer_id,seller_id,has_purchased) VALUES($1,$2,$3,true)
         ON CONFLICT(module_id,buyer_id,seller_id) DO UPDATE SET has_purchased=true,updated_at=now() RETURNING id",
    ).bind(module).bind(buyer).bind(owner).fetch_one(&mut **tx).await?;
    let message: Uuid = sqlx::query_scalar(
        "INSERT INTO direct_messages(conversation_id,sender_id,source_lang,body) VALUES($1,$2,$3,$4) RETURNING id",
    ).bind(thread).bind(owner).bind(language).bind(body).fetch_one(&mut **tx).await?;
    sqlx::query("INSERT INTO seller_purchase_messages(item_id,sender_id,message_key,message_id) VALUES($1,$2,$3,$4)")
        .bind(item).bind(owner).bind(key).bind(message).execute(&mut **tx).await?;
    Ok(message)
}

#[derive(sqlx::FromRow)]
struct Purchase {
    id: Uuid,
    module_id: Uuid,
    seller_id: Uuid,
    title: String,
    qty: i32,
    unit_price_kopecks: i64,
    line_total_kopecks: i64,
    platform_fee_kopecks: i64,
    seller_net_kopecks: i64,
    domains: Value,
    activation_mode: String,
    assigned_slots: i32,
    pending_slots: i32,
    endpoint_generation: Uuid,
    enabled: bool,
    send_amounts: bool,
    send_domains: bool,
    reply_template: String,
    deferred_reply_template: String,
    reply_lang: String,
}

pub enum PurchaseEvent<'a> {
    Paid,
    Refunded {
        reference: &'a str,
        amount: i64,
        seller_debit: i64,
        full: bool,
    },
}

pub async fn record_purchase(
    tx: &mut DbTx<'_>,
    order: Uuid,
    event: PurchaseEvent<'_>,
) -> Result<(), AppError> {
    record_selected(tx,order,event,None).await
}

pub async fn record_selected(tx:&mut DbTx<'_>,order:Uuid,event:PurchaseEvent<'_>,selected:Option<Uuid>)->Result<(),AppError>{
    let items = sqlx::query_as::<_,Purchase>(
        "SELECT i.id,i.module_id,i.seller_id,m.title,i.qty,i.unit_price_kopecks,i.line_total_kopecks,
                i.platform_fee_kopecks,i.seller_net_kopecks,
                CASE WHEN jsonb_array_length(i.license_domains)>0 THEN i.license_domains ELSE
                    coalesce((SELECT jsonb_agg(jsonb_build_object('main', d, 'test', NULL::text)) FROM unnest(i.bound_domains) d),'[]'::jsonb)
                END AS domains,
                i.activation_mode, i.assigned_slots, i.pending_slots,
                s.endpoint_generation,s.enabled,s.send_amounts,s.send_domains,s.reply_template,s.deferred_reply_template,s.reply_lang
         FROM order_items i JOIN modules m ON m.id=i.module_id AND m.seller_id=i.seller_id
         JOIN seller_module_integrations s ON s.module_id=m.id
         JOIN users u ON u.id=i.seller_id AND u.is_seller AND u.seller_status='approved' AND NOT u.is_anonymized
         WHERE i.order_id=$1 AND ($2::uuid IS NULL OR i.id=$2)",
    ).bind(order).bind(selected).fetch_all(&mut **tx).await?;
    for item in items {
        let (kind, key, status) = match &event {
            PurchaseEvent::Paid => ("order.paid", format!("paid:{}", item.id), "paid"),
            PurchaseEvent::Refunded {
                reference, full, ..
            } => (
                "order.refunded",
                format!("refund:{reference}:{}", item.id),
                if *full {
                    "refunded"
                } else {
                    "partially_refunded"
                },
            ),
        };
        if item.enabled {
            let mut payload = json!({
                "order_id":order, "item_id":item.id, "module_id":item.module_id,
                "module_title":item.title, "quantity":item.qty, "status":status,
                "activation_mode": item.activation_mode,
                "assigned_slots": item.assigned_slots,
                "pending_slots": item.pending_slots
            });
            if item.send_amounts {
                payload["amounts"] = json!({
                    "currency":"RUB","unit_kopecks":item.unit_price_kopecks,"paid_kopecks":item.line_total_kopecks,
                    "platform_fee_kopecks":item.platform_fee_kopecks,"seller_credit_kopecks":item.seller_net_kopecks
                });
                if let PurchaseEvent::Refunded {
                    amount,
                    seller_debit,
                    ..
                } = event
                {
                    payload["amounts"]["refund_kopecks"] = json!(amount);
                    payload["amounts"]["seller_debit_kopecks"] = json!(seller_debit);
                }
            }
            if item.send_domains {
                payload["domains"] = item.domains.clone();
            }
            sqlx::query(
                "INSERT INTO seller_webhook_deliveries(module_id,seller_id,item_id,event_type,event_key,endpoint_generation,payload)
                 VALUES($1,$2,$3,$4,$5,$6,$7) ON CONFLICT(module_id,event_key) DO NOTHING",
            ).bind(item.module_id).bind(item.seller_id).bind(item.id).bind(kind).bind(&key)
                .bind(item.endpoint_generation).bind(payload).execute(&mut **tx).await?;
        }
        let active_tpl = if item.activation_mode == "deferred" && !item.deferred_reply_template.is_empty() {
            &item.deferred_reply_template
        } else {
            &item.reply_template
        };
        if matches!(event, PurchaseEvent::Paid) && !active_tpl.is_empty() {
            let reply = render_template(active_tpl, &item.title, order, item.qty);
            purchase_message(
                tx,
                item.id,
                item.seller_id,
                "auto_reply",
                &item.reply_lang,
                &reply,
            )
            .await?;
        }
    }
    Ok(())
}

pub fn render_template(template: &str, title: &str, order: Uuid, quantity: i32) -> String {
    template
        .replace("{order_id}", &order.to_string())
        .replace("{quantity}", &quantity.to_string())
        .replace("{module}", title)
        .chars()
        .take(2000)
        .collect()
}

pub fn sample(module: Uuid, send_amounts: bool, send_domains: bool) -> Value {
    let mut data = json!({
        "order_id":"00000000-0000-7000-8000-000000000001","item_id":"00000000-0000-7000-8000-000000000002",
        "module_id":module,"module_title":"Demo module","quantity":1,"status":"paid",
    });
    if send_amounts {
        data["amounts"] = json!({"currency":"RUB","unit_kopecks":49000,"paid_kopecks":49000,
            "platform_fee_kopecks":7350,"seller_credit_kopecks":41650});
    }
    if send_domains {
        data["domains"] = json!([{"main":"shop.example","test":"stage.example"}]);
    }
    data
}

#[derive(sqlx::FromRow)]
struct Delivery {
    id: Uuid,
    item_id: Option<Uuid>,
    seller_id: Uuid,
    event_type: String,
    occurred: String,
    payload: Value,
    endpoint: String,
    allowed: bool,
    secret_ciphertext: Option<Vec<u8>>,
    previous_secret: Option<Vec<u8>>,
    attempts: i32,
    attempts_since_retry: i32,
    reply_lang: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    message: String,
}

struct Attempt {
    code: Option<u16>,
    result: &'static str,
    retry: bool,
    reply: Option<String>,
}

impl Attempt {
    fn failed(code: Option<u16>, result: &'static str, retry: bool) -> Self {
        Self {
            code,
            result,
            retry,
            reply: None,
        }
    }
}

async fn deliver(delivery: &Delivery) -> Attempt {
    if !delivery.allowed {
        return Attempt::failed(None, "cancelled", false);
    }
    let Ok(url) = endpoint(&delivery.endpoint) else {
        return Attempt::failed(None, "invalid_address", false);
    };
    let client = match destination(&url).await {
        Ok(client) => client,
        Err(error) => {
            return Attempt::failed(None, error, matches!(error, "dns_timeout" | "dns_failure"));
        }
    };
    let body = json!({
        "id":delivery.id, "type":delivery.event_type, "occurred_at":delivery.occurred, "version":1,
        "test":delivery.event_type == "webhook.test", "data":delivery.payload
    })
    .to_string();
    let time = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let headers = |secret: &[u8]| -> anyhow::Result<String> {
        signature(&unseal(secret)?, delivery.id, time, body.as_bytes())
    };
    let Some(Ok(mut signed)) = delivery.secret_ciphertext.as_deref().map(headers) else {
        return Attempt::failed(None, "signing_key_unavailable", false);
    };
    if let Some(Ok(previous)) = delivery.previous_secret.as_deref().map(headers) {
        signed.push(' ');
        signed.push_str(&previous);
    }
    let response = client
        .post(url)
        .header("Content-Type", "application/json")
        .header("webhook-id", delivery.id.to_string())
        .header("webhook-timestamp", time.to_string())
        .header("webhook-signature", signed)
        .body(body)
        .send()
        .await;
    let Ok(mut response) = response else {
        return Attempt::failed(None, "transport_error", true);
    };
    let status = response.status();
    let code = Some(status.as_u16());
    if !status.is_success() {
        return Attempt::failed(
            code,
            "http_error",
            status.is_server_error() || matches!(status.as_u16(), 408 | 425 | 429),
        );
    }
    if delivery.event_type != "order.paid"
        || !response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|s| s.split(';').next() == Some("application/json"))
    {
        return Attempt {
            code,
            result: "delivered",
            retry: false,
            reply: None,
        };
    }
    let mut output = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) if output.len() + chunk.len() <= REPLY_LIMIT => output.extend(chunk),
            Ok(None) => break,
            _ => return Attempt::failed(code, "invalid_reply", false),
        }
    }
    if output.is_empty() {
        return Attempt {
            code,
            result: "delivered",
            retry: false,
            reply: None,
        };
    }
    let Ok(reply) = serde_json::from_slice::<Reply>(&output) else {
        return Attempt::failed(code, "invalid_reply", false);
    };
    if reply.message.trim().is_empty() || reply.message.chars().count() > 2000 {
        return Attempt::failed(code, "invalid_reply", false);
    }
    Attempt {
        code,
        result: "delivered",
        retry: false,
        reply: Some(reply.message),
    }
}

async fn step(state: &AppState) -> Result<bool, AppError> {
    let mut claim = state.db.begin().await?;
    let delivery: Option<Delivery> = sqlx::query_as(
        "WITH candidate AS (
            SELECT id FROM seller_webhook_deliveries
            WHERE (status='queued' AND next_attempt<=now()) OR (status='leased' AND lease_until<=now())
            ORDER BY next_attempt,id FOR UPDATE SKIP LOCKED LIMIT 1
         ), leased AS (
            UPDATE seller_webhook_deliveries d SET status='leased',lease_until=now()+interval '60 seconds',
               attempts=attempts+1,attempts_since_retry=attempts_since_retry+1
            FROM candidate WHERE d.id=candidate.id RETURNING d.*
         )
         SELECT l.id,l.item_id,l.seller_id,l.event_type,to_char(l.occurred_at AT TIME ZONE 'UTC',
                'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS occurred,
                l.payload,coalesce(s.endpoint,'') AS endpoint,
                coalesce(m.seller_id=l.seller_id AND u.is_seller AND u.seller_status='approved' AND NOT u.is_anonymized
                    AND s.endpoint_generation=l.endpoint_generation
                    AND (s.enabled OR l.event_type='webhook.test'),false) AS allowed,
                s.secret_ciphertext,
                CASE WHEN s.previous_secret_until>now() THEN s.previous_secret END AS previous_secret,
                l.attempts,l.attempts_since_retry,coalesce(s.reply_lang,'ru') AS reply_lang
         FROM leased l LEFT JOIN seller_module_integrations s ON s.module_id=l.module_id
         JOIN modules m ON m.id=l.module_id JOIN users u ON u.id=l.seller_id",
    ).fetch_optional(&mut *claim).await?;
    let Some(delivery) = delivery else {
        return Ok(false);
    };
    sqlx::query("INSERT INTO seller_webhook_attempts(delivery_id,attempt) VALUES($1,$2)")
        .bind(delivery.id)
        .bind(delivery.attempts)
        .execute(&mut *claim)
        .await?;
    claim.commit().await?;
    let attempt = deliver(&delivery).await;

    let mut finish = state.db.begin().await?;
    let current: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM seller_webhook_deliveries WHERE id=$1 AND attempts=$2 AND status='leased' FOR UPDATE)",
    ).bind(delivery.id).bind(delivery.attempts).fetch_one(&mut *finish).await?;
    if !current {
        return Ok(true);
    }
    let mut result = attempt.result;
    if let (Some(item), Some(reply)) = (delivery.item_id, attempt.reply.as_deref()) {
        match purchase_message(
            &mut finish,
            item,
            delivery.seller_id,
            &format!("hook:{}", delivery.id),
            &delivery.reply_lang,
            reply,
        )
        .await
        {
            Ok(_) => {}
            Err(AppError::NotFound) => result = "delivered_purchase_closed",
            Err(error) => return Err(error),
        }
    }
    let retry = attempt
        .retry
        .then(|| {
            RETRIES
                .get((delivery.attempts_since_retry - 1).max(0) as usize)
                .copied()
        })
        .flatten();
    let status = if retry.is_some() {
        "queued"
    } else if result.starts_with("delivered") {
        "delivered"
    } else if result == "cancelled" {
        "cancelled"
    } else {
        "failed"
    };
    sqlx::query("UPDATE seller_webhook_attempts SET http_status=$3,result=$4 WHERE delivery_id=$1 AND attempt=$2")
        .bind(delivery.id).bind(delivery.attempts).bind(attempt.code.map(i32::from)).bind(result)
        .execute(&mut *finish).await?;
    sqlx::query(
        "UPDATE seller_webhook_deliveries SET status=$2,lease_until=NULL,
            next_attempt=now()+make_interval(secs=>coalesce($3::bigint,0)::double precision),
            finished_at=CASE WHEN $2='queued' THEN NULL ELSE now() END WHERE id=$1",
    )
    .bind(delivery.id)
    .bind(status)
    .bind(retry)
    .execute(&mut *finish)
    .await?;
    finish.commit().await?;
    Ok(true)
}

pub async fn run(state: AppState) {
    loop {
        match step(&state).await {
            Ok(true) => continue,
            Ok(false) => {}
            Err(error) => tracing::warn!(%error,"seller webhook worker"),
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restricts_destinations_and_formats_test_events() {
        assert!(endpoint("https://author.example/webhook").is_ok());
        assert!(endpoint("https://user:pass@author.example/webhook").is_err());
        assert!(endpoint("https://127.0.0.1").is_err());
        assert!(!public_ip("169.254.169.254".parse().unwrap()));
        assert!(!public_ip("::ffff:127.0.0.1".parse().unwrap()));
        assert!(public_ip("8.8.8.8".parse().unwrap()));
        assert!(sample(Uuid::nil(), false, false).get("domains").is_none());
    }
}
