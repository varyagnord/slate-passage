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
    let schedule = match (
        form.support_rub,
        form.interval_unit.as_str(),
        form.support_schedule.as_str(),
    ) {
        (0, _, _) => None,
        (_, "monthly", _) => Some("period"),
        (_, _, v @ ("monthly" | "period")) => Some(v),
        _ => {
            return Err(AppError::BadRequest(
                "Укажите по договору, когда оказывается поддержка.".into(),
            ));
        }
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

/// Replace a module's offered durations atomically, retaining retired variants for audit.
pub async fn support_variants(
    State(state): State<AppState>,
    Path(module_id): Path<Uuid>,
    headers: HeaderMap,
    admin: Option<Extension<AdminSession>>,
    Form(fields): Form<std::collections::HashMap<String, String>>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let (owner, prefix) = seller_products::actor(&state, &headers, admin).await?;
    let field = |key: &str| fields.get(key).map(|s| s.trim()).unwrap_or_default();
    let code = field("service").to_ascii_lowercase();
    let title = field("title");
    let scope = field("scope");
    if !(1..=24).contains(&code.len())
        || !code
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        || !(2..=100).contains(&title.chars().count())
        || title.chars().any(char::is_control)
        || !(10..=600).contains(&scope.chars().count())
    {
        return Err(AppError::BadRequest(
            "Проверьте код, название и описание поддержки.".into(),
        ));
    }
    let mut prices: Vec<(i64, i64)> = Vec::new();
    for months in 1..=12 {
        let v = field(&format!("price_{months}"));
        if v.is_empty() && months > 1 {
            continue;
        }
        let price = v
            .parse::<i64>()
            .ok()
            .filter(|n| (100..=100_000_000).contains(n))
            .ok_or_else(|| AppError::BadRequest("Укажите цену в целых рублях от 100 ₽.".into()))?;
        if let Some(&(_, last_price)) = prices.last()
            && (price < last_price || price > prices[0].1 * months)
        {
            return Err(AppError::BadRequest("Длинный период не должен стоить меньше короткого в сумме или дороже базовой помесячной оплаты.".into()));
        }
        prices.push((months, price));
    }
    let mut tx = state.db.begin().await?;
    sqlx::query_scalar::<_, Uuid>("SELECT id FROM modules WHERE id=$1 AND seller_id=$2 FOR UPDATE")
        .bind(module_id)
        .bind(owner)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(AppError::NotFound)?;
    let active = field("enabled") == "yes";
    let exists:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM module_subscription_plans WHERE module_id=$1 AND service_code=$2)")
        .bind(module_id).bind(&code).fetch_one(&mut *tx).await?;
    if exists && field("replace") != "yes" {
        return Err(AppError::BadRequest(
            "Этот код занят. Для замены всех сроков подтвердите изменение или выберите новый код."
                .into(),
        ));
    }
    let months: Vec<i32> = prices.iter().map(|(n, _)| *n as i32).collect();
    sqlx::query(
        "UPDATE module_subscription_plans p SET enabled=false,updated_at=now()
      WHERE module_id=$1 AND seller_id=$2 AND service_code=$3 AND enabled
      AND (NOT $4 OR NOT (billing_months(interval_unit)=ANY($5)))
      AND NOT EXISTS(SELECT FROM module_subscriptions s WHERE s.plan_id=p.id AND s.auto_renew)",
    )
    .bind(module_id)
    .bind(owner)
    .bind(&code)
    .bind(active)
    .bind(&months)
    .execute(&mut *tx)
    .await?;
    if sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM module_subscription_plans WHERE module_id=$1 AND service_code=$2 AND enabled AND (NOT $3 OR NOT (billing_months(interval_unit)=ANY($4))))")
        .bind(module_id).bind(&code).bind(active).bind(&months).fetch_one(&mut *tx).await? {
        return Err(AppError::BadRequest("Есть продления на прежних условиях. Создайте новый код услуги.".into()))
    }
    for (n, rub) in prices {
        let unit = match n {
            1 => "monthly".into(),
            3 => "quarterly".into(),
            12 => "yearly".into(),
            _ => format!("m{n}"),
        };
        let result=sqlx::query("INSERT INTO module_subscription_plans(module_id,seller_id,code,title,billing_model,interval_unit,price_kopecks,support_kopecks,support_schedule,enabled,service_code,service_scope)
        VALUES($1,$2,$3,$4,'support',$5,$6,$6,'monthly',$7,$8,$9)
        ON CONFLICT(module_id,code) DO UPDATE SET title=EXCLUDED.title,price_kopecks=EXCLUDED.price_kopecks,
        support_kopecks=EXCLUDED.support_kopecks,enabled=EXCLUDED.enabled,service_scope=EXCLUDED.service_scope,updated_at=now()
        WHERE module_subscription_plans.seller_id=EXCLUDED.seller_id AND module_subscription_plans.service_code=EXCLUDED.service_code")
        .bind(module_id).bind(owner).bind(format!("{code}:{n}")).bind(title).bind(unit).bind(rub*100).bind(active).bind(&code).bind(scope)
        .execute(&mut *tx).await.map_err(|e|if e.as_database_error().and_then(|d|d.constraint())==Some("subscribed_terms"){
            AppError::BadRequest("Условия уже приняты покупателем. Используйте новый код услуги.".into())
        }else{AppError::Database(e)})?;
        if result.rows_affected() != 1 {
            return Err(AppError::NotFound);
        }
    }
    tx.commit().await?;
    state.cache.bump_catalog();
    Ok(Redirect::to(&format!("{prefix}/{module_id}/integrations#subscriptions")).into_response())
}

