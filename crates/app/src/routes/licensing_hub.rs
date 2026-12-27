//! Public Ed25519 License Verification API + Buyer Deferred Domain Binding +
//! Seller Licensing Snippet & Forensic Watermark Leak Inspector routes.

use axum::{
    Form, Json,
    extract::{Extension, Multipart, Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Redirect, Response},
};
use miropencart_templates::{
    AdminWatermarkTemplate, ForensicCheckRow, WatermarkInspectResultTemplate,
    WatermarkKeyHistoryRow,
};
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

use super::{
    admin_access::OWNER,
    auth::{AdminSession, require_same_origin},
    customer, seller_products, session, visitor,
};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    services::{archive_watermark, licensing_hub, ops},
    state::AppState,
};

/// `POST /api/v1/license/verify` and `/api/v1/license/activate`
/// Protected by Moka L1 + 45s negative caching + PG 19 Index-Only Scan.
pub async fn api_verify_license(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<licensing_hub::VerifyRequest>,
) -> Result<Response, AppError> {
    if req.license_key.trim().is_empty() || req.module_slug.trim().is_empty() || req.domain.trim().is_empty() {
        return Ok((
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "status": "missing_fields" })),
        )
            .into_response());
    }
    let ip_raw = headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("unknown");
    let ip_hash = licensing_hub::sha256_hex(ip_raw);

    let result = licensing_hub::verify_and_issue_lease(&state, &req, &ip_hash)
        .await
        .map_err(|e| AppError::BadRequest(e.to_string()))?;

    let code = if result.ok {
        StatusCode::OK
    } else {
        StatusCode::FORBIDDEN
    };
    Ok((code, Json(result)).into_response())
}

/// `POST /api/v1/license/check-update`
/// Lightweight Moka L1 cached update & subscription entitlement check for OpenCart 2.3/3.x/4.x.
pub async fn api_check_update(
    State(state): State<AppState>,
    Json(req): Json<licensing_hub::CheckUpdateRequest>,
) -> Result<Response, AppError> {
    if req.module_slug.trim().is_empty() {
        return Ok((
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "missing_module_slug" })),
        )
            .into_response());
    }
    let res = licensing_hub::check_module_update(&state, &req)
        .await
        .map_err(|e| AppError::BadRequest(e.to_string()))?;
    Ok(Json(res).into_response())
}

#[derive(Deserialize)]
pub struct AssignDomainForm {
    pub main_domain: String,
    #[serde(default)]
    pub test_domain: String,
}

/// Buyer assigns a domain to a deferred-activation license slot after purchase.
pub async fn buyer_assign_domain(
    State(state): State<AppState>,
    Path(license_id): Path<Uuid>,
    headers: HeaderMap,
    Form(form): Form<AssignDomainForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let Some(buyer) = customer::current(&state, &headers).await? else {
        return Ok(Redirect::to("/auth/login").into_response());
    };
    let main = super::cloud_checkout::parse_domain(form.main_domain.trim())?;
    let test = (!form.test_domain.trim().is_empty()).then(||super::cloud_checkout::parse_domain(form.test_domain.trim())).transpose()?;
    if test.as_ref()==Some(&main){return Err(AppError::BadRequest("Домены должны отличаться".into()));}
    let test_opt = test.as_deref();
    let domain = licensing_hub::assign_deferred_domain(
        &state,
        buyer.id,
        license_id,
        &main,
        test_opt,
    )
    .await
    .map_err(|e| AppError::BadRequest(e.to_string()))?;

    if headers.contains_key("hx-request") {
        return Ok(axum::response::Html(format!(
            "<div role=\"status\">Домен <strong>{}</strong> привязан, лицензия активирована.</div>",
            domain.replace('<', "&lt;")
        ))
        .into_response());
    }
    Ok(Redirect::to("/account?notice=domain_assigned").into_response())
}

#[derive(Deserialize)]
pub struct TransferDomainForm {
    pub new_main_domain: String,
    #[serde(default)]
    pub new_test_domain: String,
    #[serde(default)]
    pub reason: String,
}

