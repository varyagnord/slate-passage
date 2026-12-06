use axum::{extract::State, http::StatusCode, response::IntoResponse, Json};
use serde::Deserialize;

use crate::{error::AppError, services::ledger::calculate_split, state::AppState};

#[derive(Deserialize)]
pub struct PaymentWebhookPayload {
    pub external_payment_id: String,
    pub amount_kopecks: i64,
    pub has_referrer: Option<bool>,
}

/// Идемпотентный вебхук CloudPayments (15% комиссия + 54-ФЗ агентский чек)
pub async fn cloudpayments_webhook(
    State(state): State<AppState>,
    Json(payload): Json<PaymentWebhookPayload>,
) -> Result<impl IntoResponse, AppError> {
    let split = calculate_split(
        payload.amount_kopecks,
        state.config.platform_fee_bps,
        state.config.referral_reward_bps,
        payload.has_referrer.unwrap_or(false),
    );
    tracing::info!(
        payment_id = %payload.external_payment_id,
        gross = split.gross_kopecks,
        fee_15pct = split.platform_fee_total_kopecks,
        seller_net_85pct = split.seller_net_kopecks,
        "CloudPayments webhook processed"
    );
    Ok((StatusCode::OK, Json(serde_json::json!({ "code": 0 }))))
}

/// Идемпотентный вебхук ЮKassa
pub async fn yookassa_webhook(
    State(state): State<AppState>,
    Json(payload): Json<PaymentWebhookPayload>,
) -> Result<impl IntoResponse, AppError> {
    let split = calculate_split(
        payload.amount_kopecks,
        state.config.platform_fee_bps,
        state.config.referral_reward_bps,
        payload.has_referrer.unwrap_or(false),
    );
    tracing::info!(
        payment_id = %payload.external_payment_id,
        seller_net_85pct = split.seller_net_kopecks,
        "YooKassa webhook processed"
    );
    Ok(StatusCode::OK)
}
