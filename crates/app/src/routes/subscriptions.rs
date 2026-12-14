//! Author Subscriptions management routes + Seller Pull Introspection API + Buyer self-service cancellation.

use axum::{
    Form, Json,
    extract::{Extension, Path, State},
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
use crate::{error::AppError, services::subscriptions, state::AppState};

#[derive(Deserialize)]
pub struct UpsertPlanForm {
    pub code: String,
    pub title: String,
    pub billing_model: String, // "active_license" | "updates_support"
    pub interval_unit: String, // "monthly" | "quarterly" | "yearly"
    pub price_rub: i64,
    pub support_rub: i64,
    #[serde(default)]
    pub support_schedule: String,
    #[serde(default)]
    pub trial_days: i16,
    #[serde(default = "default_grace")]
    pub grace_days: i16,
    pub enabled: Option<String>,
}

fn default_grace() -> i16 {
    5
}

/// Seller creates or updates a subscription plan for their module.
pub async fn seller_upsert_plan(
    State(state): State<AppState>,
    Path(module_id): Path<Uuid>,
    headers: HeaderMap,
    admin: Option<Extension<AdminSession>>,
    Form(form): Form<UpsertPlanForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let (owner, prefix) = seller_products::actor(&state, &headers, admin).await?;
    let owned: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM modules WHERE id = $1 AND seller_id = $2)")
            .bind(module_id)
            .bind(owner)
            .fetch_one(&state.db)
            .await?;
    if !owned {
        return Err(AppError::NotFound);
    }

    if !matches!(
        form.billing_model.as_str(),
        "active_license" | "updates_support"
    ) || !matches!(
        form.interval_unit.as_str(),
        "monthly" | "quarterly" | "yearly"
    ) || !(100..=100_000_000).contains(&form.price_rub)
    {
        return Err(AppError::BadRequest(
            "Проверьте параметры тарифа подписки (минимум 100 ₽)".into(),
        ));
    }
    let code = form.code.trim().to_ascii_lowercase();
    if !(1..=32).contains(&code.len())
        || !code
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        || form.title.trim().is_empty()
        || form.title.chars().count() > 100
        || form.title.chars().any(char::is_control)
        || !(0..=form.price_rub).contains(&form.support_rub)
        || (form.billing_model == "active_license" && form.support_rub == form.price_rub)
        || !(0..=30).contains(&form.trial_days)
        || !(1..=30).contains(&form.grace_days)
    {
        return Err(AppError::BadRequest("Проверьте код, название, сроки и долю поддержки. Для срочной лицензии часть цены должна относиться к праву использования.".into()));
    }
    let schedule = match (form.support_rub,form.interval_unit.as_str(),form.support_schedule.as_str()) {
        (0,_,_)=>None,
        (_,"monthly",_)=>Some("period"),
        (_,_,v @ ("monthly"|"period"))=>Some(v),
        _=>return Err(AppError::BadRequest("Укажите по договору, когда оказывается поддержка.".into())),
    };
    let saved = sqlx::query(
        "INSERT INTO module_subscription_plans
            (module_id, seller_id, code, title, billing_model, interval_unit, price_kopecks, trial_days, grace_days, enabled,support_kopecks,support_schedule)
         SELECT id, seller_id, $3,$4,$5,$6,$7,$8,$9,$10,$11,$12 FROM modules WHERE id=$1 AND seller_id=$2
         ON CONFLICT (module_id,code) DO UPDATE SET
            support_kopecks=EXCLUDED.support_kopecks,support_schedule=EXCLUDED.support_schedule,
            title = EXCLUDED.title,
            billing_model = EXCLUDED.billing_model,
            interval_unit = EXCLUDED.interval_unit,
            price_kopecks = EXCLUDED.price_kopecks,
            trial_days = EXCLUDED.trial_days,
            grace_days = EXCLUDED.grace_days,
            enabled = EXCLUDED.enabled,
            updated_at = now()
          WHERE module_subscription_plans.seller_id=EXCLUDED.seller_id",
    )
    .bind(module_id)
    .bind(owner)
    .bind(&code)
    .bind(form.title.trim())
    .bind(&form.billing_model)
    .bind(&form.interval_unit)
    .bind(form.price_rub * 100)
    .bind(form.trial_days)
    .bind(form.grace_days)
    .bind(form.enabled.is_some())
    .bind(form.support_rub * 100)
    .bind(schedule)
    .execute(&state.db)
    .await.map_err(|e|{
        if e.as_database_error().and_then(|db|db.constraint())==Some("subscribed_terms") {
            AppError::BadRequest("На тариф уже подписывались. Для новых условий создайте тариф с другим кодом.".into())
        }else{AppError::Database(e)}
    })?;
    if saved.rows_affected() != 1 {
        return Err(AppError::NotFound);
    }
    state.cache.bump_catalog();
    Ok(Redirect::to(&format!("{prefix}/{module_id}/integrations#subscriptions")).into_response())
}

