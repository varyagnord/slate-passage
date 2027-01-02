//! Built-in Licensing & Updates Hub ("Мир OpenCart Licensing")
//!
//! Security architecture against universal nulled patchers:
//! - Unique per-module Ed25519 keypair + unique `module_salt` (prevents cross-module key reuse
//!   and `/etc/hosts` response spoofing).
//! - Generates an inline PHP snippet intended to be embedded directly inside the author's
//!   ionCube/SourceGuardian-encoded controller (NEVER a standalone shared library file).
//! - Issues signed offline Ed25519 leases (default 14 days) so stores keep working seamlessly
//!   even if the marketplace API is unreachable, while verifying locally via `sodium_crypto_verify_detached`.
//! - Moka L1 cache (5 min TTL) + 45s negative caching + instant invalidation via PG 19 `LISTEN license_invalidations`.

use aes_gcm::{
    Aes256Gcm, KeyInit, Nonce,
    aead::{Aead, Payload},
};
use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use bytes::Bytes;
use ring::{
    rand::SystemRandom,
    signature::{Ed25519KeyPair, KeyPair},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::postgres::PgListener;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

use crate::state::AppState;

const SEAL_AAD: &[u8] = b"miropencart/licensing-ed25519/v1";

fn seal_cipher() -> anyhow::Result<Aes256Gcm> {
    let key = super::service_key("LICENSING_MASTER_KEY")?;
    Aes256Gcm::new_from_slice(&key).map_err(|_| anyhow::anyhow!("Invalid licensing cipher key"))
}

fn seal_bytes(plain: &[u8]) -> anyhow::Result<Vec<u8>> {
    let mut nonce = [0u8; 12];
    getrandom::fill(&mut nonce).map_err(|_| anyhow::anyhow!("entropy failed"))?;
    let ct = seal_cipher()?
        .encrypt(
            Nonce::from(nonce).as_ref(),
            Payload {
                msg: plain,
                aad: SEAL_AAD,
            },
        )
        .map_err(|_| anyhow::anyhow!("seal failed"))?;
    Ok([nonce.as_slice(), &ct].concat())
}

fn open_bytes(sealed: &[u8]) -> anyhow::Result<Vec<u8>> {
    let (nonce, ct) = sealed
        .split_at_checked(12)
        .ok_or_else(|| anyhow::anyhow!("corrupted ciphertext"))?;
    let nonce: [u8; 12] = nonce.try_into()?;
    seal_cipher()?
        .decrypt(
            Nonce::from(nonce).as_ref(),
            Payload {
                msg: ct,
                aad: SEAL_AAD,
            },
        )
        .map_err(|_| anyhow::anyhow!("decrypt failed"))
}

pub fn sha256_hex(input: &str) -> String {
    Sha256::digest(input.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Generates a human-friendly license key (`MOC-XXXX-XXXX-XXXX-XXXX`) and returns `(plaintext, hash, masked)`.
pub fn generate_license_key() -> anyhow::Result<(String, String, String)> {
    const ALPHABET: &[u8] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";
    let mut rnd = [0u8; 16];
    getrandom::fill(&mut rnd).map_err(|_| anyhow::anyhow!("entropy failed"))?;
    let mut groups = Vec::with_capacity(4);
    for chunk in rnd.chunks(4) {
        let s: String = chunk
            .iter()
            .map(|b| ALPHABET[(*b as usize) % ALPHABET.len()] as char)
            .collect();
        groups.push(s);
    }
    let key = format!("MOC-{}", groups.join("-"));
    let hash = sha256_hex(&key);
    let masked = format!("MOC-{}-****-****-{}", groups[0], groups[3]);
    Ok((key, hash, masked))
}

/// Ensures a module has its own dedicated Ed25519 keypair + unique `module_salt`.
pub async fn ensure_module_signing_key(
    state: &AppState,
    module_id: Uuid,
) -> anyhow::Result<(String, String, String, i16)> {
    if let Some(existing) = sqlx::query_as::<_, (String, String, String, i16)>(
        "SELECT key_id, ed25519_public_b64, module_salt, lease_ttl_days
         FROM module_signing_keys WHERE module_id = $1",
    )
    .bind(module_id)
    .fetch_optional(&state.db)
    .await?
    {
        return Ok(existing);
    }

    let rng = SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng)
        .map_err(|_| anyhow::anyhow!("Ed25519 keygen failed"))?;
    let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref())
        .map_err(|_| anyhow::anyhow!("Ed25519 parse failed"))?;
    let pub_b64 = STANDARD.encode(pair.public_key().as_ref());
    let sealed_pkcs8 = seal_bytes(pkcs8.as_ref())?;

    let mut salt_bytes = [0u8; 12];
    getrandom::fill(&mut salt_bytes).map_err(|_| anyhow::anyhow!("salt entropy failed"))?;
    let module_salt = URL_SAFE_NO_PAD.encode(salt_bytes);
    let key_id = format!("ed25519_{}", &sha256_hex(&pub_b64)[..10]);

    Ok(sqlx::query_as(
        "INSERT INTO module_signing_keys
            (module_id, key_id, ed25519_public_b64, ed25519_pkcs8_cipher, module_salt, lease_ttl_days)
         VALUES ($1, $2, $3, $4, $5, 14)
         ON CONFLICT (module_id) DO SELECT RETURNING key_id,ed25519_public_b64,module_salt,lease_ttl_days",
    )
    .bind(module_id)
    .bind(&key_id)
    .bind(&pub_b64)
    .bind(&sealed_pkcs8)
    .bind(&module_salt)
    .fetch_one(&state.db)
    .await?)
}

/// Canonicalizes a host string (strips scheme, `www.`, trailing slash, port, lowercases).
pub fn canonical_host(raw: &str) -> String {
    let trimmed = raw
        .trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://");
    let host_part = trimmed.split('/').next().unwrap_or("");
    let host_no_port = host_part.split(':').next().unwrap_or("");
    host_no_port
        .trim()
        .trim_end_matches('.')
        .trim_start_matches("www.")
        .to_ascii_lowercase()
}

/// Checks whether `requested_domain` is permitted by `main_domain` / `test_domain` and `allow_subdomains`.
pub fn domain_matches(
    requested: &str,
    main_domain: Option<&str>,
    test_domain: Option<&str>,
    allow_subdomains: bool,
) -> bool {
    let req = canonical_host(requested);
    if req.is_empty() {
        return false;
    }
    let check_one = |allowed: &str| -> bool {
        let base = canonical_host(allowed);
        if base.is_empty() {
            return false;
        }
        if req == base {
            return true;
        }
        allow_subdomains && req.ends_with(&format!(".{base}"))
    };
    main_domain.is_some_and(check_one) || test_domain.is_some_and(check_one)
}

#[derive(Deserialize)]
pub struct VerifyRequest {
    pub license_key: String,
    pub module_slug: String,
    pub domain: String,
    #[serde(default)]
    pub oc_version: String,
    #[serde(default)]
    pub php_version: String,
}

#[derive(Serialize)]
pub struct LeasePayload {
    pub lic: String,
    pub mod_slug: String,
    pub salt: String,
    pub dom: String,
    pub test_dom: Option<String>,
    pub allow_subdomains: bool,
    pub plan: String,
    pub status: String,
    pub exp: Option<i64>,
    pub lease_until: i64,
    pub rev: i32,
    pub latest_version: String,
}

#[derive(Serialize)]
pub struct VerifyResponse {
    pub ok: bool,
    pub status: String,
    pub key_id: String,
    pub lease_payload_b64: String,
    pub signature_b64: String,
    pub latest_version: String,
    pub update_available: bool,
    pub cache_hit: bool,
}

/// High-throughput Ed25519 license verification with Moka L1 cache, negative caching,
/// and PG 19 Index-Only Scan (`idx_license_lookup_active`).
pub async fn verify_and_issue_lease(
    state: &AppState,
    req: &VerifyRequest,
    client_ip_hash: &str,
) -> anyhow::Result<VerifyResponse> {
    let clean_key = req.license_key.trim().to_ascii_uppercase();
    let clean_dom = canonical_host(&req.domain);
    let key_hash = sha256_hex(&clean_key);
    let cache_key = format!("{}:{}:{}", key_hash, req.module_slug.trim(), clean_dom);

    // 1. Moka L1 negative cache short-circuit (blocks brute-force before touching PG)
    if state.cache.is_license_negatively_cached(&cache_key).await {
        return Ok(VerifyResponse {
            ok: false,
            status: "invalid".into(),
            key_id: String::new(),
            lease_payload_b64: String::new(),
            signature_b64: String::new(),
            latest_version: String::new(),
            update_available: false,
            cache_hit: true,
        });
    }

    // 2. Moka L1 positive cache short-circuit (returns pre-signed Ed25519 lease in microseconds)
    if let Some(cached_bytes) = state.cache.get_license_verify(&cache_key).await
        && let Ok(mut parsed) = serde_json::from_slice::<Value>(&cached_bytes)
    {
        parsed["cache_hit"] = json!(true);
        return Ok(VerifyResponse {
            ok: parsed["ok"].as_bool().unwrap_or(false),
            status: parsed["status"].as_str().unwrap_or("invalid").to_owned(),
            key_id: parsed["key_id"].as_str().unwrap_or("").to_owned(),
            lease_payload_b64: parsed["lease_payload_b64"].as_str().unwrap_or("").to_owned(),
            signature_b64: parsed["signature_b64"].as_str().unwrap_or("").to_owned(),
            latest_version: parsed["latest_version"].as_str().unwrap_or("").to_owned(),
            update_available: parsed["update_available"].as_bool().unwrap_or(false),
            cache_hit: true,
        });
    }

    // 3. PG 19 Index-Only Scan via idx_license_lookup_active
    #[derive(sqlx::FromRow)]
    struct GrantRow {
        id: Uuid,
        module_id: Uuid,
        status: String,
        plan_kind: String,
        main_domain: Option<String>,
        test_domain: Option<String>,
        allow_subdomains: bool,
        rev_epoch: i32,
        expires_epoch: Option<i64>,
        grace_epoch: Option<i64>,
        current_version: String,
    }

    let grant: Option<GrantRow> = sqlx::query_as(
        "SELECT g.id, g.module_id, g.status, g.plan_kind, g.main_domain, g.test_domain,
                g.allow_subdomains, g.rev_epoch,
                EXTRACT(EPOCH FROM g.expires_at)::BIGINT AS expires_epoch,
                EXTRACT(EPOCH FROM g.grace_until)::BIGINT AS grace_epoch,
                m.current_version
         FROM license_grants g
         JOIN modules m ON m.id = g.module_id
         WHERE g.license_key_hash = $1 AND m.slug = $2",
    )
    .bind(&key_hash)
    .bind(req.module_slug.trim())
    .fetch_optional(&state.db)
    .await?;

    let Some(g) = grant else {
        state.cache.mark_license_negative(cache_key).await;
        return Ok(VerifyResponse {
            ok: false,
            status: "not_found".into(),
            key_id: String::new(),
            lease_payload_b64: String::new(),
            signature_b64: String::new(),
            latest_version: String::new(),
            update_available: false,
            cache_hit: false,
        });
    };

    let now_ts = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64;
    let active_status = match g.status.as_str() {
        "active" => g.expires_epoch.is_none_or(|ts|ts>now_ts),
        "grace" => g.grace_epoch.is_some_and(|gt| gt > now_ts),
        _ => false,
    };
    let domain_ok = domain_matches(
        &clean_dom,
        g.main_domain.as_deref(),
        g.test_domain.as_deref(),
        g.allow_subdomains,
    );

    if !active_status || !domain_ok {
        let verdict = if !active_status {
            g.status.clone()
        } else {
            "domain_mismatch".to_owned()
        };
        let _ = sqlx::query(
            "INSERT INTO license_check_logs (license_id, module_id, requested_domain, oc_version, php_version, verdict, cache_hit, client_ip_hash)
             VALUES ($1, $2, $3, $4, $5, $6, FALSE, $7)",
        )
        .bind(g.id)
        .bind(g.module_id)
        .bind(&clean_dom)
        .bind(&req.oc_version)
        .bind(&req.php_version)
        .bind(&verdict)
        .bind(client_ip_hash)
        .execute(&state.db)
        .await;
        state.cache.mark_license_negative(cache_key).await;
        return Ok(VerifyResponse {
            ok: false,
            status: verdict,
            key_id: String::new(),
            lease_payload_b64: String::new(),
            signature_b64: String::new(),
            latest_version: g.current_version,
            update_available: false,
            cache_hit: false,
        });
    }

    // 4. Sign offline Ed25519 lease using module's private key
    let _ = ensure_module_signing_key(state, g.module_id).await?;
    let (key_id, sealed_pkcs8, module_salt, lease_days): (String, Vec<u8>, String, i16) =
        sqlx::query_as(
            "SELECT key_id, ed25519_pkcs8_cipher, module_salt, lease_ttl_days
             FROM module_signing_keys WHERE module_id = $1",
        )
        .bind(g.module_id)
        .fetch_one(&state.db)
        .await?;

    let pkcs8 = open_bytes(&sealed_pkcs8)?;
    let kp = Ed25519KeyPair::from_pkcs8(&pkcs8)
        .map_err(|_| anyhow::anyhow!("Invalid Ed25519 PKCS#8 key"))?;

    let default_lease = now_ts + i64::from(lease_days) * 86_400;
    let default_lease = if g.status=="grace" {default_lease.min(g.grace_epoch.unwrap_or(now_ts))} else {default_lease};
    let lease_until = g.expires_epoch.map_or(default_lease, |exp| exp.min(default_lease));
    let payload = LeasePayload {
        lic: clean_key,
        mod_slug: req.module_slug.trim().to_owned(),
        salt: module_salt,
        dom: g.main_domain.clone().unwrap_or_default(),
        test_dom: g.test_domain.clone(),
        allow_subdomains: g.allow_subdomains,
        plan: g.plan_kind,
        status: g.status.clone(),
        exp: g.expires_epoch,
        lease_until,
        rev: g.rev_epoch,
        latest_version: g.current_version.clone(),
    };
    let payload_bytes = serde_json::to_vec(&payload)?;
    let sig = kp.sign(&payload_bytes);
    let payload_b64 = STANDARD.encode(&payload_bytes);
    let sig_b64 = STANDARD.encode(sig.as_ref());

    let resp = VerifyResponse {
        ok: true,
        status: g.status,
        key_id,
        lease_payload_b64: payload_b64,
        signature_b64: sig_b64,
        latest_version: g.current_version,
        update_available: false,
        cache_hit: false,
    };

    if lease_until > now_ts + 300 && let Ok(serialized) = serde_json::to_vec(&resp) {
        state
            .cache
            .store_license_verify(cache_key, Bytes::from(serialized))
            .await;
    }

    let _ = sqlx::query(
        "UPDATE license_grants SET last_verified_at = now(), last_verified_domain = $2, last_oc_version = $3 WHERE id = $1",
    )
    .bind(g.id)
    .bind(&clean_dom)
    .bind(&req.oc_version)
    .execute(&state.db)
    .await;

    Ok(resp)
}

/// Assigns main/test domains to a deferred-activation license slot after purchase
/// and enqueues `license.domains_assigned` webhook to the seller.
pub async fn assign_deferred_domain(
    state: &AppState,
    buyer_id: Uuid,
    license_id: Uuid,
    main_domain: &str,
    test_domain: Option<&str>,
) -> anyhow::Result<String> {
    let clean_main = canonical_host(main_domain);
    if clean_main.is_empty() || !clean_main.contains('.') {
        anyhow::bail!("Укажите корректный основной домен магазина");
    }
    let clean_test = test_domain
        .map(canonical_host)
        .filter(|s| !s.is_empty() && s != &clean_main);

    let mut tx = state.db.begin().await?;
    let row: Option<(Uuid, Uuid, Uuid, Uuid, i16, String, i32)> = sqlx::query_as(
        "SELECT order_item_id, order_id, module_id, seller_id, slot_index, license_key_hash, rev_epoch
         FROM license_grants
         WHERE id = $1 AND buyer_id = $2 AND status = 'pending_domain' AND (NOT $3 OR EXISTS(SELECT FROM order_items i WHERE i.id=license_grants.order_item_id AND i.test_copy))
         FOR UPDATE",
    )
    .bind(license_id)
    .bind(buyer_id).bind(clean_test.is_some())
    .fetch_optional(&mut *tx)
    .await?;

    let Some((item_id, order_id, module_id, seller_id, slot, key_hash, rev)) = row else {
        anyhow::bail!("Лицензия не найдена или домен уже привязан");
    };

    sqlx::query(
        "UPDATE license_grants
         SET main_domain = $2, test_domain = $3, status = 'active', rev_epoch = rev_epoch + 1, updated_at = now()
         WHERE id = $1",
    )
    .bind(license_id)
    .bind(&clean_main)
    .bind(clean_test.as_deref())
    .execute(&mut *tx)
    .await?;

    let assigned = sqlx::query(
        "UPDATE order_items
         SET bound_domains = array_append(bound_domains, $2),
             license_domains = license_domains || jsonb_build_array(jsonb_build_object('main',$2::text,'test',$3::text)),
             assigned_slots = assigned_slots + 1,
             pending_slots = GREATEST(0, pending_slots - 1)
         WHERE id = $1 AND pending_slots > 0 AND NOT ($2 = ANY(bound_domains))",
    )
    .bind(item_id)
    .bind(&clean_main)
    .bind(clean_test.as_deref())
    .execute(&mut *tx)
    .await?;
    anyhow::ensure!(assigned.rows_affected()==1,"Домен уже назначен или свободных мест нет");

    // Dispatch `license.domains_assigned` to seller webhook if enabled
    let integration: Option<(Uuid, bool)> = sqlx::query_as(
        "SELECT endpoint_generation, enabled FROM seller_module_integrations WHERE module_id = $1",
    )
    .bind(module_id)
    .fetch_optional(&mut *tx)
    .await?;

    if let Some((gen_id, true)) = integration {
        let payload = json!({
            "order_id": order_id,
            "item_id": item_id,
            "license_id": license_id,
            "slot": slot,
            "status": "assigned",
            "main": clean_main,
            "test": clean_test,
        });
        let event_key = format!("domains_assigned:{item_id}:{slot}:{}", rev + 1);
        let _ = sqlx::query(
            "INSERT INTO seller_webhook_deliveries
                (module_id, seller_id, item_id, event_type, event_key, endpoint_generation, payload)
             VALUES ($1, $2, $3, 'license.domains_assigned', $4, $5, $6)
             ON CONFLICT (module_id, event_key) DO NOTHING",
        )
        .bind(module_id)
        .bind(seller_id)
        .bind(item_id)
        .bind(event_key)
        .bind(gen_id)
        .bind(payload)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    state.cache.invalidate_license_prefix(&key_hash).await;
    Ok(clean_main)
}

/// Approves or rejects a buyer domain transfer request (callable from Admin/Seller web OR MAX/TG inline button).
pub async fn decide_domain_transfer(
    state: &AppState,
    request_id: Uuid,
    seller_id: Option<Uuid>,
    approve: bool,
    via: &str,
) -> anyhow::Result<String> {
    let mut tx = state.db.begin().await?;
    let row: Option<(Uuid, String, String, Option<String>)> = sqlx::query_as(
        "SELECT r.license_id, g.license_key_hash, r.new_main_domain, r.new_test_domain
         FROM license_domain_change_requests r
         JOIN license_grants g ON g.id = r.license_id
         WHERE r.id = $1 AND r.status = 'pending' AND ($2::uuid IS NULL OR r.seller_id = $2)
         FOR UPDATE OF r, g",
    )
    .bind(request_id)
    .bind(seller_id)
    .fetch_optional(&mut *tx)
    .await?;

    let Some((license_id, key_hash, new_main, new_test)) = row else {
        anyhow::bail!("Заявка уже обработана или не найдена");
    };

    if approve {
        sqlx::query(
            "UPDATE license_grants
             SET main_domain = $2,
                 test_domain = COALESCE($3, test_domain),
                 domain_changes_used = domain_changes_used + 1,
                 rev_epoch = rev_epoch + 1,
                 updated_at = now()
             WHERE id = $1",
        )
        .bind(license_id)
        .bind(&new_main)
        .bind(new_test.as_deref())
        .execute(&mut *tx)
        .await?;
    }

    sqlx::query(
        "UPDATE license_domain_change_requests
         SET status = $2, decided_via = $3, decided_at = now()
         WHERE id = $1",
    )
    .bind(request_id)
    .bind(if approve { "approved" } else { "rejected" })
    .bind(via)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    state.cache.invalidate_license_prefix(&key_hash).await;

    Ok(if approve {
        format!("✅ Перенос домена на {new_main} одобрен, старый Ed25519 lease отозван.")
    } else {
        "❌ Запрос на перенос домена отклонён.".to_owned()
    })
}

/// Generates an inline PHP 7.4+/8.x verification snippet meant to be embedded DIRECTLY inside
/// the author's ionCube/SourceGuardian-encoded business controller (NEVER a standalone shared helper file).
pub fn build_inline_php_snippet(
    api_origin: &str,
    module_slug: &str,
    pub_b64: &str,
    module_salt: &str,
) -> String {
    format!(
        r#"// ВСТАВЬТЕ ЭТОТ БЛОК ВНУТРЬ ОСНОВНОГО КОДИРУЕМОГО (ionCube / SourceGuardian) КОНТРОЛЛЕРА.
// НЕ выносите в отдельный незашифрованный файл, чтобы исключить подмену универсальным патчером.
$__moc_pub  = base64_decode('{pub_b64}', true);
$__moc_salt = '{module_salt}';
$__moc_slug = '{module_slug}';
$__moc_host = strtolower(preg_replace('/^www\./', '', (string)($_SERVER['HTTP_HOST'] ?? '')));
$__moc_lease = json_decode((string)$this->config->get('module_' . $__moc_slug . '_lease'), true);

$__moc_ok = false;
if (is_array($__moc_lease) && !empty($__moc_lease['p']) && !empty($__moc_lease['s'])) {{
    $__raw = base64_decode($__moc_lease['p'], true);
    $__sig = base64_decode($__moc_lease['s'], true);
    if ($__raw !== false && $__sig !== false && sodium_crypto_sign_verify_detached($__sig, $__raw, $__moc_pub)) {{
        $__data = json_decode($__raw, true);
        if (is_array($__data)
            && ($__data['mod_slug'] ?? '') === $__moc_slug
            && ($__data['salt'] ?? '') === $__moc_salt
            && (int)($__data['lease_until'] ?? 0) >= time()
            && ($__data['dom'] === $__moc_host || ($__data['test_dom'] ?? '') === $__moc_host)) {{
            $__moc_ok = true;
        }}
    }}
}}
// Soft-refresh lease раз в сутки из админки: POST {api_origin}/api/v1/license/verify"#
    )
}

#[derive(Deserialize)]
pub struct CheckUpdateRequest {
    pub module_slug: String,
    pub current_version: String,
    #[serde(default)]
    pub license_key: String,
}

#[derive(Serialize)]
pub struct CheckUpdateResponse {
    pub ok: bool,
    pub module_slug: String,
    pub latest_version: String,
    pub update_available: bool,
    pub updates_entitled: bool,
    pub changelog_summary: String,
    pub download_page_url: String,
    pub cache_hit: bool,
}

/// Check the specific approved version against the live grant and the same purchase
/// ledger used by downloads. Never cache a per-license authorization decision.
pub async fn check_module_update(
    state: &AppState,
    req: &CheckUpdateRequest,
) -> anyhow::Result<CheckUpdateResponse> {
    let slug = req.module_slug.trim();
    let cur_ver = req.current_version.trim();
    let key_clean = req.license_key.trim().to_ascii_uppercase();
    let key_hash = if key_clean.is_empty() {
        "anon".to_owned()
    } else {
        sha256_hex(&key_clean)
    };
    // Entitlement is specific to the grant and can change on cancellation or refund.
    let mod_row: Option<(Uuid, String, Option<String>)> = sqlx::query_as(
        "SELECT m.id, m.current_version,
                (SELECT r.changelog_md FROM module_releases r
                 WHERE r.module_id = m.id AND r.release_status = 'approved' AND r.security_scan_status<>'blocked' AND r.version=m.current_version
                 ORDER BY r.available_since DESC LIMIT 1)
         FROM modules m
         WHERE m.slug = $1 AND m.status = 'published'",
    )
    .bind(slug)
    .fetch_optional(&state.db)
    .await?;

    let Some((module_id, latest_version, changelog)) = mod_row else {
        return Ok(CheckUpdateResponse {
            ok: false,
            module_slug: slug.to_owned(),
            latest_version: String::new(),
            update_available: false,
            updates_entitled: false,
            changelog_summary: String::new(),
            download_page_url: String::new(),
            cache_hit: false,
        });
    };

    let updates_entitled: bool = !key_clean.is_empty() && sqlx::query_scalar::<_,bool>(
        "SELECT EXISTS(SELECT 1 FROM license_grants g
         WHERE g.license_key_hash=$1 AND g.module_id=$2
         AND (g.status='active' OR (g.status='grace' AND g.grace_until>now()))
         AND (g.expires_at IS NULL OR g.expires_at>now())
         AND EXISTS (SELECT FROM order_items i JOIN orders o ON o.id=i.order_id
              WHERE i.id=g.order_item_id AND i.module_id=g.module_id AND o.buyer_id=g.buyer_id
              AND o.status='paid' AND i.refunded_by IS NULL)
         AND EXISTS (SELECT FROM purchase_access(g.module_id,g.buyer_id) a
              JOIN module_releases r ON r.module_id=g.module_id AND r.version=$3
              WHERE r.release_status='approved' AND r.security_scan_status<>'blocked' AND r.available_since<a.updates_until))")
        .bind(&key_hash).bind(module_id).bind(&latest_version).fetch_one(&state.db).await?;

    let origin = state.config.primary_origin.as_str().trim_end_matches('/');
    let resp = CheckUpdateResponse {
        ok: true,
        module_slug: slug.to_owned(),
        update_available: !cur_ver.is_empty() && cur_ver != latest_version,
        latest_version,
        updates_entitled,
        changelog_summary: changelog
            .unwrap_or_default()
            .chars()
            .take(500)
            .collect(),
        download_page_url: format!("{origin}/module/{slug}#changelog"),
        cache_hit: false,
    };

    Ok(resp)
}

/// Generates a complete, drop-in `MiroLicenseGuard.php` SDK for OpenCart 2.3 / 3.x / 4.x
/// with clear anti-universal-patcher guidance for ionCube / SourceGuardian embedding.
pub fn build_miro_license_guard_php(
    api_origin: &str,
    module_slug: &str,
    pub_b64: &str,
    module_salt: &str,
    lease_days: i16,
) -> String {
    let class_suffix: String = module_slug
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(18)
        .collect();
    format!(
        r#"<?php
/**
 * MiroLicenseGuard_{class_suffix} — встроенный клиент лицензирования «Мир OpenCart Licensing»
 * Совместим с OpenCart 2.3, 3.x и 4.x (PHP 7.4+ / 8.x с расширением sodium).
 *
 * ВАЖНО ПО БЕЗОПАСНОСТИ (защита от универсального патчера):
 * Для максимальной стойкости РЕКОМЕНДУЕТСЯ встроить метод verifyOfflineLease()
 * напрямую внутрь основного бизнес-контроллера ДО кодирования в ionCube / SourceGuardian,
 * чтобы в архиве не было отдельного незашифрованного файла-помощника.
 */
final class MiroLicenseGuard_{class_suffix} {{
    private const API_ORIGIN = '{api_origin}';
    private const MODULE_SLUG = '{module_slug}';
    private const PUBKEY_B64 = '{pub_b64}';
    private const MODULE_SALT = '{module_salt}';
    private const LEASE_TTL_DAYS = {lease_days};

    public static function canonicalHost(?string $raw = null): string {{
        $host = strtolower(trim((string)($raw ?? ($_SERVER['HTTP_HOST'] ?? ''))));
        $host = preg_replace('/^https?:\/\//', '', $host);
        $host = explode('/', $host)[0];
        $host = explode(':', $host)[0];
        return preg_replace('/^www\./', '', rtrim($host, '.'));
    }}

    /**
     * 1. Быстрая оффлайн-проверка Ed25519 lease (0 мс сети, работает до {lease_days} дн. без доступа к API).
     */
    public static function verifyOfflineLease(?array $lease, ?string $host = null): bool {{
        if (!is_array($lease) || empty($lease['p']) || empty($lease['s'])) {{
            return false;
        }}
        $raw = base64_decode((string)$lease['p'], true);
        $sig = base64_decode((string)$lease['s'], true);
        $pub = base64_decode(self::PUBKEY_B64, true);
        if ($raw === false || $sig === false || $pub === false) {{
            return false;
        }}
        if (!function_exists('sodium_crypto_sign_verify_detached')
            || !sodium_crypto_sign_verify_detached($sig, $raw, $pub)) {{
            return false;
        }}
        $data = json_decode($raw, true);
        if (!is_array($data)) {{
            return false;
        }}
        if (($data['mod_slug'] ?? '') !== self::MODULE_SLUG
            || ($data['salt'] ?? '') !== self::MODULE_SALT
            || (int)($data['lease_until'] ?? 0) < time()) {{
            return false;
        }}
        $current = self::canonicalHost($host);
        $allowSub = !empty($data['allow_subdomains']);
        foreach ([$data['dom'] ?? '', $data['test_dom'] ?? ''] as $allowed) {{
            $allowed = self::canonicalHost((string)$allowed);
            if ($allowed === '') continue;
            if ($current === $allowed) return true;
            if ($allowSub && substr($current, -strlen('.' . $allowed)) === '.' . $allowed) return true;
        }}
        return false;
    }}

    /**
     * 2. Онлайн-активация / продление Ed25519 lease (вызывать при сохранении ключа и раз в 24 часа из админки).
     */
    public static function activateOrRefresh(string $licenseKey, string $ocVersion = '', ?string $host = null): array {{
        $resp = self::postJson('/api/v1/license/activate', [
            'license_key' => trim($licenseKey),
            'module_slug' => self::MODULE_SLUG,
            'domain'      => self::canonicalHost($host),
            'oc_version'  => $ocVersion,
            'php_version' => PHP_VERSION,
        ]);
        if (!empty($resp['ok']) && !empty($resp['lease_payload_b64']) && !empty($resp['signature_b64'])) {{
            return [
                'ok' => true,
                'lease' => [
                    'p' => $resp['lease_payload_b64'],
                    's' => $resp['signature_b64'],
                    'refreshed_at' => time(),
                ],
                'latest_version' => (string)($resp['latest_version'] ?? ''),
                'update_available' => !empty($resp['update_available']),
            ];
        }}
        return ['ok' => false, 'status' => (string)($resp['status'] ?? 'network_error')];
    }}

    /**
     * 3. Проверка обновлений модуля и статуса подписки на обновления.
     */
    public static function checkUpdate(string $currentVersion, string $licenseKey = ''): array {{
        return self::postJson('/api/v1/license/check-update', [
            'module_slug'     => self::MODULE_SLUG,
            'current_version' => $currentVersion,
            'license_key'     => trim($licenseKey),
        ]);
    }}

    private static function postJson(string $path, array $payload): array {{
        $ch = curl_init(self::API_ORIGIN . $path);
        curl_setopt_array($ch, [
            CURLOPT_POST           => true,
            CURLOPT_RETURNTRANSFER => true,
            CURLOPT_CONNECTTIMEOUT => 3,
            CURLOPT_TIMEOUT        => 5,
            CURLOPT_HTTPHEADER     => ['Content-Type: application/json', 'Accept: application/json'],
            CURLOPT_POSTFIELDS     => json_encode($payload, JSON_UNESCAPED_UNICODE),
        ]);
        $raw = curl_exec($ch);
        curl_close($ch);
        $decoded = is_string($raw) ? json_decode($raw, true) : null;
        return is_array($decoded) ? $decoded : ['ok' => false, 'status' => 'network_error'];
    }}
}}
"#
    )
}

/// Listens on PG 19 `license_invalidations` channel to evict Moka L1 license entries across nodes in real time.
pub async fn invalidation_listener(state: AppState) {
    loop {
        if let Ok(mut listener) = PgListener::connect(&state.config.database_url).await
            && listener.listen("license_invalidations").await.is_ok()
        {
            while let Ok(notif) = listener.recv().await {
                if let Ok(license_id) = Uuid::parse_str(notif.payload())
                    && let Ok(Some(hash)) = sqlx::query_scalar::<_, String>(
                        "SELECT license_key_hash FROM license_grants WHERE id = $1",
                    )
                    .bind(license_id)
                    .fetch_optional(&state.db)
                    .await
                {
                    state.cache.invalidate_license_prefix(&hash).await;
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_host_and_subdomain_matching() {
        assert_eq!(canonical_host("https://www.Shop.RU:443/admin"), "shop.ru");
        assert!(domain_matches("www.shop.ru", Some("shop.ru"), None, false));
        assert!(domain_matches("stage.shop.ru", Some("shop.ru"), Some("stage.shop.ru"), false));
        assert!(!domain_matches("spb.shop.ru", Some("shop.ru"), None, false));
        assert!(domain_matches("spb.shop.ru", Some("shop.ru"), None, true));
        assert!(!domain_matches("evilshop.ru", Some("shop.ru"), None, true));
    }

    #[test]
    fn ed25519_lease_roundtrip_verifies_via_ring() {
        let rng = SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let kp = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
        let msg = b"{\"mod_slug\":\"turbo-cache\",\"dom\":\"shop.ru\"}";
        let sig = kp.sign(msg);
        let pub_key = ring::signature::UnparsedPublicKey::new(
            &ring::signature::ED25519,
            kp.public_key().as_ref(),
        );
        assert!(pub_key.verify(msg, sig.as_ref()).is_ok());
    }
}

/// Invoked in the same transaction as the first pending -> paid transition.
/// Expanding slots in SQL avoids one database round trip per purchased copy.
pub async fn issue_paid_grants(tx: &mut sqlx::Transaction<'_, sqlx::Postgres>, order: Uuid) -> anyhow::Result<()> {
    let count: i64 = sqlx::query_scalar(
        "SELECT coalesce(sum(qty),0)::bigint FROM order_items WHERE order_id=$1 AND builtin_license")
        .bind(order).fetch_one(&mut **tx).await?;
    if count == 0 {return Ok(())}
    anyhow::ensure!((1..=32767).contains(&count),"invalid license count");
    let mut keys=Vec::with_capacity(count as usize);
    let mut hashes=Vec::with_capacity(count as usize);
    let mut masked=Vec::with_capacity(count as usize);
    for _ in 0..count {
        let (key,hash,mask)=generate_license_key()?;
        keys.push(seal_bytes(key.as_bytes())?);
        hashes.push(hash);
        masked.push(mask);
    }
    sqlx::query(
        "WITH slots AS (
          SELECT i.id,i.module_id,i.seller_id,o.buyer_id,slot,i.license_subdomains,
                 i.license_domains->(slot-1) AS domains,row_number() OVER (ORDER BY i.id,slot) AS idx
          FROM order_items i JOIN orders o ON o.id=i.order_id
          CROSS JOIN LATERAL generate_series(1,i.qty) slot
          WHERE i.order_id=$1 AND o.status='paid' AND i.builtin_license
        )
        INSERT INTO license_grants(order_id,order_item_id,module_id,seller_id,buyer_id,slot_index,
          license_key_hash,license_key_cipher,license_key_masked,status,main_domain,test_domain,allow_subdomains)
        SELECT $1,id,module_id,seller_id,buyer_id,slot::smallint,
               ($2::text[])[idx],($3::bytea[])[idx],($4::text[])[idx],
               CASE WHEN domains->>'main' IS NULL THEN 'pending_domain' ELSE 'active' END,
               domains->>'main',domains->>'test',license_subdomains FROM slots
        ON CONFLICT (order_item_id,slot_index) DO NOTHING")
        .bind(order).bind(hashes).bind(keys).bind(masked).execute(&mut **tx).await?;
    Ok(())
}

pub fn buyer_key(ciphertext: &[u8]) -> anyhow::Result<String> {
    Ok(String::from_utf8(open_bytes(ciphertext)?)?)
}
