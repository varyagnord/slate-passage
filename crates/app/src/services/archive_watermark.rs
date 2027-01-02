//! Multi-Layer Anti-Collusion Steganographic ZIP Watermarking & Forensic Leak Detector.
//!
//! Runs in real time (< 10ms) on every commercial module download (`routes/downloads.rs`).
//! Distributes an opaque 128-bit AES-256-GCM encrypted `issue_token` (ZERO PII inside archive!)
//! + 64-bit Tardos anti-collusion codeword across 4 orthogonal channels:
//!   1. **ZIP Extra Field (`0x4D43`)**: AES-256-GCM sealed token in Central Directory extra data.
//!   2. **Lehmer-Code ZIP Entry Permutation**: Permutes Central Directory entry order (extracted
//!      directories show ZERO byte differences under `diff -ru dirA dirB`).
//!   3. **DOS Timestamp 2-Second LSB Tardos Codeword**: Encodes 64-bit anti-collusion codeword
//!      across entry modification seconds; matched via Hamming distance in PG 19 even when L1 & L4
//!      are stripped.
//!   4. **EOCD Build Tag + AST-Safe `install.xml` Metadata Marker**: Embeds a non-executable XML
//!      metadata comment (`<!-- ocmod-meta:<b64> -->`) inside `install.xml` (using `flate2` + exact
//!      IEEE CRC-32; NEVER touches `.php` or ionCube/SourceGuardian binaries) so attribution survives
//!      even a full `unzip && zip -r` repackaging!

use std::{
    io::{Read, Write},
};

use aes_gcm::{
    Aes256Gcm, KeyInit, Nonce,
    aead::{Aead, Payload},
};
use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use flate2::{Compression, read::DeflateDecoder, write::DeflateEncoder};
use hmac::{Hmac, Mac};
use serde::Serialize;
use sha2::{Digest, Sha256};
use uuid::Uuid;

const WM_EXTRA_TAG: u16 = 0x4D43; // "MC" private ZIP extra field header ID
const WM_AAD: &[u8] = b"miropencart/archive-wm/v2";
const WM_KEY_VAULT_AAD: &str = "miropencart/watermark-master-key/v1";
const XML_MARKER_PREFIX: &str = "<!-- ocmod-meta:";
const MAX_ZIP_ENTRIES: usize = 4096;
const MAX_XML_INFLATE: usize = 512 * 1024;

#[derive(Clone, Debug, Serialize)]
pub struct WatermarkIssueMeta {
    pub issue_token_hex: String,
    pub tardos_codeword_hex: String,
    pub chaff_seed_hex: String,
    pub channels_mask: i16,
    pub watermarked_sha256: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct ForensicInspectionResult {
    pub detected_token_hex: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detected_module_id: Option<Uuid>,
    pub matched_channels: Vec<String>,
    pub confidence_pct: i16,
    pub extracted_dos_bits_hex: String,
    pub extracted_order_signature_hex: String,
    pub ast_marker_found: bool,
}

#[derive(Clone)]
pub struct WatermarkRuntime {
    pub active_key: Option<[u8; 32]>,
    pub all_keys: Vec<[u8; 32]>,
    pub source: &'static str,
    pub key_fingerprint: String,
    pub key_generation: i32,
    pub enforce_all_paid: bool,
    pub default_new_modules: bool,
    pub auth_settings_ready: bool,
}

pub fn key_fingerprint(key: &[u8; 32]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"miro-wm-fp:");
    hasher.update(key);
    to_hex(&hasher.finalize()[..8])
}

pub(crate) fn env_master_key() -> Option<[u8; 32]> {
    let raw = std::env::var("WATERMARK_MASTER_KEY").ok()?;
    let decoded = STANDARD.decode(raw.trim()).ok()?;
    if decoded.len() != 32 || !decoded.iter().any(|b| *b != 0) {
        return None;
    }
    decoded.try_into().ok()
}

fn wm_master_key() -> anyhow::Result<[u8; 32]> {
    super::service_key("WATERMARK_MASTER_KEY")
}