#[derive(Deserialize)]
pub struct BuyerSubStateForm {
    pub action: String,
}

pub async fn buyer_change_state(
    State(state): State<AppState>,
    Path(sub_id): Path<Uuid>,
    headers: HeaderMap,
    Form(form): Form<BuyerSubStateForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let Some(buyer) = customer::current(&state, &headers).await? else {
        return Ok(Redirect::to("/auth/login").into_response());
    };
    let next = match form.action.as_str() {
        "pause" => "paused",
        "cancel" => "canceled",
        _ => return Err(AppError::BadRequest("Некорректное действие".into())),
    };
    subscriptions::set_buyer_subscription_state(&state, sub_id, Some(buyer.id), next)
        .await
        .map_err(|e| AppError::BadRequest(e.to_string()))?;

    Ok(Redirect::to("/account?notice=subscription_updated").into_response())
}

/// Seller Pull Introspection API: `GET /api/v1/seller/subscriptions/{id}`
/// Authenticated via `Authorization: Bearer <seller_api_token>`.
pub async fn api_seller_introspect_subscription(
    State(state): State<AppState>,
    Path(sub_id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let bearer = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or(AppError::Forbidden)?;

    let token_hash = crate::services::auth::token_hash(bearer).ok_or(AppError::Forbidden)?;
    let token_owner: Option<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT seller_id, module_id FROM seller_api_tokens
         WHERE key_hash = $1 AND revoked_at IS NULL AND (expires_at IS NULL OR expires_at > now())",
    )
    .bind(&token_hash)
    .fetch_optional(&state.db)
    .await?;

    let Some((seller_id, module_id)) = token_owner else {
        return Ok((
            StatusCode::UNAUTHORIZED,
            Json(json!({ "ok": false, "error": "invalid_token" })),
        )
            .into_response());
    };

    let row: Option<(
        String,
        String,
        String,
        i64,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
    )> = sqlx::query_as(
        "SELECT s.status, p.code, p.billing_model, s.price_kopecks,
                to_char(s.current_period_end AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"'),
                to_char(s.grace_until AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"'),
                g.main_domain, g.test_domain
         FROM module_subscriptions s
         JOIN module_subscription_plans p ON p.id = s.plan_id
         LEFT JOIN license_grants g ON g.id = s.license_id
         WHERE s.id = $1 AND s.seller_id = $2 AND s.module_id = $3",
    )
    .bind(sub_id)
    .bind(seller_id)
    .bind(module_id)
    .fetch_optional(&state.db)
    .await?;

    let Some((
        status,
        plan_code,
        billing_model,
        price_kopecks,
        period_end,
        grace_until,
        main_domain,
        test_domain,
    )) = row
    else {
        return Ok((
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": "not_found" })),
        )
            .into_response());
    };

    Ok(Json(json!({
        "ok": true,
        "subscription_id": sub_id,
        "module_id": module_id,
        "status": status,
        "plan_code": plan_code,
        "billing_model": billing_model,
        "price_kopecks": price_kopecks,
        "current_period_end": period_end,
        "grace_until": grace_until,
        "domains": { "main": main_domain, "test": test_domain },
    }))
    .into_response())
}