pub async fn stages(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    Extension(crate::i18n::ActiveLang(lang)): Extension<crate::i18n::ActiveLang>,
) -> Result<Response, AppError> {
    if admin.user_id != super::admin_access::OWNER {
        return Err(AppError::Forbidden);
    }
    let rows=sqlx::query_as::<_,(String,String,i32,String,i64,String,bool)>(
        "SELECT r.invoice_id::text,r.title,r.installment,to_char(r.due_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI'),r.offset_kopecks,
        CASE WHEN r.ready_for_review THEN 'К сверке перед выплатой'
         WHEN r.state='pending' THEN 'Зачёт ожидает кассу'
         WHEN r.state='awaiting_service' AND r.due_at>now() THEN 'Этап ещё идёт'
         WHEN r.state='awaiting_service' AND eligible THEN 'Нужно подтверждение'
         ELSE 'Требуется сверка' END,eligible
        FROM support_stage_review r JOIN subscription_invoices i ON i.id=r.invoice_id
        CROSS JOIN LATERAL (SELECT r.state='awaiting_service' AND r.due_at<=now() AND i.status='paid'
           AND EXISTS(SELECT FROM subscription_receipt_jobs b WHERE b.invoice_id=i.id AND b.kind='income' AND b.state='issued')
           AND NOT EXISTS(SELECT FROM subscription_receipt_jobs b WHERE b.invoice_id=i.id AND
             ((b.kind='refund' AND b.state<>'voided') OR b.state='reconcile')) AS eligible) v
        WHERE r.state<>'voided' ORDER BY eligible DESC,r.due_at,r.invoice_id LIMIT 100")
        .fetch_all(&state.db).await?;
    let stages = rows
        .into_iter()
        .map(|(id, title, n, due, value, label, allowed)| {
            (
                id,
                title,
                n,
                due,
                miropencart_templates::Kopecks(value),
                label,
                allowed,
            )
        })
        .collect();
    Ok(super::visitor::no_store(crate::error::HtmlTemplate(
        miropencart_templates::SupportStages { lang, stages },
    )))
}

#[derive(Deserialize)]
pub struct Confirmation {
    invoice: Uuid,
    part: i32,
    evidence: String,
}

pub async fn attest(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    headers: HeaderMap,
    Form(form): Form<Confirmation>,
) -> Result<Redirect, AppError> {
    require_same_origin(&state, &headers)?;
    let mut tx = super::admin_access::management(&state, admin).await?;
    let locked = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM subscription_invoices WHERE id=$1 AND status='paid' FOR UPDATE",
    )
    .bind(form.invoice)
    .fetch_optional(&mut *tx)
    .await?;
    let problem = || {
        AppError::BadRequest("Этап недоступен. Проверьте оплату, чеки, срок и номер отчёта.".into())
    };
    if locked.is_none() || form.evidence.chars().any(char::is_control) ||
        sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM subscription_receipt_jobs WHERE invoice_id=$1 AND state='reconcile')")
        .bind(form.invoice).fetch_one(&mut *tx).await? {return Err(problem())}
    sqlx::query("SELECT attest_service($1,$2,$3)")
        .bind(form.invoice)
        .bind(form.part)
        .bind(form.evidence.trim())
        .execute(&mut *tx)
        .await
        .map_err(|e| {
            if e.as_database_error().and_then(|d| d.code()).as_deref() == Some("23514") {
                problem()
            } else {
                AppError::Database(e)
            }
        })?;
    sqlx::query("UPDATE subscription_receipt_jobs SET attested_by=$3 WHERE invoice_id=$1 AND kind='support_offset' AND installment=$2")
       .bind(form.invoice).bind(form.part).bind(admin.user_id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Redirect::to("/admin/payments/support"))
}
