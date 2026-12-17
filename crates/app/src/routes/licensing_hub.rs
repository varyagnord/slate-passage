//! Public Ed25519 License Verification API + Buyer Deferred Domain Binding +
//! Seller Licensing Snippet & Forensic Watermark Leak Inspector routes.

use axum::{
    Form, Json,
    extract::{Extension, Multipart, Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Redirect, Response},
};
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

use super::{
    auth::{AdminSession, require_same_origin},
    customer, seller_products,
};
use crate::{
    error::AppError,
    services::{archive_watermark, licensing_hub},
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

/// Forensic Leak Inspector: seller/admin uploads a suspected leaked `.zip` archive (<= 32 MiB)
/// and receives exact multi-layer watermark attribution (zero PII stored inside the archive itself).
pub async fn seller_inspect_watermark(
    State(state): State<AppState>,
    Path(module_id): Path<Uuid>,
    headers: HeaderMap,
    admin: Option<Extension<AdminSession>>,
    mut multipart: Multipart,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let (owner, _prefix) = seller_products::actor(&state, &headers, admin.clone()).await?;
    let owned: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM modules WHERE id = $1 AND seller_id = $2)")
        .bind(module_id)
        .bind(owner)
        .fetch_one(&state.db)
        .await?;
    if !owned && admin.is_none() {
        return Err(AppError::NotFound);
    }

    let mut filename = String::from("leaked.zip");
    let mut bytes = Vec::new();
    while let Some(field) = multipart.next_field().await.map_err(|_| AppError::BadRequest("Некорректный файл".into()))? {
        if field.name() == Some("archive") {
            if let Some(n) = field.file_name() {
                filename = n.chars().take(120).collect();
            }
            let data = field.bytes().await.map_err(|_| AppError::BadRequest("Ошибка чтения файла".into()))?;
            if data.len() > super::downloads::MAX_UPLOAD || !data.starts_with(b"PK\x03\x04") {
                return Err(AppError::BadRequest("Загрузите ZIP-архив до 32 МиБ".into()));
            }
            bytes = data.to_vec();
            break;
        }
    }
    if bytes.is_empty() {
        return Err(AppError::BadRequest("Прикрепите ZIP-архив в поле archive".into()));
    }

    let mut inspection = archive_watermark::inspect_leaked_zip(&bytes);
    let uploaded_sha: String = {
        use sha2::{Digest, Sha256};
        Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect()
    };

    // 1. Primary exact match via AES-256-GCM decrypted opaque token (Channel 1 / Channel 4)
    let mut matched_via = "opaque_token";
    let mut matched_issue: Option<(Uuid, Uuid, Option<Uuid>, String, String)> =
        if let Some(ref tok) = inspection.detected_token_hex {
            sqlx::query_as(
                "SELECT w.id, w.buyer_id, w.order_id, w.version, u.display_name
                 FROM archive_watermark_issues w
                 JOIN users u ON u.id = w.buyer_id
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
        let candidates: Vec<(Uuid, Uuid, Option<Uuid>, String, String, String)> = sqlx::query_as(
            "SELECT w.id, w.buyer_id, w.order_id, w.version, u.display_name, w.tardos_codeword_hex
             FROM archive_watermark_issues w
             JOIN users u ON u.id = w.buyer_id
             WHERE w.module_id = $1
             ORDER BY w.created_at DESC
             LIMIT 2000",
        )
        .bind(module_id)
        .fetch_all(&state.db)
        .await?;

        let mut best: Option<(u32, (Uuid, Uuid, Option<Uuid>, String, String))> = None;
        for (id, buyer_id, order_id, ver, name, cw_hex) in candidates {
            if let Ok(issue_bits) = u64::from_str_radix(&cw_hex, 16) {
                let dist = (cand_bits ^ issue_bits).count_ones();
                if dist <= 12 && best.as_ref().is_none_or(|(d, _)| dist < *d) {
                    best = Some((dist, (id, buyer_id, order_id, ver, name)));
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
            (module_id, checked_by_user_id, uploaded_filename, uploaded_sha256,
             matched_issue_id, matched_channels, confidence_pct)
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(module_id)
    .bind(owner)
    .bind(&filename)
    .bind(&uploaded_sha)
    .bind(matched_issue.as_ref().map(|m| m.0))
    .bind(&inspection.matched_channels)
    .bind(inspection.confidence_pct)
    .execute(&state.db)
    .await;

    Ok(Json(json!({
        "inspection": inspection,
        "matched_via": matched_issue.as_ref().map(|_| matched_via),
        "attribution": matched_issue.map(|(issue_id, buyer_id, order_id, version, buyer_name)| json!({
            "issue_id": issue_id,
            "buyer_id": buyer_id,
            "buyer_name": buyer_name,
            "order_id": order_id,
            "version": version,
        })),
    }))
    .into_response())
}