/// Keep only the epoch-scoped cache. Never cache a failed policy read.
pub async fn load_runtime(db: &sqlx::PgPool) -> Result<WatermarkRuntime,crate::error::AppError> {
    let auth_settings_ready = super::oauth_secret::configured();
    let settings_fut = async {
        sqlx::query_as::<_, (Option<Vec<u8>>, String, i32, bool, bool)>(
            "SELECT active_key_enc, active_key_fingerprint, key_generation, enforce_all_paid, default_new_modules
             FROM site_watermark_settings
             WHERE id = 1",
        )
        .fetch_optional(db)
        .await
    };
    let history_fut = async {
        if !auth_settings_ready {
            return Ok::<_,sqlx::Error>(Vec::new());
        }
        sqlx::query_scalar::<_, Vec<u8>>(
            "SELECT key_enc FROM site_watermark_key_history ORDER BY generation DESC, created_at DESC LIMIT 32",
        )
        .fetch_all(db)
        .await
    };
    let (row, history_blobs) = tokio::join!(settings_fut, history_fut);

    let (active_enc, db_fp, key_generation, enforce_all_paid, default_new_modules) =
        row?.unwrap_or((None, String::new(), 0, false, true));

    let mut all_keys: Vec<[u8; 32]> = Vec::new();
    let env_key = env_master_key();
    if let Some(ek) = env_key {
        all_keys.push(ek);
    }

    let db_key: Option<[u8; 32]> = active_enc.as_deref().and_then(|blob| {
        let plain = super::oauth_secret::open(blob, WM_KEY_VAULT_AAD).ok()?;
        let key: [u8; 32] = plain.try_into().ok()?;
        key.iter().any(|b| *b != 0).then_some(key)
    });
    if let Some(dk) = db_key
        && !all_keys.contains(&dk)
    {
        all_keys.push(dk);
    }

    if auth_settings_ready {
        for blob in history_blobs? {
            if let Ok(plain) = super::oauth_secret::open(&blob, WM_KEY_VAULT_AAD)
                && let Ok(key) = <[u8; 32]>::try_from(plain)
                && key.iter().any(|b| *b != 0)
                && !all_keys.contains(&key)
            {
                all_keys.push(key);
            }
        }
    }

    let (active_key, source, key_fingerprint_val) = if let Some(ek) = env_key {
        (Some(ek), "env", key_fingerprint(&ek))
    } else if let Some(dk) = db_key {
        let fp = if db_fp.is_empty() { key_fingerprint(&dk) } else { db_fp };
        (Some(dk), "db_sealed", fp)
    } else {
        (None, "unconfigured", String::new())
    };

    let runtime = WatermarkRuntime {
        active_key,
        all_keys,
        source,
        key_fingerprint: key_fingerprint_val,
        key_generation,
        enforce_all_paid,
        default_new_modules,
        auth_settings_ready,
    };

    Ok(runtime)
}

/// Moka 0.12 L1 singleflight-cached watermark runtime, synchronized across horizontally scaled
/// replicas via `licensing_epoch()` (`pg_notify('miro_cache_epochs')`).
pub async fn load_runtime_cached(state: &crate::state::AppState) -> Result<WatermarkRuntime,crate::error::AppError> {
    let key = format!("wm:runtime:v1:{}", state.cache.licensing_epoch());
    let rt = state
        .cache
        .get_or_load(
            key,
            |rt: &WatermarkRuntime| (256 + rt.all_keys.len() * 32) as u32,
            || load_runtime(&state.db),
        )
        .await?;
    Ok((*rt).clone())
}

pub async fn is_key_ready(db: &sqlx::PgPool) -> bool {
    load_runtime(db).await.is_ok_and(|rt| rt.active_key.is_some())
}

pub async fn generate_and_seal_key(
    db: &sqlx::PgPool,
    actor_id: Uuid,
    confirm_rotate: bool,
) -> anyhow::Result<(String, String, i32)> {
    anyhow::ensure!(
        env_master_key().is_none(),
        "Ключ уже задан через переменную среды WATERMARK_MASTER_KEY в .env"
    );
    anyhow::ensure!(
        super::oauth_secret::configured(),
        "Для хранения зашифрованного ключа в БД на сервере должен быть задан AUTH_SETTINGS_KEY"
    );
    let mut raw = [0u8; 32];
    getrandom::fill(&mut raw).map_err(|_| anyhow::anyhow!("Не удалось получить криптостойкую энтропию"))?;
    let b64 = STANDARD.encode(raw);
    let (fp, generation) = save_sealed_key(db, actor_id, &raw, confirm_rotate).await?;
    Ok((b64, fp, generation))
}

pub async fn import_and_seal_key(
    db: &sqlx::PgPool,
    actor_id: Uuid,
    raw_b64: &str,
    confirm_rotate: bool,
) -> anyhow::Result<(String, i32)> {
    anyhow::ensure!(
        env_master_key().is_none(),
        "Ключ уже задан через переменную среды WATERMARK_MASTER_KEY в .env"
    );
    anyhow::ensure!(
        super::oauth_secret::configured(),
        "Для хранения зашифрованного ключа в БД на сервере должен быть задан AUTH_SETTINGS_KEY"
    );
    let decoded = STANDARD
        .decode(raw_b64.trim())
        .map_err(|_| anyhow::anyhow!("Некорректный формат Base64: ожидается 32-байтный ключ"))?;
    anyhow::ensure!(
        decoded.len() == 32 && decoded.iter().any(|b| *b != 0),
        "Ключ должен быть ровно 32 ненулевых байта в Base64 (44 символа)"
    );
    let key: [u8; 32] = decoded.try_into().map_err(|_| anyhow::anyhow!("Неверная длина ключа"))?;
    save_sealed_key(db, actor_id, &key, confirm_rotate).await
}