/// Buyer requests a domain transfer: auto-approved within author's limit, otherwise sent to author (including MAX/TG buttons).
pub async fn buyer_request_transfer(
    State(state): State<AppState>,
    Path(license_id): Path<Uuid>,
    headers: HeaderMap,
    Form(form): Form<TransferDomainForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let Some(buyer) = customer::current(&state, &headers).await? else {
        return Ok(Redirect::to("/auth/login").into_response());
    };
    let new_main = super::cloud_checkout::parse_domain(form.new_main_domain.trim())?;
    if new_main.is_empty() || !new_main.contains('.') {
        return Err(AppError::BadRequest("Укажите корректный новый домен".into()));
    }
    let new_test = (!form.new_test_domain.trim().is_empty())
        .then(|| super::cloud_checkout::parse_domain(form.new_test_domain.trim())).transpose()?;
    if new_test.as_ref()==Some(&new_main){return Err(AppError::BadRequest("Домены должны отличаться".into()));}

    let mut tx = state.db.begin().await?;
    let row: Option<(Uuid, Option<String>, Option<String>, i16, i16, String)> = sqlx::query_as(
        "SELECT g.seller_id, g.main_domain, g.test_domain, g.domain_changes_used, m.max_domain_changes, g.license_key_hash
         FROM license_grants g
         JOIN modules m ON m.id = g.module_id
         WHERE g.id = $1 AND g.buyer_id = $2 AND g.status IN ('active', 'grace') AND (NOT $3 OR EXISTS(SELECT FROM order_items i WHERE i.id=g.order_item_id AND i.test_copy)) FOR UPDATE OF g",
    )
    .bind(license_id)
    .bind(buyer.id).bind(new_test.is_some())
    .fetch_optional(&mut *tx)
    .await?;

    let Some((seller_id, old_main, old_test, used, max_allowed, key_hash)) = row else {
        return Err(AppError::NotFound);
    };

    if used < max_allowed {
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

        sqlx::query(
            "INSERT INTO license_domain_change_requests
                (license_id, buyer_id, seller_id, old_main_domain, new_main_domain, old_test_domain, new_test_domain, reason, status, decided_via, decided_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'auto_approved', 'self_service', now())",
        )
        .bind(license_id)
        .bind(buyer.id)
        .bind(seller_id)
        .bind(&old_main)
        .bind(&new_main)
        .bind(&old_test)
        .bind(new_test.as_deref())
        .bind(form.reason.trim())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        state.cache.invalidate_license_prefix(&key_hash).await;
    } else {
        sqlx::query(
            "INSERT INTO license_domain_change_requests
                (license_id, buyer_id, seller_id, old_main_domain, new_main_domain, old_test_domain, new_test_domain, reason, status)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'pending')",
        )
        .bind(license_id)
        .bind(buyer.id)
        .bind(seller_id)
        .bind(&old_main)
        .bind(&new_main)
        .bind(&old_test)
        .bind(new_test.as_deref())
        .bind(form.reason.trim())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
    }

    Ok(Redirect::to("/account?notice=domain_transfer_submitted").into_response())
}

/// Seller fetches per-module Ed25519 public key + anti-universal-patcher inline PHP snippet.
pub async fn seller_licensing_snippet(
    State(state): State<AppState>,
    Path(module_id): Path<Uuid>,
    headers: HeaderMap,
    admin: Option<Extension<AdminSession>>,
) -> Result<Response, AppError> {
    let (owner, _prefix) = seller_products::actor(&state, &headers, admin).await?;
    let slug: String = sqlx::query_scalar("SELECT slug FROM modules WHERE id = $1 AND seller_id = $2")
        .bind(module_id)
        .bind(owner)
        .fetch_optional(&state.db)
        .await?
        .ok_or(AppError::NotFound)?;

    let (key_id, pub_b64, salt, lease_days) =
        licensing_hub::ensure_module_signing_key(&state, module_id)
            .await
            .map_err(|e| AppError::BadRequest(e.to_string()))?;
    let origin = state.config.primary_origin.as_str().trim_end_matches('/');
    let php_snippet = licensing_hub::build_inline_php_snippet(origin, &slug, &pub_b64, &salt);
    let php_sdk = licensing_hub::build_miro_license_guard_php(origin, &slug, &pub_b64, &salt, lease_days);

    Ok(Json(json!({
        "module_id": module_id,
        "key_id": key_id,
        "ed25519_public_b64": pub_b64,
        "module_salt": salt,
        "lease_ttl_days": lease_days,
        "inline_php_snippet": php_snippet,
        "sdk_php": php_sdk,
        "sdk_download_url": format!("/seller/modules/{module_id}/licensing/sdk.php"),
    }))
    .into_response())
}