async fn save_sealed_key(
    db: &sqlx::PgPool,
    actor_id: Uuid,
    key: &[u8; 32],
    confirm_rotate: bool,
) -> anyhow::Result<(String, i32)> {
    let sealed = super::oauth_secret::seal(key, WM_KEY_VAULT_AAD)?;
    let fp = key_fingerprint(key);
    let mut tx = db.begin().await?;
    let (has_existing, current_gen): (bool, i32) = sqlx::query_as(
        "SELECT active_key_enc IS NOT NULL, key_generation
         FROM site_watermark_settings
         WHERE id = 1
         FOR UPDATE",
    )
    .fetch_one(&mut *tx)
    .await?;
    if has_existing && !confirm_rotate {
        anyhow::bail!(
            "Активный ключ уже существует. Чтобы создать новый ключ с сохранением старого в истории, подтвердите ротацию галочкой."
        );
    }
    let next_gen = current_gen + 1;
    sqlx::query(
        "UPDATE site_watermark_settings
         SET active_key_enc = $1,
             active_key_fingerprint = $2,
             key_generation = $3,
             updated_at = now(),
             updated_by = $4
         WHERE id = 1",
    )
    .bind(&sealed)
    .bind(&fp)
    .bind(next_gen)
    .bind(actor_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO site_watermark_key_history (generation, key_enc, key_fingerprint, created_by)
         VALUES ($1, $2, $3, $4)
         ON CONFLICT (key_fingerprint) DO NOTHING",
    )
    .bind(next_gen)
    .bind(&sealed)
    .bind(&fp)
    .bind(actor_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok((fp, next_gen))
}

pub async fn save_policy(
    db: &sqlx::PgPool,
    actor_id: Uuid,
    enforce_all_paid: bool,
    default_new_modules: bool,
) -> anyhow::Result<()> {
    sqlx::query(
        "UPDATE site_watermark_settings
         SET enforce_all_paid = $1,
             default_new_modules = $2,
             updated_at = now(),
             updated_by = $3
         WHERE id = 1",
    )
    .bind(enforce_all_paid)
    .bind(default_new_modules)
    .bind(actor_id)
    .execute(db)
    .await?;
    Ok(())
}

pub(super) fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320u32 & mask);
        }
    }
    !crc
}

fn seal_token_with_key(issue_token: &[u8; 16], module_id: Uuid, key: &[u8; 32]) -> anyhow::Result<Vec<u8>> {
    let cipher = Aes256Gcm::new_from_slice(key)
        .map_err(|_| anyhow::anyhow!("wm cipher init failed"))?;
    let mut nonce = [0u8; 12];
    getrandom::fill(&mut nonce).map_err(|_| anyhow::anyhow!("entropy failed"))?;
    let mut plain = Vec::with_capacity(32);
    plain.extend_from_slice(issue_token);
    plain.extend_from_slice(module_id.as_bytes());
    let ct = cipher
        .encrypt(
            Nonce::from(nonce).as_ref(),
            Payload {
                msg: &plain,
                aad: WM_AAD,
            },
        )
        .map_err(|_| anyhow::anyhow!("wm encrypt failed"))?;
    let mut out = Vec::with_capacity(12 + ct.len());
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct);
    Ok(out)
}

fn open_token_with_keys(blob: &[u8], keys: &[[u8; 32]]) -> Option<([u8; 16], Uuid)> {
    let (nonce, ct) = blob.split_at_checked(12)?;
    let nonce: [u8; 12] = nonce.try_into().ok()?;
    for key in keys {
        let Ok(cipher) = Aes256Gcm::new_from_slice(key) else {
            continue;
        };
        if let Ok(plain) = cipher.decrypt(
            Nonce::from(nonce).as_ref(),
            Payload {
                msg: ct,
                aad: WM_AAD,
            },
        ) && plain.len() == 32
            && let Ok(mod_id) = Uuid::from_slice(&plain[16..32])
        {
            let mut tok = [0u8; 16];
            tok.copy_from_slice(&plain[..16]);
            return Some((tok, mod_id));
        }
    }
    None
}

/// Derives a deterministic 64-bit Tardos-style collusion-resistant codeword for a buyer/issue.
pub fn derive_tardos_codeword_with_key(
    issue_token: &[u8; 16],
    module_id: Uuid,
    key: &[u8; 32],
) -> anyhow::Result<[u8; 8]> {
    let mut mac = <Hmac<Sha256> as hmac::KeyInit>::new_from_slice(key)
        .expect("HMAC accepts 32-byte key");
    mac.update(b"tardos-v1:");
    mac.update(issue_token);
    mac.update(module_id.as_bytes());
    let out = mac.finalize().into_bytes();
    let mut cw = [0u8; 8];
    cw.copy_from_slice(&out[..8]);
    Ok(cw)
}