/// Downloads ready-to-use `MiroLicenseGuard.php` SDK for OpenCart 2.3 / 3.x / 4.x.
pub async fn seller_download_php_sdk(
    State(state): State<AppState>,
    Path(module_id): Path<Uuid>,
    headers: HeaderMap,
    admin: Option<Extension<AdminSession>>,
) -> Result<Response, AppError> {
    let (owner, _prefix) = seller_products::actor(&state, &headers, admin.clone()).await?;
    let slug: String = sqlx::query_scalar(
        "SELECT slug FROM modules WHERE id = $1 AND ($2 OR seller_id = $3)",
    )
    .bind(module_id)
    .bind(admin.is_some())
    .bind(owner)
    .fetch_optional(&state.db)
    .await?
    .ok_or(AppError::NotFound)?;

    let (_key_id, pub_b64, salt, lease_days) =
        licensing_hub::ensure_module_signing_key(&state, module_id)
            .await
            .map_err(|e| AppError::BadRequest(e.to_string()))?;
    let origin = state.config.primary_origin.as_str().trim_end_matches('/');
    let php_sdk = licensing_hub::build_miro_license_guard_php(origin, &slug, &pub_b64, &salt, lease_days);

    Ok((
        [
            (axum::http::header::CONTENT_TYPE, "text/x-php; charset=utf-8"),
            (
                axum::http::header::CONTENT_DISPOSITION,
                "attachment; filename=\"MiroLicenseGuard.php\"",
            ),
        ],
        php_sdk,
    )
        .into_response())
}

fn build_inspect_template(
    filename: String,
    uploaded_sha256: String,
    inspection: &archive_watermark::ForensicInspectionResult,
    matched_via: &str,
    attribution: Option<(Uuid, Uuid, Option<Uuid>, String, String, String, String, String)>,
    is_admin_global: bool,
) -> WatermarkInspectResultTemplate {
    let has = |name: &str| inspection.matched_channels.iter().any(|c| c == name);
    let layer1_extra = has("zip_extra_0x4d43");
    let layer2_lehmer = has("lehmer_cd_permutation");
    let layer3_tardos = has("dos_timestamp_tardos_lsb");
    let layer4_xml_only = has("xml_manifest_ast_marker");
    let layer4_eocd_only = has("eocd_build_tag");
    let layer4_xml_eocd = layer4_xml_only || layer4_eocd_only;

    if let Some((issue_id, buyer_id, order_id, version, buyer_name, issued_at, module_title, module_slug)) = attribution {
        WatermarkInspectResultTemplate {
            filename,
            uploaded_sha256,
            confidence_pct: inspection.confidence_pct,
            matched_via: matched_via.to_owned(),
            found: true,
            buyer_name,
            buyer_id: buyer_id.to_string(),
            order_id: order_id.map_or_else(String::new, |id| id.to_string()),
            module_title,
            module_slug,
            version,
            issued_at,
            issue_id: issue_id.to_string(),
            layer1_extra,
            layer2_lehmer,
            layer3_tardos,
            layer4_xml_eocd,
            layer4_xml_only,
            layer4_eocd_only,
            detected_token_hex: inspection.detected_token_hex.clone().unwrap_or_default(),
            extracted_dos_bits_hex: inspection.extracted_dos_bits_hex.clone(),
            extracted_order_signature_hex: inspection.extracted_order_signature_hex.clone(),
            error_message: String::new(),
            is_admin_global,
        }
    } else {
        WatermarkInspectResultTemplate {
            filename,
            uploaded_sha256,
            confidence_pct: inspection.confidence_pct,
            matched_via: String::new(),
            found: false,
            buyer_name: String::new(),
            buyer_id: String::new(),
            order_id: String::new(),
            module_title: String::new(),
            module_slug: String::new(),
            version: String::new(),
            issued_at: String::new(),
            issue_id: String::new(),
            layer1_extra,
            layer2_lehmer,
            layer3_tardos,
            layer4_xml_eocd,
            layer4_xml_only,
            layer4_eocd_only,
            detected_token_hex: inspection.detected_token_hex.clone().unwrap_or_default(),
            extracted_dos_bits_hex: inspection.extracted_dos_bits_hex.clone(),
            extracted_order_signature_hex: inspection.extracted_order_signature_hex.clone(),
            error_message: String::new(),
            is_admin_global,
        }
    }
}

fn inspect_error_response(is_hx: bool, message: &str) -> Result<Response, AppError> {
    if is_hx {
        return Ok(visitor::no_store(HtmlTemplate(WatermarkInspectResultTemplate {
            filename: String::new(),
            uploaded_sha256: String::new(),
            confidence_pct: 0,
            matched_via: String::new(),
            found: false,
            buyer_name: String::new(),
            buyer_id: String::new(),
            order_id: String::new(),
            module_title: String::new(),
            module_slug: String::new(),
            version: String::new(),
            issued_at: String::new(),
            issue_id: String::new(),
            layer1_extra: false,
            layer2_lehmer: false,
            layer3_tardos: false,
            layer4_xml_eocd: false,
            layer4_xml_only: false,
            layer4_eocd_only: false,
            detected_token_hex: String::new(),
            extracted_dos_bits_hex: String::new(),
            extracted_order_signature_hex: String::new(),
            error_message: message.to_owned(),
            is_admin_global: false,
        })));
    }
    Err(AppError::BadRequest(message.to_owned()))
}

async fn read_uploaded_zip(mut multipart: Multipart) -> Result<(String, Vec<u8>), String> {
    let mut filename = String::from("leaked.zip");
    let mut bytes = Vec::new();
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|_| "Некорректная форма загрузки файла".to_owned())?
    {
        if field.name() == Some("archive") {
            if let Some(n) = field.file_name() {
                filename = n.chars().filter(|c| !c.is_control()).take(120).collect();
            }
            let data = field
                .bytes()
                .await
                .map_err(|_| "Не удалось прочитать загруженный файл".to_owned())?;
            if data.len() > super::downloads::MAX_UPLOAD || !data.starts_with(b"PK\x03\x04") {
                return Err("Загрузите корректный ZIP-архив размером до 32 МиБ.".to_owned());
            }
            bytes = data.to_vec();
            break;
        }
    }
    if bytes.is_empty() {
        return Err("Прикрепите ZIP-архив для проверки.".to_owned());
    }
    if filename.trim().is_empty() {
        filename = "leaked.zip".to_owned();
    }
    Ok((filename, bytes))
}

/// Forensic Leak Inspector: seller/admin uploads a suspected leaked `.zip` archive (<= 32 MiB)
/// and receives exact multi-layer watermark attribution (HTMX 4 rich card in browser, JSON for API).
pub async fn seller_inspect_watermark(
    State(state): State<AppState>,
    Path(module_id): Path<Uuid>,
    headers: HeaderMap,
    admin: Option<Extension<AdminSession>>,
    multipart: Multipart,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let is_hx = headers.contains_key("hx-request");
    let (owner, _prefix) = seller_products::actor(&state, &headers, admin.clone()).await?;
    let owned: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM modules WHERE id = $1 AND seller_id = $2)")
        .bind(module_id)
        .bind(owner)
        .fetch_one(&state.db)
        .await?;
    if !owned && admin.is_none() {
        return Err(AppError::NotFound);
    }

    let (filename, bytes) = match read_uploaded_zip(multipart).await {
        Ok(pair) => pair,
        Err(msg) => return inspect_error_response(is_hx, &msg),
    };

    let wm_rt = archive_watermark::load_runtime(&state.db).await?;
    let mut inspection = archive_watermark::inspect_leaked_zip_with_keys(&bytes, &wm_rt.all_keys);
    let uploaded_sha: String = {
        use sha2::{Digest, Sha256};
        Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect()
    };

    // 1. Primary exact match via AES-256-GCM decrypted opaque token (Channel 1 / Channel 4)
    let mut matched_via = "opaque_token";
    let mut matched_issue: Option<(Uuid, Uuid, Option<Uuid>, String, String, String, String, String)> =
        if let Some(ref tok) = inspection.detected_token_hex {
            sqlx::query_as(
                "SELECT w.id, w.buyer_id, w.order_id, w.version, u.display_name,
                        to_char(w.created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI'),
                        m.title, m.slug
                 FROM archive_watermark_issues w
                 JOIN users u ON u.id = w.buyer_id
                 JOIN modules m ON m.id = w.module_id
                 WHERE w.issue_token_hex = $1 AND w.module_id = $2",
            )
            .bind(tok)
            .bind(module_id)
            .fetch_optional(&state.db)
            .await?
        } else {
            None
        };

    // 2. Anti-collusion fallback: even when pirate stripped Channel 1 (0x4D43) & Channel 4 (EOCD/XML),
    //    match surviving Channel 3 DOS 2-sec LSB Tardos codeword by Hamming distance (<= 12/64 bits).
    if matched_issue.is_none()
        && let Ok(cand_bits) = u64::from_str_radix(&inspection.extracted_dos_bits_hex, 16)
        && cand_bits != 0
    {
        let candidates: Vec<(Uuid, Uuid, Option<Uuid>, String, String, String, String, String, String)> = sqlx::query_as(
            "SELECT w.id, w.buyer_id, w.order_id, w.version, u.display_name,
                    to_char(w.created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI'),
                    m.title, m.slug, w.tardos_codeword_hex
             FROM archive_watermark_issues w
             JOIN users u ON u.id = w.buyer_id
             JOIN modules m ON m.id = w.module_id
             WHERE w.module_id = $1
             ORDER BY w.created_at DESC
             LIMIT 2000",
        )
        .bind(module_id)
        .fetch_all(&state.db)
        .await?;

        let mut best: Option<(u32, (Uuid, Uuid, Option<Uuid>, String, String, String, String, String))> = None;
        for (id, buyer_id, order_id, ver, name, issued_at, m_title, m_slug, cw_hex) in candidates {
            if let Ok(issue_bits) = u64::from_str_radix(&cw_hex, 16) {
                let dist = (cand_bits ^ issue_bits).count_ones();
                if dist <= 12 && best.as_ref().is_none_or(|(d, _)| dist < *d) {
                    best = Some((dist, (id, buyer_id, order_id, ver, name, issued_at, m_title, m_slug)));
                }
            }
        }
        if let Some((dist, hit)) = best {
            matched_via = "tardos_dos_lsb_fallback";
            if !inspection.matched_channels.iter().any(|c| c == "dos_timestamp_tardos_lsb") {
                inspection.matched_channels.push("dos_timestamp_tardos_lsb".into());
            }
            inspection.confidence_pct = ((64 - dist) * 100 / 64).min(96) as i16;
            matched_issue = Some(hit);
        }
    }

    let _ = sqlx::query(
        "INSERT INTO archive_forensic_checks
            (module_id, checked_by_user_id, checked_by_admin_id, uploaded_filename, uploaded_sha256,
             matched_issue_id, matched_channels, confidence_pct)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(module_id)
    .bind(owner)
    .bind(admin.as_ref().map(|a| a.user_id))
    .bind(&filename)
    .bind(&uploaded_sha)
    .bind(matched_issue.as_ref().map(|m| m.0))
    .bind(&inspection.matched_channels)
    .bind(inspection.confidence_pct)
    .execute(&state.db)
    .await;

    if is_hx {
        let tpl = build_inspect_template(
            filename,
            uploaded_sha,
            &inspection,
            matched_via,
            matched_issue,
            false,
        );
        return Ok(visitor::no_store(HtmlTemplate(tpl)));
    }

    Ok(Json(json!({
        "inspection": inspection,
        "matched_via": matched_issue.as_ref().map(|_| matched_via),
        "attribution": matched_issue.map(|(issue_id, buyer_id, order_id, version, buyer_name, issued_at, _, _)| json!({
            "issue_id": issue_id,
            "buyer_id": buyer_id,
            "buyer_name": buyer_name,
            "order_id": order_id,
            "version": version,
            "issued_at": issued_at,
        })),
    }))
    .into_response())
}

#[derive(Deserialize, Default)]
pub struct AdminWatermarkQuery {
    #[serde(default)]
    notice: String,
    #[serde(default)]
    error: String,
}

#[derive(Deserialize)]
pub struct AdminWatermarkGenerateForm {
    #[serde(default)]
    confirm_rotate: Option<String>,
}

#[derive(Deserialize)]
pub struct AdminWatermarkImportForm {
    raw_key_b64: String,
    #[serde(default)]
    confirm_rotate: Option<String>,
}

#[derive(Deserialize)]
pub struct AdminWatermarkPolicyForm {
    #[serde(default)]
    enforce_all_paid: Option<String>,
    #[serde(default)]
    default_new_modules: Option<String>,
}

async fn render_admin_watermark(
    state: &AppState,
    lang: String,
    generated_key_once: String,
    notice: String,
    error: String,
) -> Result<Response, AppError> {
    let rt_fut = async { archive_watermark::load_runtime_cached(state).await };
    let updated_fut = async {
        let val: Option<String> = sqlx::query_scalar(
            "SELECT coalesce(to_char(updated_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI'), '')
             FROM site_watermark_settings
             WHERE id = 1",
        )
        .fetch_optional(&state.db)
        .await?;
        Ok::<_, AppError>(val.unwrap_or_default())
    };
    let modules_fut = async {
        let counts: (i64, i64) = sqlx::query_as(
            "SELECT count(*) FILTER (WHERE NOT is_free),
                    count(*) FILTER (WHERE NOT is_free AND watermark_enabled)
             FROM modules",
        )
        .fetch_one(&state.db)
        .await?;
        Ok::<_, AppError>(counts)
    };
    let issues_fut = async {
        let cnt: i64 = sqlx::query_scalar("SELECT count(*) FROM archive_watermark_issues")
            .fetch_one(&state.db)
            .await?;
        Ok::<_, AppError>(cnt)
    };
    let checks_fut = async {
        let cnt: i64 = sqlx::query_scalar("SELECT count(*) FROM archive_forensic_checks")
            .fetch_one(&state.db)
            .await?;
        Ok::<_, AppError>(cnt)
    };
    let history_fut = async {
        let rows: Vec<(i32, String, String)> = sqlx::query_as(
            "SELECT generation, key_fingerprint,
                    to_char(created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI')
             FROM site_watermark_key_history
             ORDER BY generation DESC, created_at DESC
             LIMIT 16",
        )
        .fetch_all(&state.db)
        .await
        .unwrap_or_default();
        Ok::<_, AppError>(rows)
    };
    let recent_fut = async {
        let rows: Vec<(Uuid, String, String, String, i16, Vec<String>, String, String, String)> = sqlx::query_as(
            "SELECT c.id, c.uploaded_filename,
                    to_char(c.created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI'),
                    coalesce(m.title, ''),
                    c.confidence_pct, c.matched_channels,
                    coalesce(u.display_name, ''),
                    coalesce(w.order_id::text, ''),
                    coalesce(w.version, '')
             FROM archive_forensic_checks c
             LEFT JOIN modules m ON m.id = c.module_id
             LEFT JOIN archive_watermark_issues w ON w.id = c.matched_issue_id
             LEFT JOIN users u ON u.id = w.buyer_id
             ORDER BY c.created_at DESC
             LIMIT 20",
        )
        .fetch_all(&state.db)
        .await
        .unwrap_or_default();
        Ok::<_, AppError>(rows)
    };

    let (
        rt,
        updated_at,
        (paid_modules_total, paid_modules_marked),
        issues_total,
        checks_total,
        raw_history,
        raw_recent,
    ) = tokio::try_join!(
        rt_fut,
        updated_fut,
        modules_fut,
        issues_fut,
        checks_fut,
        history_fut,
        recent_fut
    )?;

    let key_history: Vec<WatermarkKeyHistoryRow> = raw_history
        .into_iter()
        .map(|(generation, fingerprint, created_at)| WatermarkKeyHistoryRow {
            is_active: rt.key_fingerprint == fingerprint,
            generation,
            fingerprint,
            created_at,
        })
        .collect();

    let recent_checks: Vec<ForensicCheckRow> = raw_recent
        .into_iter()
        .map(|(id, filename, checked_at, module_title, confidence_pct, channels, buyer_name, order_id, version)| ForensicCheckRow {
            id: id.to_string(),
            filename,
            checked_at,
            module_title,
            confidence_pct,
            channels_count: channels.len(),
            buyer_name,
            order_id,
            version,
        })
        .collect();

    Ok(session::no_store(HtmlTemplate(AdminWatermarkTemplate {
        lang,
        key_ready: rt.active_key.is_some(),
        key_source: rt.source.to_owned(),
        key_fingerprint: rt.key_fingerprint,
        key_generation: rt.key_generation,
        updated_at,
        auth_settings_ready: rt.auth_settings_ready,
        enforce_all_paid: rt.enforce_all_paid,
        default_new_modules: rt.default_new_modules,
        paid_modules_total,
        paid_modules_marked,
        issues_total,
        checks_total,
        generated_key_once,
        notice,
        error,
        key_history,
        recent_checks,
    })))
}

/// `GET /admin/security/watermark`
pub async fn admin_watermark_desk(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Query(q): Query<AdminWatermarkQuery>,
) -> Result<Response, AppError> {
    if actor.user_id != OWNER {
        return Err(AppError::Forbidden);
    }
    let notice = match q.notice.as_str() {
        "imported" => "Ключ успешно импортирован, зашифрован и активирован.".to_owned(),
        "policy_saved" => "Политика маркировки каталога сохранена.".to_owned(),
        "enabled_all" => "Маркировка включена для всех существующих платных модулей.".to_owned(),
        _ => String::new(),
    };
    let error = match q.error.as_str() {
        "key_missing" => "Сначала сгенерируйте или импортируйте мастер-ключ маркировки.".to_owned(),
        _ => String::new(),
    };
    render_admin_watermark(&state, lang, String::new(), notice, error).await
}

/// `POST /admin/security/watermark/generate`
pub async fn admin_watermark_generate(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
    Form(form): Form<AdminWatermarkGenerateForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    if actor.user_id != OWNER {
        return Err(AppError::Forbidden);
    }
    let confirm_rotate = form.confirm_rotate.as_deref() == Some("1");
    match archive_watermark::generate_and_seal_key(&state.db, actor.user_id, confirm_rotate).await {
        Ok((b64_once, fp, generation)) => {
            state.cache.bump_licensing();
            ops::record_audit(
                &state.db,
                Some(actor.user_id),
                "owner",
                "security",
                "watermark_key_generated",
                "site_watermark_settings",
                &fp,
                &format!("Выпущен мастер-ключ маркировки поколения #{generation} (отпечаток {fp})"),
                json!({ "generation": generation, "fingerprint": fp }),
            )
            .await;
            render_admin_watermark(
                &state,
                lang,
                b64_once,
                format!("Мастер-ключ поколения #{generation} создан, зашифрован в БД и активирован."),
                String::new(),
            )
            .await
        }
        Err(err) => {
            render_admin_watermark(&state, lang, String::new(), String::new(), err.to_string()).await
        }
    }
}

/// `POST /admin/security/watermark/import`
pub async fn admin_watermark_import(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
    Form(form): Form<AdminWatermarkImportForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    if actor.user_id != OWNER {
        return Err(AppError::Forbidden);
    }
    let confirm_rotate = form.confirm_rotate.as_deref() == Some("1");
    match archive_watermark::import_and_seal_key(&state.db, actor.user_id, &form.raw_key_b64, confirm_rotate).await {
        Ok((fp, generation)) => {
            state.cache.bump_licensing();
            ops::record_audit(
                &state.db,
                Some(actor.user_id),
                "owner",
                "security",
                "watermark_key_imported",
                "site_watermark_settings",
                &fp,
                &format!("Импортирован мастер-ключ маркировки поколения #{generation} (отпечаток {fp})"),
                json!({ "generation": generation, "fingerprint": fp }),
            )
            .await;
            Ok(Redirect::to("/admin/security/watermark?notice=imported").into_response())
        }
        Err(err) => {
            render_admin_watermark(&state, lang, String::new(), String::new(), err.to_string()).await
        }
    }
}

/// `POST /admin/security/watermark/policy`
pub async fn admin_watermark_policy(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    headers: HeaderMap,
    Form(form): Form<AdminWatermarkPolicyForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    if actor.user_id != OWNER {
        return Err(AppError::Forbidden);
    }
    let enforce_all_paid = form.enforce_all_paid.as_deref() == Some("1");
    let default_new_modules = form.default_new_modules.as_deref() == Some("1");
    if enforce_all_paid && !archive_watermark::is_key_ready(&state.db).await {
        return Err(AppError::BadRequest("Сначала создайте или импортируйте ключ маркировки.".into()));
    }
    archive_watermark::save_policy(&state.db, actor.user_id, enforce_all_paid, default_new_modules).await?;
    state.cache.bump_licensing();
    ops::record_audit(
        &state.db,
        Some(actor.user_id),
        "owner",
        "security",
        "watermark_policy_updated",
        "site_watermark_settings",
        "1",
        &format!("Политика маркировки: enforce_all_paid={enforce_all_paid}, default_new_modules={default_new_modules}"),
        json!({ "enforce_all_paid": enforce_all_paid, "default_new_modules": default_new_modules }),
    )
    .await;
    Ok(Redirect::to("/admin/security/watermark?notice=policy_saved").into_response())
}

/// `POST /admin/security/watermark/enable-all`
pub async fn admin_watermark_enable_all(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    if actor.user_id != OWNER {
        return Err(AppError::Forbidden);
    }
    if !archive_watermark::is_key_ready(&state.db).await {
        return Ok(Redirect::to("/admin/security/watermark?error=key_missing").into_response());
    }
    let res = sqlx::query("UPDATE modules SET watermark_enabled = true, updated_at = now() WHERE NOT is_free AND NOT watermark_enabled")
        .execute(&state.db)
        .await?;
    state.cache.bump_licensing();
    state.cache.bump_catalog();
    ops::record_audit(
        &state.db,
        Some(actor.user_id),
        "owner",
        "security",
        "watermark_enable_all_paid",
        "modules",
        "all_paid",
        &format!("Маркировка включена на {} платных модулях", res.rows_affected()),
        json!({ "updated_modules": res.rows_affected() }),
    )
    .await;
    Ok(Redirect::to("/admin/security/watermark?notice=enabled_all").into_response())
}

/// `POST /admin/security/watermark/inspect` — Global catalog forensic leak inspector for admin.
pub async fn admin_watermark_inspect_global(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    headers: HeaderMap,
    multipart: Multipart,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    if actor.user_id != OWNER {
        return Err(AppError::Forbidden);
    }
    let is_hx = headers.contains_key("hx-request");
    let (filename, bytes) = match read_uploaded_zip(multipart).await {
        Ok(pair) => pair,
        Err(msg) => return inspect_error_response(is_hx, &msg),
    };

    let wm_rt = archive_watermark::load_runtime(&state.db).await?;
    let mut inspection = archive_watermark::inspect_leaked_zip_with_keys(&bytes, &wm_rt.all_keys);
    let uploaded_sha: String = {
        use sha2::{Digest, Sha256};
        Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect()
    };

    let mut matched_via = "opaque_token";
    let mut matched_module_id: Option<Uuid> = inspection.detected_module_id;
    let mut matched_issue: Option<(Uuid, Uuid, Option<Uuid>, String, String, String, String, String)> =
        if let Some(ref tok) = inspection.detected_token_hex {
            let row: Option<(Uuid, Uuid, Uuid, Option<Uuid>, String, String, String, String, String)> = sqlx::query_as(
                "SELECT w.id, w.module_id, w.buyer_id, w.order_id, w.version, u.display_name,
                        to_char(w.created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI'),
                        m.title, m.slug
                 FROM archive_watermark_issues w
                 JOIN users u ON u.id = w.buyer_id
                 JOIN modules m ON m.id = w.module_id
                 WHERE w.issue_token_hex = $1",
            )
            .bind(tok)
            .fetch_optional(&state.db)
            .await?;
            row.map(|(id, mod_id, buyer_id, order_id, ver, name, issued_at, m_title, m_slug)| {
                matched_module_id = Some(mod_id);
                (id, buyer_id, order_id, ver, name, issued_at, m_title, m_slug)
            })
        } else {
            None
        };

    // Global Tardos fallback across the most recent 4000 watermarked downloads catalog-wide
    if matched_issue.is_none()
        && let Ok(cand_bits) = u64::from_str_radix(&inspection.extracted_dos_bits_hex, 16)
        && cand_bits != 0
    {
        let candidates: Vec<(Uuid, Uuid, Uuid, Option<Uuid>, String, String, String, String, String, String)> = sqlx::query_as(
            "SELECT w.id, w.module_id, w.buyer_id, w.order_id, w.version, u.display_name,
                    to_char(w.created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI'),
                    m.title, m.slug, w.tardos_codeword_hex
             FROM archive_watermark_issues w
             JOIN users u ON u.id = w.buyer_id
             JOIN modules m ON m.id = w.module_id
             ORDER BY w.created_at DESC
             LIMIT 4000",
        )
        .fetch_all(&state.db)
        .await?;

        let mut best: Option<(u32, Uuid, (Uuid, Uuid, Option<Uuid>, String, String, String, String, String))> = None;
        for (id, mod_id, buyer_id, order_id, ver, name, issued_at, m_title, m_slug, cw_hex) in candidates {
            if let Ok(issue_bits) = u64::from_str_radix(&cw_hex, 16) {
                let dist = (cand_bits ^ issue_bits).count_ones();
                if dist <= 12 && best.as_ref().is_none_or(|(d, _, _)| dist < *d) {
                    best = Some((dist, mod_id, (id, buyer_id, order_id, ver, name, issued_at, m_title, m_slug)));
                }
            }
        }
        if let Some((dist, mod_id, hit)) = best {
            matched_via = "tardos_dos_lsb_fallback";
            matched_module_id = Some(mod_id);
            if !inspection.matched_channels.iter().any(|c| c == "dos_timestamp_tardos_lsb") {
                inspection.matched_channels.push("dos_timestamp_tardos_lsb".into());
            }
            inspection.confidence_pct = ((64 - dist) * 100 / 64).min(96) as i16;
            matched_issue = Some(hit);
        }
    }

    let _ = sqlx::query(
        "INSERT INTO archive_forensic_checks
            (module_id, checked_by_admin_id, uploaded_filename, uploaded_sha256,
             matched_issue_id, matched_channels, confidence_pct)
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(matched_module_id)
    .bind(actor.user_id)
    .bind(&filename)
    .bind(&uploaded_sha)
    .bind(matched_issue.as_ref().map(|m| m.0))
    .bind(&inspection.matched_channels)
    .bind(inspection.confidence_pct)
    .execute(&state.db)
    .await;

    if is_hx {
        let tpl = build_inspect_template(
            filename,
            uploaded_sha,
            &inspection,
            matched_via,
            matched_issue,
            true,
        );
        return Ok(session::no_store(HtmlTemplate(tpl)));
    }

    Ok(Json(json!({
        "inspection": inspection,
        "matched_via": matched_issue.as_ref().map(|_| matched_via),
        "attribution": matched_issue.map(|(issue_id, buyer_id, order_id, version, buyer_name, issued_at, module_title, module_slug)| json!({
            "issue_id": issue_id,
            "buyer_id": buyer_id,
            "buyer_name": buyer_name,
            "order_id": order_id,
            "version": version,
            "issued_at": issued_at,
            "module_title": module_title,
            "module_slug": module_slug,
        })),
    }))
    .into_response())
}