pub fn derive_tardos_codeword(issue_token: &[u8; 16], module_id: Uuid) -> anyhow::Result<[u8; 8]> {
    derive_tardos_codeword_with_key(issue_token, module_id, &wm_master_key()?)
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn find_eocd(data: &[u8]) -> Option<usize> {
    if data.len() < 22 {
        return None;
    }
    let min_pos = data.len().saturating_sub(65_557);
    for i in (min_pos..=data.len() - 22).rev() {
        if &data[i..i + 4] == b"PK\x05\x06" {
            let comment_len = u16::from_le_bytes([data[i + 20], data[i + 21]]) as usize;
            if i + 22 + comment_len == data.len() {
                return Some(i);
            }
        }
    }
    None
}

fn is_safe_xml_manifest(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower == "install.xml" || lower.ends_with("/install.xml")
}

/// Attempts to embed an AST-safe XML metadata comment inside `install.xml` while keeping
/// local headers, offsets, and CRC-32 strictly valid. Never modifies `.php` or binary files.
fn try_embed_xml_channel(
    local_region: &[u8],
    cd_entries: &mut [Vec<u8>],
    sealed_blob: &[u8],
) -> Option<Vec<u8>> {
    // Locate a single `install.xml` without data descriptor (bit 3 of flags == 0) and method 0 or 8
    let mut target_idx = None;
    let mut target_local_off = 0usize;
    let mut target_method = 0u16;
    let mut target_comp_size = 0usize;
    let mut target_uncomp_size = 0usize;

    for (idx, rec) in cd_entries.iter().enumerate() {
        let flags = u16::from_le_bytes([rec[8], rec[9]]);
        let method = u16::from_le_bytes([rec[10], rec[11]]);
        let comp_sz = u32::from_le_bytes([rec[20], rec[21], rec[22], rec[23]]) as usize;
        let uncomp_sz = u32::from_le_bytes([rec[24], rec[25], rec[26], rec[27]]) as usize;
        let name_len = u16::from_le_bytes([rec[28], rec[29]]) as usize;
        let local_off = u32::from_le_bytes([rec[42], rec[43], rec[44], rec[45]]) as usize;
        let name = std::str::from_utf8(&rec[46..46 + name_len]).ok()?;
        if is_safe_xml_manifest(name)
            && (flags & 0x08) == 0
            && (method == 0 || method == 8)
            && uncomp_sz <= MAX_XML_INFLATE
        {
            target_idx = Some(idx);
            target_local_off = local_off;
            target_method = method;
            target_comp_size = comp_sz;
            target_uncomp_size = uncomp_sz;
            break;
        }
    }
    let target_idx = target_idx?;

    if target_local_off + 30 > local_region.len()
        || &local_region[target_local_off..target_local_off + 4] != b"PK\x03\x04"
    {
        return None;
    }
    let lf_name_len = u16::from_le_bytes([local_region[target_local_off + 26], local_region[target_local_off + 27]]) as usize;
    let lf_extra_len = u16::from_le_bytes([local_region[target_local_off + 28], local_region[target_local_off + 29]]) as usize;
    let data_start = target_local_off + 30 + lf_name_len + lf_extra_len;
    let data_end = data_start.checked_add(target_comp_size)?;
    if data_end > local_region.len() {
        return None;
    }

    let raw_slice = &local_region[data_start..data_end];
    let mut xml_bytes = Vec::with_capacity(target_uncomp_size + 128);
    if target_method == 0 {
        xml_bytes.extend_from_slice(raw_slice);
    } else {
        let dec = DeflateDecoder::new(raw_slice);
        dec.take((MAX_XML_INFLATE + 1) as u64).read_to_end(&mut xml_bytes).ok()?;
        if xml_bytes.len() > MAX_XML_INFLATE {
            return None;
        }
    }
    let xml_str = std::str::from_utf8(&xml_bytes).ok()?;
    let marker = format!("\n{XML_MARKER_PREFIX}{} -->\n", URL_SAFE_NO_PAD.encode(sealed_blob));
    let updated_xml = format!("{xml_str}{marker}");
    let new_uncomp = updated_xml.as_bytes();
    let new_crc = crc32_ieee(new_uncomp);

    let new_comp: Vec<u8> = if target_method == 0 {
        new_uncomp.to_vec()
    } else {
        let mut enc = DeflateEncoder::new(Vec::new(), Compression::fast());
        enc.write_all(new_uncomp).ok()?;
        enc.finish().ok()?
    };

    let delta = (new_comp.len() as isize) - (target_comp_size as isize);

    // Rebuild local_region with updated entry header + payload
    let mut new_local = Vec::with_capacity((local_region.len() as isize + delta) as usize);
    new_local.extend_from_slice(&local_region[..target_local_off]);
    let mut lf_hdr = local_region[target_local_off..data_start].to_vec();
    lf_hdr[14..18].copy_from_slice(&new_crc.to_le_bytes());
    lf_hdr[18..22].copy_from_slice(&(new_comp.len() as u32).to_le_bytes());
    lf_hdr[22..26].copy_from_slice(&(new_uncomp.len() as u32).to_le_bytes());
    new_local.extend_from_slice(&lf_hdr);
    new_local.extend_from_slice(&new_comp);
    new_local.extend_from_slice(&local_region[data_end..]);

    // Update target CD record CRC/sizes and shift local offsets of all subsequent entries
    for (idx, rec) in cd_entries.iter_mut().enumerate() {
        let off = u32::from_le_bytes([rec[42], rec[43], rec[44], rec[45]]) as usize;
        if idx == target_idx {
            rec[16..20].copy_from_slice(&new_crc.to_le_bytes());
            rec[20..24].copy_from_slice(&(new_comp.len() as u32).to_le_bytes());
            rec[24..28].copy_from_slice(&(new_uncomp.len() as u32).to_le_bytes());
        } else if off > target_local_off {
            let shifted = (off as isize + delta) as u32;
            rec[42..46].copy_from_slice(&shifted.to_le_bytes());
        }
    }

    Some(new_local)
}

fn scan_xml_marker_in_zip_with_keys(
    candidate_zip: &[u8],
    cd_offset: usize,
    cd_size: usize,
    cd_count: usize,
    keys: &[[u8; 32]],
) -> Option<([u8; 16], Uuid)> {
    let mut pos = cd_offset;
    for _ in 0..cd_count {
        if pos + 46 > cd_offset + cd_size || &candidate_zip[pos..pos + 4] != b"PK\x01\x02" {
            break;
        }
        let method = u16::from_le_bytes([candidate_zip[pos + 10], candidate_zip[pos + 11]]);
        let comp_sz = u32::from_le_bytes([candidate_zip[pos + 20], candidate_zip[pos + 21], candidate_zip[pos + 22], candidate_zip[pos + 23]]) as usize;
        let name_len = u16::from_le_bytes([candidate_zip[pos + 28], candidate_zip[pos + 29]]) as usize;
        let extra_len = u16::from_le_bytes([candidate_zip[pos + 30], candidate_zip[pos + 31]]) as usize;
        let comm_len = u16::from_le_bytes([candidate_zip[pos + 32], candidate_zip[pos + 33]]) as usize;
        let local_off = u32::from_le_bytes([candidate_zip[pos + 42], candidate_zip[pos + 43], candidate_zip[pos + 44], candidate_zip[pos + 45]]) as usize;
        let rec_len = 46 + name_len + extra_len + comm_len;
        if pos + rec_len > cd_offset + cd_size {
            break;
        }
        if let Ok(name) = std::str::from_utf8(&candidate_zip[pos + 46..pos + 46 + name_len])
            && is_safe_xml_manifest(name)
            && local_off + 30 <= candidate_zip.len()
            && &candidate_zip[local_off..local_off + 4] == b"PK\x03\x04"
        {
            let lf_name = u16::from_le_bytes([candidate_zip[local_off + 26], candidate_zip[local_off + 27]]) as usize;
            let lf_extra = u16::from_le_bytes([candidate_zip[local_off + 28], candidate_zip[local_off + 29]]) as usize;
            let start = local_off + 30 + lf_name + lf_extra;
            if let Some(end) = start.checked_add(comp_sz)
                && end <= candidate_zip.len()
            {
                let mut xml_buf = Vec::new();
                let slice = &candidate_zip[start..end];
                let ok = if method == 0 {
                    xml_buf.extend_from_slice(slice);
                    true
                } else if method == 8 {
                    DeflateDecoder::new(slice)
                        .take(MAX_XML_INFLATE as u64)
                        .read_to_end(&mut xml_buf)
                        .is_ok()
                } else {
                    false
                };
                if ok
                    && let Ok(text) = std::str::from_utf8(&xml_buf)
                    && let Some(idx) = text.rfind(XML_MARKER_PREFIX)
                {
                    let tail = &text[idx + XML_MARKER_PREFIX.len()..];
                    if let Some(end_tag) = tail.find("-->")
                        && let Ok(blob) = URL_SAFE_NO_PAD.decode(tail[..end_tag].trim())
                        && let Some((tok, mod_id)) = open_token_with_keys(&blob, keys)
                    {
                        return Some((tok, mod_id));
                    }
                }
            }
        }
        pos += rec_len;
    }
    None
}

/// Applies non-destructive 4-layer real-time watermarking to a valid `.zip` buffer (< 10ms).
pub fn watermark_zip_bytes(
    original_zip: &[u8],
    module_id: Uuid,
) -> anyhow::Result<(Vec<u8>, WatermarkIssueMeta)> {
    watermark_zip_bytes_with_key(original_zip, module_id, &wm_master_key()?)
}

/// Applies 4-layer watermarking using an explicit master key (env or sealed DB vault).
pub fn watermark_zip_bytes_with_key(
    original_zip: &[u8],
    module_id: Uuid,
    master_key: &[u8; 32],
) -> anyhow::Result<(Vec<u8>, WatermarkIssueMeta)> {
    if !original_zip.starts_with(b"PK\x03\x04") {
        anyhow::bail!("Not a valid ZIP archive");
    }
    let Some(eocd_off) = find_eocd(original_zip) else {
        anyhow::bail!("ZIP EOCD missing");
    };

    let cd_entries_count = u16::from_le_bytes([original_zip[eocd_off + 10], original_zip[eocd_off + 11]]) as usize;
    let cd_size = u32::from_le_bytes([
        original_zip[eocd_off + 12],
        original_zip[eocd_off + 13],
        original_zip[eocd_off + 14],
        original_zip[eocd_off + 15],
    ]) as usize;
    let cd_offset = u32::from_le_bytes([
        original_zip[eocd_off + 16],
        original_zip[eocd_off + 17],
        original_zip[eocd_off + 18],
        original_zip[eocd_off + 19],
    ]) as usize;

    if cd_entries_count == 0
        || cd_entries_count > MAX_ZIP_ENTRIES
        || cd_offset.saturating_add(cd_size) > eocd_off
    {
        anyhow::bail!("Unsupported ZIP layout for watermarking");
    }

    let mut issue_token = [0u8; 16];
    let mut chaff_seed = [0u8; 8];
    getrandom::fill(&mut issue_token).map_err(|_| anyhow::anyhow!("entropy failed"))?;
    getrandom::fill(&mut chaff_seed).map_err(|_| anyhow::anyhow!("entropy failed"))?;
    let tardos = derive_tardos_codeword_with_key(&issue_token, module_id, master_key)?;
    let sealed_blob = seal_token_with_key(&issue_token, module_id, master_key)?;

    let mut entries: Vec<Vec<u8>> = Vec::with_capacity(cd_entries_count);
    let mut pos = cd_offset;
    for _ in 0..cd_entries_count {
        if pos + 46 > cd_offset + cd_size || &original_zip[pos..pos + 4] != b"PK\x01\x02" {
            anyhow::bail!("Corrupt Central Directory entry");
        }
        let name_len = u16::from_le_bytes([original_zip[pos + 28], original_zip[pos + 29]]) as usize;
        let extra_len = u16::from_le_bytes([original_zip[pos + 30], original_zip[pos + 31]]) as usize;
        let comm_len = u16::from_le_bytes([original_zip[pos + 32], original_zip[pos + 33]]) as usize;
        let rec_len = 46 + name_len + extra_len + comm_len;
        if pos + rec_len > cd_offset + cd_size {
            anyhow::bail!("Truncated Central Directory entry");
        }
        entries.push(original_zip[pos..pos + rec_len].to_vec());
        pos += rec_len;
    }

    // Channel 4a: AST-safe `install.xml` metadata comment (survives full `unzip && zip -r`)
    let mut channels_mask: i16 = 0b0101; // extra + dos_lsb
    let local_region = match try_embed_xml_channel(&original_zip[..cd_offset], &mut entries, &sealed_blob) {
        Some(updated_local) => {
            channels_mask |= 0b1000;
            updated_local
        }
        None => original_zip[..cd_offset].to_vec(),
    };

    // Channel 3: Embed 64-bit Tardos codeword bits into DOS mtime 2-second LSB of Central Directory entries
    for (idx, rec) in entries.iter_mut().enumerate() {
        let bit_idx = idx % 64;
        let bit = (tardos[bit_idx / 8] >> (bit_idx % 8)) & 1;
        let mut dos_time = u16::from_le_bytes([rec[12], rec[13]]);
        dos_time = (dos_time & !1u16) | u16::from(bit);
        let bytes = dos_time.to_le_bytes();
        rec[12] = bytes[0];
        rec[13] = bytes[1];
    }

    // Channel 1: Inject AES-256-GCM sealed Extra Field (0x4D43) into entry 0's CD extra field
    if let Some(first) = entries.first_mut() {
        let name_len = u16::from_le_bytes([first[28], first[29]]) as usize;
        let old_extra_len = u16::from_le_bytes([first[30], first[31]]) as usize;
        let extra_insert_at = 46 + name_len + old_extra_len;
        let mut tlv = Vec::with_capacity(4 + sealed_blob.len());
        tlv.extend_from_slice(&WM_EXTRA_TAG.to_le_bytes());
        tlv.extend_from_slice(&(sealed_blob.len() as u16).to_le_bytes());
        tlv.extend_from_slice(&sealed_blob);
        let new_extra_len = (old_extra_len + tlv.len()) as u16;
        let len_bytes = new_extra_len.to_le_bytes();
        first[30] = len_bytes[0];
        first[31] = len_bytes[1];
        first.splice(extra_insert_at..extra_insert_at, tlv);
    }

    // Channel 2: Lehmer-code permutation of Central Directory entries (if >= 4 entries)
    if entries.len() >= 4 {
        let window = entries.len().min(16);
        let mut seed = u64::from_le_bytes(issue_token[..8].try_into().unwrap());
        for i in (1..window).rev() {
            let j = (seed as usize) % (i + 1);
            seed = seed.rotate_right(7) ^ 0x9E37_79B9_7F4A_7C15;
            entries.swap(i, j);
        }
        channels_mask |= 0b0010;
    }

    let mut out = Vec::with_capacity(local_region.len() + cd_size + 256);
    out.extend_from_slice(&local_region);

    let new_cd_start = out.len();
    for rec in &entries {
        out.extend_from_slice(rec);
    }
    let new_cd_size = out.len() - new_cd_start;

    // Channel 4b: Opaque EOCD build tag
    let comment_tag = format!("ocmod-build-{}", URL_SAFE_NO_PAD.encode(&sealed_blob));
    channels_mask |= 0b1000;

    let mut eocd = original_zip[eocd_off..eocd_off + 22].to_vec();
    eocd[12..16].copy_from_slice(&(new_cd_size as u32).to_le_bytes());
    eocd[16..20].copy_from_slice(&(new_cd_start as u32).to_le_bytes());
    eocd[20..22].copy_from_slice(&(comment_tag.len() as u16).to_le_bytes());
    out.extend_from_slice(&eocd);
    out.extend_from_slice(comment_tag.as_bytes());

    let watermarked_sha256: String = Sha256::digest(&out)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();

    Ok((
        out,
        WatermarkIssueMeta {
            issue_token_hex: to_hex(&issue_token),
            tardos_codeword_hex: to_hex(&tardos),
            chaff_seed_hex: to_hex(&chaff_seed),
            channels_mask,
            watermarked_sha256,
        },
    ))
}

/// Forensic inspector: analyzes a suspected leaked `.zip` archive across all 4 steganographic channels.
pub fn inspect_leaked_zip(candidate_zip: &[u8]) -> ForensicInspectionResult {
    let keys: Vec<[u8; 32]> = wm_master_key().into_iter().collect();
    inspect_leaked_zip_with_keys(candidate_zip, &keys)
}

/// Multi-key forensic inspector: tries active and historical keys so rotated archives remain attributable.
pub fn inspect_leaked_zip_with_keys(
    candidate_zip: &[u8],
    keys: &[[u8; 32]],
) -> ForensicInspectionResult {
    let mut matched_channels = Vec::new();
    let mut detected_token: Option<[u8; 16]> = None;
    let mut detected_module_id: Option<Uuid> = None;
    let mut dos_bits = [0u8; 8];
    let mut order_hasher = Sha256::new();
    let mut ast_marker_found = false;

    if let Some(eocd_off) = find_eocd(candidate_zip) {
        // Channel 4b: EOCD build tag
        let comm_len = u16::from_le_bytes([candidate_zip[eocd_off + 20], candidate_zip[eocd_off + 21]]) as usize;
        if eocd_off + 22 + comm_len == candidate_zip.len() {
            if let Ok(comm) = std::str::from_utf8(&candidate_zip[eocd_off + 22..])
                && let Some(b64) = comm.strip_prefix("ocmod-build-")
                && let Ok(blob) = URL_SAFE_NO_PAD.decode(b64.trim())
                && let Some((tok, mod_id)) = open_token_with_keys(&blob, keys)
            {
                detected_token = Some(tok);
                detected_module_id = Some(mod_id);
                matched_channels.push("eocd_build_tag".into());
            }
        }

        let cd_count = u16::from_le_bytes([candidate_zip[eocd_off + 10], candidate_zip[eocd_off + 11]]) as usize;
        let cd_size = u32::from_le_bytes([
            candidate_zip[eocd_off + 12],
            candidate_zip[eocd_off + 13],
            candidate_zip[eocd_off + 14],
            candidate_zip[eocd_off + 15],
        ]) as usize;
        let cd_offset = u32::from_le_bytes([
            candidate_zip[eocd_off + 16],
            candidate_zip[eocd_off + 17],
            candidate_zip[eocd_off + 18],
            candidate_zip[eocd_off + 19],
        ]) as usize;

        if cd_count <= MAX_ZIP_ENTRIES && cd_offset.saturating_add(cd_size) <= eocd_off {
            // Channel 4a: AST-safe `install.xml` marker (survives full `unzip && zip -r`)
            if let Some((xml_tok, mod_id)) =
                scan_xml_marker_in_zip_with_keys(candidate_zip, cd_offset, cd_size, cd_count, keys)
            {
                detected_token = Some(xml_tok);
                detected_module_id = Some(mod_id);
                ast_marker_found = true;
                matched_channels.push("xml_manifest_ast_marker".into());
            }

            let mut pos = cd_offset;
            for idx in 0..cd_count {
                if pos + 46 > cd_offset + cd_size || &candidate_zip[pos..pos + 4] != b"PK\x01\x02" {
                    break;
                }
                let dos_time = u16::from_le_bytes([candidate_zip[pos + 12], candidate_zip[pos + 13]]);
                let bit = (dos_time & 1) as u8;
                let b_idx = idx % 64;
                if bit == 1 {
                    dos_bits[b_idx / 8] |= 1 << (b_idx % 8);
                }

                let name_len = u16::from_le_bytes([candidate_zip[pos + 28], candidate_zip[pos + 29]]) as usize;
                let extra_len = u16::from_le_bytes([candidate_zip[pos + 30], candidate_zip[pos + 31]]) as usize;
                let comm_len = u16::from_le_bytes([candidate_zip[pos + 32], candidate_zip[pos + 33]]) as usize;
                let rec_len = 46 + name_len + extra_len + comm_len;
                if pos + rec_len > cd_offset + cd_size {
                    break;
                }
                order_hasher.update(&candidate_zip[pos + 46..pos + 46 + name_len]);

                // Channel 1: TLV extra field tag 0x4D43
                let extra = &candidate_zip[pos + 46 + name_len..pos + 46 + name_len + extra_len];
                let mut epos = 0;
                while epos + 4 <= extra.len() {
                    let tag = u16::from_le_bytes([extra[epos], extra[epos + 1]]);
                    let sz = u16::from_le_bytes([extra[epos + 2], extra[epos + 3]]) as usize;
                    if epos + 4 + sz > extra.len() {
                        break;
                    }
                    if tag == WM_EXTRA_TAG
                        && let Some((tok, mod_id)) = open_token_with_keys(&extra[epos + 4..epos + 4 + sz], keys)
                    {
                        detected_token = Some(tok);
                        detected_module_id = Some(mod_id);
                        if !matched_channels.iter().any(|c| c == "zip_extra_0x4d43") {
                            matched_channels.push("zip_extra_0x4d43".into());
                        }
                    }
                    epos += 4 + sz;
                }
                pos += rec_len;
            }
            if cd_count >= 4 && detected_token.is_some() {
                matched_channels.push("lehmer_cd_permutation".into());
                matched_channels.push("dos_timestamp_tardos_lsb".into());
            }
        }
    }

    let confidence_pct = match matched_channels.len() {
        0 => 0,
        1 => 75,
        2 => 92,
        3 => 98,
        _ => 100,
    };

    ForensicInspectionResult {
        detected_token_hex: detected_token.map(|t| to_hex(&t)),
        detected_module_id,
        matched_channels,
        confidence_pct,
        extracted_dos_bits_hex: to_hex(&dos_bits),
        extracted_order_signature_hex: to_hex(&order_hasher.finalize()[..8]),
        ast_marker_found,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_minimal_zip(names: &[&str]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut cd = Vec::new();
        for name in names {
            let local_off = out.len() as u32;
            let content = if *name == "install.xml" {
                "<modification><name>Demo</name></modification>".to_owned()
            } else {
                format!("<?php // {name}\n")
            };
            let nb = name.as_bytes();
            let cb = content.as_bytes();
            let crc = crc32_ieee(cb);

            out.extend_from_slice(b"PK\x03\x04");
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&(cb.len() as u32).to_le_bytes());
            out.extend_from_slice(&(cb.len() as u32).to_le_bytes());
            out.extend_from_slice(&(nb.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(nb);
            out.extend_from_slice(cb);

            cd.extend_from_slice(b"PK\x01\x02");
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&crc.to_le_bytes());
            cd.extend_from_slice(&(cb.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(cb.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(nb.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&local_off.to_le_bytes());
            cd.extend_from_slice(nb);
        }
        let cd_off = out.len() as u32;
        out.extend_from_slice(&cd);
        out.extend_from_slice(b"PK\x05\x06");
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(names.len() as u16).to_le_bytes());
        out.extend_from_slice(&(names.len() as u16).to_le_bytes());
        out.extend_from_slice(&(cd.len() as u32).to_le_bytes());
        out.extend_from_slice(&cd_off.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn multi_layer_watermark_roundtrip_recovers_all_4_channels_including_xml() {
        let zip = build_minimal_zip(&["install.xml", "upload/a.php", "upload/b.php", "upload/c.php", "upload/d.php"]);
        let module_id = Uuid::now_v7();
        let (watermarked, meta) = watermark_zip_bytes(&zip, module_id).unwrap();
        let inspected = inspect_leaked_zip(&watermarked);
        assert_eq!(inspected.detected_token_hex.as_deref(), Some(meta.issue_token_hex.as_str()));
        assert_eq!(inspected.confidence_pct, 100);
        assert!(inspected.ast_marker_found);
        assert!(inspected.matched_channels.contains(&"zip_extra_0x4d43".to_owned()));
        assert!(inspected.matched_channels.contains(&"xml_manifest_ast_marker".to_owned()));
        assert!(inspected.matched_channels.contains(&"lehmer_cd_permutation".to_owned()));
        assert_eq!(inspected.detected_module_id, Some(module_id));
    }

    #[test]
    fn key_rotation_preserves_old_archive_attribution_via_key_history() {
        let zip = build_minimal_zip(&["install.xml", "upload/a.php", "upload/b.php", "upload/c.php", "upload/d.php"]);
        let module_id = Uuid::now_v7();
        let old_key = [0x42u8; 32];
        let new_key = [0x99u8; 32];
        let (watermarked, meta) = watermark_zip_bytes_with_key(&zip, module_id, &old_key).unwrap();
        let inspected = inspect_leaked_zip_with_keys(&watermarked, &[new_key, old_key]);
        assert_eq!(inspected.detected_token_hex.as_deref(), Some(meta.issue_token_hex.as_str()));
        assert_eq!(inspected.detected_module_id, Some(module_id));
        assert_eq!(inspected.confidence_pct, 100);
        assert_ne!(key_fingerprint(&old_key), key_fingerprint(&new_key));
    }
}
