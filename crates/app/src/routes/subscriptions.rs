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
    #[serde(default)]
    pub description: String,
    pub recommended: Option<String>,
    pub enabled: Option<String>,
}

fn default_grace() -> i16 {
    5
}

#[derive(Deserialize)]
pub(super) struct AccessTerms {
    update_months: i16,
    support_months: i16,
}

pub(super) async fn save_access(
    State(state): State<AppState>,
    Path(module_id): Path<Uuid>,
    headers: HeaderMap,
    admin: Option<Extension<AdminSession>>,
    Form(form): Form<AccessTerms>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let (owner, prefix) = seller_products::actor(&state, &headers, admin).await?;
    if !(0..=120).contains(&form.update_months) || !(0..=120).contains(&form.support_months) {
        return Err(AppError::BadRequest(
            "Укажите срок от 0 до 120 месяцев.".into(),
        ));
    }
    let changed = sqlx::query(
        "UPDATE modules SET update_months=nullif($3,0::smallint),
        support_months=$4,updated_at=now() WHERE id=$1 AND seller_id=$2 AND NOT is_free",
    )
    .bind(module_id)
    .bind(owner)
    .bind(form.update_months)
    .bind(form.support_months)
    .execute(&state.db)
    .await?;
    if changed.rows_affected() != 1 {
        return Err(AppError::NotFound);
    }
    state.cache.bump_catalog();
    Ok(Redirect::to(&format!(
        "{prefix}/{module_id}/integrations?saved=terms#access"
    ))
    .into_response())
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
        || form.support_rub == form.price_rub
        || form.trial_days != 0
        || !(1..=30).contains(&form.grace_days)
    {
        return Err(AppError::BadRequest("Проверьте код, название, сроки и долю поддержки. Для продажи только поддержки выберите отдельную услугу.".into()));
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
            (module_id, seller_id, code, title, billing_model, interval_unit, price_kopecks, trial_days, grace_days, enabled,support_kopecks,support_schedule,description,recommended)
         SELECT id, seller_id, $3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14 FROM modules WHERE id=$1 AND seller_id=$2
         ON CONFLICT (module_id,code) DO UPDATE SET
            support_kopecks=EXCLUDED.support_kopecks,support_schedule=EXCLUDED.support_schedule,
            title = EXCLUDED.title,
            billing_model = EXCLUDED.billing_model,
            interval_unit = EXCLUDED.interval_unit,
            price_kopecks = EXCLUDED.price_kopecks,
            trial_days = EXCLUDED.trial_days,
            grace_days = EXCLUDED.grace_days,
            enabled = EXCLUDED.enabled,
            description = EXCLUDED.description,
            recommended = EXCLUDED.recommended,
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
    .bind(form.description.trim().chars().take(400).collect::<String>())
    .bind(form.recommended.is_some())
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
    let notice = match form.action.as_str() {
        "pause" => {
            subscriptions::set_buyer_subscription_state(&state, sub_id, Some(buyer.id), "paused")
                .await
                .map_err(|e| AppError::BadRequest(e.to_string()))?;
            "subscription_paused"
        }
        "cancel" => {
            subscriptions::set_buyer_subscription_state(&state, sub_id, Some(buyer.id), "canceled")
                .await
                .map_err(|e| AppError::BadRequest(e.to_string()))?;
            "subscription_canceled"
        }
        "resume" => {
            let ok = subscriptions::resume_buyer_subscription(&state, sub_id, buyer.id)
                .await
                .map_err(|e| AppError::BadRequest(e.to_string()))?;
            if ok { "subscription_resumed" } else { "subscription_expired" }
        }
        "disable_auto_renew" => {
            subscriptions::disable_buyer_auto_renew(&state, sub_id, buyer.id)
                .await
                .map_err(|e| AppError::BadRequest(e.to_string()))?;
            "subscription_auto_off"
        }
        _ => return Err(AppError::BadRequest("Некорректное действие".into())),
    };

    Ok(Redirect::to(&format!("/account?notice={notice}#subscriptions")).into_response())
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


/// Seller quick toggle to publish or hide a subscription plan without re-filling terms.
pub async fn seller_toggle_plan(
    State(state): State<AppState>,
    Path((module_id, plan_id)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
    admin: Option<Extension<AdminSession>>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let (owner, prefix) = seller_products::actor(&state, &headers, admin).await?;
    let updated = sqlx::query(
        "UPDATE module_subscription_plans
         SET enabled = NOT enabled, updated_at = now()
         WHERE id = $1 AND module_id = $2 AND seller_id = $3",
    )
    .bind(plan_id)
    .bind(module_id)
    .bind(owner)
    .execute(&state.db)
    .await?;
    if updated.rows_affected() != 1 {
        return Err(AppError::NotFound);
    }
    state.cache.bump_catalog();
    Ok(Redirect::to(&format!("{prefix}/{module_id}/integrations#subscriptions")).into_response())
}

#[derive(Deserialize)]
pub struct CheckoutQuery {
    #[serde(default)]
    pub error: String,
}

/// Storefront subscription checkout page (`GET /subscriptions/checkout/{plan_id}`).
pub async fn checkout_page(
    State(state): State<AppState>,
    Extension(crate::i18n::ActiveLang(lang)): Extension<crate::i18n::ActiveLang>,
    Path(plan_id): Path<Uuid>,
    axum::extract::Query(query): axum::extract::Query<CheckoutQuery>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let Some(buyer) = customer::current(&state, &headers).await? else {
        let next = format!("/subscriptions/checkout/{plan_id}");
        let encoded = urlencoding_encode(&next);
        return Ok(Redirect::to(&format!("/auth/login?next={encoded}")).into_response());
    };
    let row: Option<(
        Uuid, String, String, String, String, String, String, i64, i64,
        Option<String>, String, String, i16, i16, String,
    )> = sqlx::query_as(
        "SELECT p.id, m.slug, m.title, coalesce(nullif(u.display_name, ''), 'Автор'),
                p.title, p.billing_model, p.interval_unit, p.price_kopecks,
                coalesce(p.support_kopecks, 0), p.support_schedule,
                coalesce(p.service_scope, ''), p.description, p.trial_days, p.grace_days, extract(epoch from p.updated_at)::text
         FROM module_subscription_plans p
         JOIN modules m ON m.id = p.module_id
         JOIN users u ON u.id = p.seller_id
         WHERE p.id = $1 AND p.enabled = TRUE AND m.status = 'published' AND p.seller_id=m.seller_id",
    )
    .bind(plan_id)
    .fetch_optional(&state.db)
    .await?;
    let Some((
        pid,
        slug,
        module_title,
        author_name,
        plan_title,
        model,
        unit,
        price_k,
        support_k,
        support_sched,
        scope,
        desc,
        trial_days,
        grace_days,
        tariff_revision,
    )) = row
    else {
        return Err(AppError::NotFound);
    };

    use crate::services::subscription_billing as sb;
    let update_offer = model!="updates_support" || (price_k>support_k && sqlx::query_scalar::<_,bool>(
        "SELECT EXISTS(SELECT FROM module_subscription_plans p
         JOIN LATERAL purchase_access(p.module_id,$2) a ON true WHERE p.id=$1 AND a.updates_until<=now())")
        .bind(pid).bind(buyer.id).fetch_one(&state.db).await?);
    let rights_k = (price_k - support_k).max(0);
    let sched_label = match (support_k, support_sched.as_deref()) {
        (0, _) => "Без предоплаты поддержки",
        (_, Some("monthly")) => "Поддержка по месяцам — чек зачёта после каждого этапа",
        (_, Some("period")) => "Единая услуга за период — чек зачёта по окончании этапа",
        _ => "Уточняется по договору",
    };
    let policy = sb::load_policy(&state.db).await;
    let storefront_ok = policy.storefront_enabled() && sb::acquiring_ready(&state);
    let err_msg = if !policy.storefront_enabled() {
        "Оформление новых подписок временно приостановлено администрацией площадки.".to_owned()
    } else {
        match query.error.as_str() {
            "email" => "Укажите корректный email для получения электронного чека 54-ФЗ.".to_owned(),
            "consent" => "Подтвердите согласие с офертой и условиями подписки.".to_owned(),
            "unavailable" => {
                "Оформление подписок временно недоступно: эквайринг ещё не подключён.".to_owned()
            }
            "disabled" => {
                "Оформление новых подписок временно приостановлено администрацией площадки."
                    .to_owned()
            }
            "seller_limit" => {
                "Оформление временно приостановлено проверкой продавца. Попробуйте позже."
                    .to_owned()
            }
            _ => String::new(),
        }
    };

    Ok(super::visitor::no_store(crate::error::HtmlTemplate(
        miropencart_templates::SubscriptionCheckoutTemplate {
            lang,update_offer,tariff_revision,
            licenses:sqlx::query_as::<_,(Uuid,String)>("SELECT g.id,coalesce(nullif(g.main_domain,''),'Без домена')||' · '||g.license_key_masked FROM license_grants g JOIN module_subscription_plans p ON p.module_id=g.module_id WHERE p.id=$1 AND g.buyer_id=$2 AND g.status='active' AND g.subscription_id IS NULL AND NOT EXISTS(SELECT FROM module_subscriptions s WHERE s.license_id=g.id AND s.status NOT IN ('expired','canceled')) ORDER BY g.main_domain,g.id").bind(pid).bind(buyer.id).fetch_all(&state.db).await?.into_iter().map(|(id,label)|(id.to_string(),label)).collect(),
            plan_id: pid.to_string(),
            module_slug: slug,
            module_title,
            author_name,
            plan_title,
            billing_model: model.clone(),
            model_label: if model=="updates_support" && support_k==0 {"Только обновления"} else {sb::model_label_ru(&model)},
            interval_label: sb::interval_label_ru(&unit),
            interval_short: sb::interval_short_ru(&unit),
            price: miropencart_templates::Kopecks(price_k),
            rights_price: miropencart_templates::Kopecks(rights_k),
            support_price: miropencart_templates::Kopecks(support_k),
            support_schedule_label: sched_label,
            service_scope: scope,
            description: desc,
            trial_days,
            grace_days,
            buyer_email: buyer.email.unwrap_or_default(),
            acquiring_ready: storefront_ok && update_offer,
            autopay_ready: policy.autopay_allowed(),
            is_test: state.config.cloudpayments_mode == "test",
            error: err_msg,
        },
    ))
    .into_response())
}

#[derive(Deserialize)]
pub struct CheckoutSubmitForm {
    pub tariff_revision: String,
    pub license_id: Option<Uuid>,
    pub email: String,
    pub accept_terms: Option<String>,
    pub enable_auto_renew: Option<String>,
}

/// Create pending subscription + initial invoice with exact 54-FZ receipt lines and redirect to payment.
pub async fn checkout_submit(
    State(state): State<AppState>,
    Path(plan_id): Path<Uuid>,
    headers: HeaderMap,
    Form(form): Form<CheckoutSubmitForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let Some(buyer) = customer::current(&state, &headers).await? else {
        return Ok(Redirect::to("/auth/login").into_response());
    };
    let email = form.email.trim().to_ascii_lowercase();
    if email.len() < 5
        || email.len() > 254
        || !email.contains('@')
        || email.chars().any(char::is_control)
    {
        return Ok(
            Redirect::to(&format!("/subscriptions/checkout/{plan_id}?error=email")).into_response(),
        );
    }
    if form.accept_terms.as_deref() != Some("1") {
        return Ok(
            Redirect::to(&format!("/subscriptions/checkout/{plan_id}?error=consent"))
                .into_response(),
        );
    }

    use crate::services::subscription_billing as sb;
    let policy = sb::load_policy(&state.db).await;
    if !policy.storefront_enabled() {
        return Ok(
            Redirect::to(&format!("/subscriptions/checkout/{plan_id}?error=disabled"))
                .into_response(),
        );
    }
    if !sb::acquiring_ready(&state) {
        return Ok(Redirect::to(&format!(
            "/subscriptions/checkout/{plan_id}?error=unavailable"
        ))
        .into_response());
    }
    let auto_renew_req = form.enable_auto_renew.as_deref() == Some("1") && policy.autopay_allowed();
    let is_test = state.config.cloudpayments_mode == "test";

    let mut tx = state.db.begin().await?;
    let fiscal_source = super::mspos::mode(&mut tx, &state).await?;
    let plan: Option<(Uuid, Uuid, String, String, String, String, i64, i64, Option<String>)> =
        sqlx::query_as(
            "SELECT p.module_id, p.seller_id, m.title, p.title, p.billing_model,
                    p.interval_unit, p.price_kopecks, coalesce(p.support_kopecks, 0), p.support_schedule
             FROM module_subscription_plans p
             JOIN modules m ON m.id = p.module_id
             WHERE p.id = $1 AND p.enabled = TRUE AND m.status = 'published' AND p.seller_id=m.seller_id FOR SHARE OF p,m",
        )
        .bind(plan_id)
        .fetch_optional(&mut *tx)
        .await?;
    let Some((
        module_id,
        seller_id,
        module_title,
        plan_title,
        model,
        unit,
        price_k,
        support_k,
        support_sched,
    )) = plan
    else {
        return Err(AppError::NotFound);
    };
    if support_k > 0 && support_sched.is_none() {
        return Err(AppError::BadRequest(
            "Тариф ещё не готов: не задан график оказания поддержки.".into(),
        ));
    }

    // Renewal rights belong to the purchase, including for externally licensed modules.
    // Lock the purchase first, then re-read the ledger with a new READ COMMITTED snapshot.
    let initial_order = if model == "updates_support" {
        let item = sqlx::query_scalar::<_, Uuid>(
            "SELECT i.id FROM purchase_access($1,$2) a
            JOIN order_items i ON i.id=a.item FOR UPDATE OF i",
        )
        .bind(module_id)
        .bind(buyer.id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(AppError::Forbidden)?;
        let order=sqlx::query_scalar::<_,Uuid>("SELECT a.order_id FROM purchase_access($1,$2) a
            WHERE a.item=$3 AND a.updates_until<=now() AND NOT EXISTS (
              SELECT FROM module_subscriptions s JOIN module_subscription_plans t ON t.id=s.plan_id
              JOIN subscription_invoices v ON v.subscription_id=s.id
              WHERE s.module_id=$1 AND s.buyer_id=$2 AND t.billing_model='updates_support'
                AND v.is_test=$4 AND v.voided_at IS NULL AND ((v.status='pending' AND (v.expires_at IS NULL OR v.expires_at>now()))
                  OR (v.status='paid' AND v.period_end>now())))")
            .bind(module_id).bind(buyer.id).bind(item).bind(is_test).fetch_optional(&mut *tx).await?;
        if order.is_none() || price_k <= support_k {
            return Err(AppError::BadRequest("Проверьте доступ к обновлениям и счета в личном кабинете. Повторный платёж не создан.".into()));
        }
        order
    } else {
        None
    };
    let license_id = if model != "active_license" {
        None
    } else {
        let id = form
            .license_id
            .ok_or_else(|| AppError::BadRequest("Выберите лицензию магазина".into()))?;
        let valid=sqlx::query_scalar::<_,Uuid>("SELECT id FROM license_grants WHERE id=$1 AND buyer_id=$2 AND module_id=$3 AND status='active' AND subscription_id IS NULL AND NOT EXISTS(SELECT FROM module_subscriptions s WHERE s.license_id=license_grants.id AND s.status NOT IN ('expired','canceled')) FOR UPDATE").bind(id).bind(buyer.id).bind(module_id).fetch_optional(&mut *tx).await?;
        if valid.is_none() {
            return Err(AppError::Forbidden);
        }
        valid
    };
    if sqlx::query_scalar::<_,bool>("SELECT trial_days>0 FROM module_subscription_plans WHERE id=$1 AND extract(epoch from updated_at)::text=$2").bind(plan_id).bind(&form.tariff_revision).fetch_optional(&mut *tx).await?.unwrap_or(true) {
        return Err(AppError::BadRequest("Тариф изменился или недоступен. Обновите страницу. Деньги не списаны.".into()))
    }
    let months = sb::interval_months(&unit);
    let sub_id: Uuid = sqlx::query_scalar(
        "INSERT INTO module_subscriptions
           (plan_id, module_id, seller_id, buyer_id, license_id, initial_order_id, status, auto_renew,
            payment_provider, price_kopecks, current_period_start, current_period_end)
         VALUES ($1, $2, $3, $4, $5, $8, 'pending_payment', FALSE, 'cloudpayments',
                 $6, now(), now() + make_interval(months => $7))
         RETURNING id",
    )
    .bind(plan_id)
    .bind(module_id)
    .bind(seller_id)
    .bind(buyer.id)
    .bind(license_id)
    .bind(price_k)
    .bind(months)
    .bind(initial_order)
    .fetch_one(&mut *tx)
    .await?;

    let label_title = if model == "support" {
        &plan_title
    } else {
        &module_title
    };
    let receipt_lines: serde_json::Value = sqlx::query_scalar(
        "SELECT subscription_lines($1, $2, $3, $4, now(), now() + make_interval(months => $5))",
    )
    .bind(label_title)
    .bind(&model)
    .bind(price_k)
    .bind(support_k)
    .bind(months)
    .fetch_one(&mut *tx)
    .await?;

    let receipt_payload = sb::build_customer_receipt(
        &mut tx,
        seller_id,
        &module_title,
        &model,
        price_k,
        support_k,
        &email,
        &receipt_lines,
        &fiscal_source,
        is_test,
    )
    .await
    .map_err(|e| AppError::BadRequest(e.to_string()))?;

    let invoice_opt: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO subscription_invoices
           (subscription_id, cycle_number, kind, amount_kopecks, provider,
            period_start, period_end, receipt_lines, buyer_email, fiscal_source,
            is_test, terminal_public_id, expires_at, auto_renew_requested, receipt_payload)
         SELECT $1, 1, 'initial', $2, 'cloudpayments',
                now(), now() + make_interval(months => $3), $4, $5, $6,
                $7, $8, now() + interval '24 hours', $9, $10
         RETURNING id",
    )
    .bind(sub_id)
    .bind(price_k)
    .bind(months)
    .bind(&receipt_lines)
    .bind(&email)
    .bind(&fiscal_source)
    .bind(is_test)
    .bind(&state.config.cloudpayments_public_id)
    .bind(auto_renew_req)
    .bind(&receipt_payload)
    .fetch_optional(&mut *tx)
    .await?;

    let Some(invoice_id) = invoice_opt else {
        // Trigger `reserve_subscription_capacity` returned NULL (commerce_allowed failed).
        tx.rollback().await?;
        return Ok(Redirect::to(&format!(
            "/subscriptions/checkout/{plan_id}?error=seller_limit"
        ))
        .into_response());
    };
    tx.commit().await?;

    // Try generating CloudPayments payment URL right away; fallback gracefully to invoice page.
    let pay_title = format!("Подписка «{plan_title}» — {module_title}");
    if let Ok((order_id, pay_url)) = sb::create_payment_url(
        &state,
        invoice_id,
        buyer.id,
        &email,
        &pay_title,
        price_k,
        &receipt_payload,
        &fiscal_source,
    )
    .await
    {
        let _ = sqlx::query(
            "UPDATE subscription_invoices SET payment_url = $2, provider_order_id = $3 WHERE id = $1",
        )
        .bind(invoice_id)
        .bind(&pay_url)
        .bind(&order_id)
        .execute(&state.db)
        .await;
        return Ok(Redirect::to(&pay_url).into_response());
    }

    Ok(Redirect::to(&format!(
        "/subscriptions/invoices/{invoice_id}?payment=unavailable"
    ))
    .into_response())
}

/// Minimal RFC3986 percent-encoding for login redirect target.
fn urlencoding_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 2);
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Buyer-initiated manual renewal (`POST /account/subscriptions/{id}/renew`).
/// Works for active, past_due, paused, canceled or expired subscriptions.
pub async fn buyer_manual_renew(
    State(state): State<AppState>,
    Path(sub_id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let Some(buyer) = customer::current(&state, &headers).await? else {
        return Ok(Redirect::to("/auth/login").into_response());
    };
    use crate::services::subscription_billing as sb;
    if !sb::load_policy(&state.db).await.storefront_enabled() || !sb::acquiring_ready(&state) {
        return Ok(Redirect::to("/account?notice=subscription_pay_unavailable#subscriptions").into_response());
    }
    let email = buyer.email.clone().unwrap_or_default();
    let is_test = state.config.cloudpayments_mode == "test";


    let mut tx = state.db.begin().await?;
    let fiscal_source=super::mspos::mode(&mut tx,&state).await?;
    let sub: Option<(Uuid, String, String, String, String, i64, i64, i32)> = sqlx::query_as(
        "SELECT s.seller_id, m.title, p.title, p.billing_model, p.interval_unit,
                p.price_kopecks, coalesce(p.support_kopecks, 0),
                (SELECT coalesce(max(cycle_number), 0) + 1 FROM subscription_invoices WHERE subscription_id = s.id)
         FROM module_subscriptions s
         JOIN module_subscription_plans p ON p.id = s.plan_id
         JOIN modules m ON m.id = s.module_id
         WHERE s.id = $1 AND s.buyer_id = $2 AND p.enabled AND p.seller_id=s.seller_id AND p.module_id=s.module_id AND s.status<>'pending_payment'
           AND m.seller_id=s.seller_id AND (p.billing_model<>'updates_support' OR EXISTS (
             SELECT FROM purchase_access(s.module_id,s.buyer_id) a WHERE a.order_id=s.initial_order_id
             AND NOT EXISTS (SELECT FROM module_subscriptions other JOIN module_subscription_plans t ON t.id=other.plan_id
               JOIN subscription_invoices v ON v.subscription_id=other.id
               WHERE other.id<>s.id AND other.module_id=s.module_id AND other.buyer_id=s.buyer_id AND t.billing_model='updates_support'
               AND v.voided_at IS NULL AND NOT v.is_test AND ((v.status='paid' AND v.period_end>now())
                 OR (v.status='pending' AND (v.expires_at IS NULL OR v.expires_at>now()))))))
         FOR UPDATE OF s",
    )
    .bind(sub_id)
    .bind(buyer.id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((seller_id, module_title, plan_title, model, unit, price_k, support_k, next_cycle)) = sub else {
        return Err(AppError::NotFound);
    };

    // Void expired unpaid invoices so retries for the same period never collide on renewal_period_once.
    sqlx::query(
        "UPDATE subscription_invoices
         SET voided_at = now(), last_error = 'Срок оплаты счёта истёк'
         WHERE subscription_id = $1 AND status = 'pending' AND voided_at IS NULL
           AND expires_at IS NOT NULL AND expires_at <= clock_timestamp()",
    )
    .bind(sub_id)
    .execute(&mut *tx)
    .await?;
    // Reuse an unexpired pending manual invoice if one already exists.
    let existing: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM subscription_invoices
         WHERE subscription_id = $1 AND status = 'pending' AND voided_at IS NULL
           AND (expires_at IS NULL OR expires_at > clock_timestamp())
         ORDER BY created_at DESC LIMIT 1",
    )
    .bind(sub_id)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(inv_id) = existing {
        tx.commit().await?;
        return Ok(Redirect::to(&format!("/subscriptions/invoices/{inv_id}")).into_response());
    }

    let months = sb::interval_months(&unit);
    let label_title = if model == "support" { &plan_title } else { &module_title };
    let receipt_lines: serde_json::Value = sqlx::query_scalar(
        "SELECT subscription_lines($1, $2, $3, $4,
                  GREATEST(s.current_period_end, now()),
                  GREATEST(s.current_period_end, now()) + make_interval(months => $5))
         FROM module_subscriptions s WHERE s.id = $6",
    )
    .bind(label_title)
    .bind(&model)
    .bind(price_k)
    .bind(support_k)
    .bind(months)
    .bind(sub_id)
    .fetch_one(&mut *tx)
    .await?;

    let receipt_payload = sb::build_customer_receipt(
        &mut tx,
        seller_id,
        &module_title,
        &model,
        price_k,
        support_k,
        &email,
        &receipt_lines,
        &fiscal_source,
        is_test,
    )
    .await
    .map_err(|e| AppError::BadRequest(e.to_string()))?;

    let inv_opt: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO subscription_invoices
           (subscription_id, cycle_number, kind, amount_kopecks, provider,
            period_start, period_end, receipt_lines, buyer_email, fiscal_source,
            is_test, terminal_public_id, expires_at, auto_renew_requested, receipt_payload)
         SELECT s.id, $2, 'manual_renewal', $3, 'cloudpayments',
                GREATEST(s.current_period_end, now()),
                GREATEST(s.current_period_end, now()) + make_interval(months => $4),
                $5, $6, $7, $8, $9, now() + interval '24 hours', FALSE, $10
         FROM module_subscriptions s WHERE s.id = $1
         ON CONFLICT (subscription_id, period_start) WHERE status IN ('pending','paid') AND voided_at IS NULL DO NOTHING
         RETURNING id",
    )
    .bind(sub_id)
    .bind(next_cycle)
    .bind(price_k)
    .bind(months)
    .bind(&receipt_lines)
    .bind(&email)
    .bind(&fiscal_source)
    .bind(is_test)
    .bind(&state.config.cloudpayments_public_id)
    .bind(&receipt_payload)
    .fetch_optional(&mut *tx)
    .await?;

    let Some(invoice_id) = inv_opt else {
        tx.rollback().await?;
        return Err(AppError::BadRequest("Не удалось создать счёт на продление. Проверьте статус продавца.".into()));
    };
    tx.commit().await?;
    Ok(Redirect::to(&format!("/subscriptions/invoices/{invoice_id}")).into_response())
}

#[derive(Deserialize)]
pub struct InvoiceQuery {
    #[serde(default)]
    pub payment: String,
}

/// Buyer subscription invoice & 54-FZ receipt page (`GET /subscriptions/invoices/{invoice_id}`).
pub async fn invoice_page(
    State(state): State<AppState>,
    Extension(crate::i18n::ActiveLang(lang)): Extension<crate::i18n::ActiveLang>,
    Path(invoice_id): Path<Uuid>,
    axum::extract::Query(query): axum::extract::Query<InvoiceQuery>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let Some(buyer) = customer::current(&state, &headers).await? else {
        return Ok(Redirect::to("/auth/login").into_response());
    };
    use crate::services::subscription_billing as sb;
    let row = sqlx::query(
        "SELECT i.subscription_id, m.slug, m.title, p.title, i.kind, i.status, i.amount_kopecks,
                to_char(i.period_start AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY'),
                to_char((i.period_end - interval '1 microsecond') AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY'),
                i.buyer_email, i.auto_renew_requested, i.is_test,
                (i.kind<>'renewal' AND i.status = 'pending' AND i.voided_at IS NULL AND (i.expires_at IS NULL OR i.expires_at > clock_timestamp())),
                i.last_error, i.fiscal_receipt_status,
                i.fiscal_receipt_url, i.fiscal_number, i.fiscal_document_number, i.fiscal_sign,
                i.receipt_lines
         FROM subscription_invoices i
         JOIN module_subscriptions s ON s.id = i.subscription_id
         JOIN module_subscription_plans p ON p.id = s.plan_id
         JOIN modules m ON m.id = s.module_id
         WHERE i.id = $1 AND s.buyer_id = $2",
    )
    .bind(invoice_id)
    .bind(buyer.id)
    .try_map(|row: sqlx::postgres::PgRow| { use sqlx::Row; Ok((row.try_get::<Uuid,_>(0)?,row.try_get::<String,_>(1)?,row.try_get::<String,_>(2)?,row.try_get::<String,_>(3)?,row.try_get::<String,_>(4)?,row.try_get::<String,_>(5)?,row.try_get::<i64,_>(6)?,row.try_get::<String,_>(7)?,row.try_get::<String,_>(8)?,row.try_get::<String,_>(9)?,row.try_get::<bool,_>(10)?,row.try_get::<bool,_>(11)?,row.try_get::<bool,_>(12)?,row.try_get::<String,_>(13)?,row.try_get::<String,_>(14)?,row.try_get::<Option<String>,_>(15)?,row.try_get::<Option<String>,_>(16)?,row.try_get::<Option<String>,_>(17)?,row.try_get::<Option<String>,_>(18)?,row.try_get::<Option<serde_json::Value>,_>(19)?)) })
    .fetch_optional(&state.db)
    .await?;
    let Some((
        sub_id, slug, module_title, plan_title, kind, status, amount_k,
        period_start, period_end, buyer_email, auto_req, is_test, payable,
        last_error, fiscal_status, f_url, f_num, f_doc, f_sign, rlines,
    )) = row else {
        return Err(AppError::NotFound);
    };

    let kind_label = match kind.as_str() {
        "initial" => "Первое оформление",
        "manual_renewal" => "Ручное продление",
        _ => "Автоматическое продление",
    };
    let status_label = match status.as_str() {
        "pending" => "Ожидает оплаты",
        "paid" => "Оплачен",
        "failed" => "Оплата отклонена",
        "refunded" => "Возвращён",
        _ => "В обработке",
    };
    let payment_hint = match query.payment.as_str() {
        "success" => "Платёж отправлен на подтверждение банком. Страница обновится автоматически.".to_owned(),
        "fail" => "Оплата не завершена. Вы можете попробовать снова в любой момент.".to_owned(),
        "unavailable" => "Не удалось получить ссылку на оплату. Проверьте позже или обратитесь в поддержку.".to_owned(),
        _ => String::new(),
    };
    let mut lines = Vec::new();
    if let Some(arr) = rlines.as_ref().and_then(|v| v.as_array()) {
        for l in arr {
            let lbl = l.get("label").and_then(|v| v.as_str()).unwrap_or("Позиция").to_owned();
            let obj = l.get("object").and_then(|v| v.as_i64()).unwrap_or(9);
            let amt = l.get("amount_kopecks").and_then(|v| v.as_i64()).unwrap_or(0);
            let role = if obj == 4 { "Услуга · предоплата 100%" } else { "Права на ПО · полный расчёт" };
            lines.push(miropencart_templates::SubReceiptLineView {
                label: lbl,
                role_label: role,
                amount: miropencart_templates::Kopecks(amt),
            });
        }
    }

    let invoice = miropencart_templates::SubscriptionInvoiceTemplate {
            lang,
            invoice_id: invoice_id.to_string(),
            subscription_id: sub_id.to_string(),
            module_slug: slug,
            module_title,
            plan_title,
            kind_label,
            status,
            status_label,
            amount: miropencart_templates::Kopecks(amount_k),
            period_start,
            period_end,
            buyer_email,
            auto_renew_requested: auto_req,
            is_test,
            payable,
            acquiring_ready: sb::acquiring_ready(&state),
            payment_hint,
            last_error,
            fiscal_status_label: sb::fiscal_status_label_ru(&fiscal_status),
            fiscal_status,
            fiscal_receipt_url: f_url.unwrap_or_default(),
            fiscal_number: f_num.unwrap_or_default(),
            fiscal_document_number: f_doc.unwrap_or_default(),
            fiscal_sign: f_sign.unwrap_or_default(),
            lines,
        };
    if crate::delivery::hx_target_is(&headers, "section", "invoice-status") {
        return Ok(super::visitor::no_store(crate::error::HtmlTemplate(invoice.as_invoice_panel())));
    }
    Ok(super::visitor::no_store(crate::error::HtmlTemplate(invoice)))
}

/// Initiate or resume payment link for a pending subscription invoice (`POST /subscriptions/invoices/{id}/pay`).
pub async fn invoice_pay(
    State(state): State<AppState>,
    Path(invoice_id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let Some(buyer) = customer::current(&state, &headers).await? else {
        return Ok(Redirect::to("/auth/login").into_response());
    };
    use crate::services::subscription_billing as sb;
    let row: Option<(i64, String, String, String, Option<String>, Option<serde_json::Value>, String, bool)> =
        sqlx::query_as(
            "SELECT i.amount_kopecks, m.title, p.title, i.buyer_email, i.payment_url,
                    i.receipt_payload, coalesce(i.fiscal_source, 'cloud_checks'),
                    (i.kind<>'renewal' AND i.status = 'pending' AND i.voided_at IS NULL AND (i.expires_at IS NULL OR i.expires_at > clock_timestamp()))
             FROM subscription_invoices i
             JOIN module_subscriptions s ON s.id = i.subscription_id
             JOIN module_subscription_plans p ON p.id = s.plan_id
             JOIN modules m ON m.id = s.module_id
             WHERE i.id = $1 AND s.buyer_id = $2
               AND (p.billing_model<>'updates_support' OR EXISTS (
                 SELECT FROM purchase_access(s.module_id,s.buyer_id) a WHERE a.order_id=s.initial_order_id))",
        )
        .bind(invoice_id)
        .bind(buyer.id)
        .fetch_optional(&state.db)
        .await?;
    let Some((amount_k, module_title, plan_title, email, existing_url, rp, fiscal_source, payable)) = row else {
        return Err(AppError::NotFound);
    };
    let mut check=state.db.begin().await?;
    if super::mspos::mode(&mut check,&state).await?!=fiscal_source{return Err(AppError::Forbidden)}
    check.commit().await?;
    if !payable {
        return Ok(Redirect::to(&format!("/subscriptions/invoices/{invoice_id}")).into_response());
    }
    if let Some(url) = existing_url.as_deref().filter(|u| sb::valid_payment_url(u)) {
        return Ok(Redirect::to(url).into_response());
    }
    let receipt_payload = rp.unwrap_or_else(|| json!({}));
    let title = format!("Подписка «{plan_title}» — {module_title}");
    let Ok((order_id, pay_url)) = sb::create_payment_url(
        &state,
        invoice_id,
        buyer.id,
        &email,
        &title,
        amount_k,
        &receipt_payload,
        &fiscal_source,
    )
    .await else {
        return Ok(Redirect::to(&format!("/subscriptions/invoices/{invoice_id}?payment=unavailable")).into_response());
    };
    sqlx::query(
        "UPDATE subscription_invoices SET payment_url = $2, provider_order_id = $3 WHERE id = $1",
    )
    .bind(invoice_id)
    .bind(&pay_url)
    .bind(&order_id)
    .execute(&state.db)
    .await?;
    Ok(Redirect::to(&pay_url).into_response())
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct SubWebhookPayload {
    payment_transaction_id: Option<String>,
    operation_type: Option<String>,
    status: Option<String>,
    invoice_id: Option<Uuid>,
    account_id: Option<Uuid>,
    amount: String,
    currency: Option<String>,
    test_mode: Option<String>,
    transaction_id: String,
    token: Option<String>,
    card_last_four: Option<String>,
}

/// Verified CloudPayments webhook for subscription invoices (`POST /webhooks/cloudpayments/subscriptions/{event}`).
pub async fn cloudpayments_subscription_webhook(
    State(state): State<AppState>,
    Path(event): Path<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Result<Response, AppError> {
    use crate::services::subscription_billing as sb;
    let secret = &state.config.cloudpayments_api_secret;
    if !sb::secret_ready(secret) {
        return Ok(StatusCode::SERVICE_UNAVAILABLE.into_response());
    }
    if !headers
        .get("content-hmac")
        .is_some_and(|sig| super::cloud_checkout::authenticate(secret.as_bytes(), &body, sig.as_bytes()))
    {
        return Err(AppError::Forbidden);
    }
    let payload: SubWebhookPayload = match serde_urlencoded::from_bytes(&body) {
        Ok(p) => p,
        Err(_) => return Ok(Json(json!({ "code": 13 })).into_response()),
    };
    let refund=event.eq_ignore_ascii_case("refund");
    let resolved=if refund {
        if payload.operation_type.as_deref()!=Some("Refund") || !payload.payment_transaction_id.as_deref().is_some_and(sb::numeric_tx_id) {
            return Ok(Json(json!({"code":13})).into_response())
        }
        sqlx::query_scalar::<_,Uuid>("SELECT id FROM subscription_invoices WHERE provider_tx_id=$1 AND provider='cloudpayments' AND terminal_public_id=$2 AND is_test=$3")
        .bind(&payload.payment_transaction_id).bind(&state.config.cloudpayments_public_id).bind(state.config.cloudpayments_mode=="test").fetch_optional(&state.db).await?
    } else {payload.invoice_id};
    let Some(invoice_id)=resolved.filter(|id|payload.invoice_id.is_none_or(|v|v==*id)) else {
        return Ok(Json(json!({"code":10})).into_response())
    };
    if !sb::numeric_tx_id(&payload.transaction_id) {
        return Ok(Json(json!({ "code": 13 })).into_response());
    }
    let Some(amount_k) = super::seller_products::amount(&payload.amount).filter(|v| *v > 0) else {
        return Ok(Json(json!({ "code": 12 })).into_response());
    };
    let event = event.to_ascii_lowercase();
    if !matches!(event.as_str(), "check" | "pay" | "fail" | "refund") {
        return Ok(Json(json!({ "code": 0 })).into_response());
    }

    let mut tx = state.db.begin().await?;
    // Match cancellation and settlement lock order.
    sqlx::query("SELECT id FROM module_subscriptions WHERE id=(SELECT subscription_id FROM subscription_invoices WHERE id=$1) FOR UPDATE").bind(invoice_id).execute(&mut *tx).await?;
    let inv: Option<(Uuid, Uuid, i64, String, bool, bool, String)> = sqlx::query_as(
        "SELECT i.subscription_id, s.buyer_id, i.amount_kopecks, i.status, i.is_test,
                i.auto_renew_requested, i.kind
         FROM subscription_invoices i
         JOIN module_subscriptions s ON s.id = i.subscription_id
         WHERE i.id = $1 AND i.provider = 'cloudpayments' AND i.terminal_public_id=$2 AND i.is_test=$3 AND i.voided_at IS NULL
         FOR UPDATE OF i",
    )
    .bind(invoice_id).bind(&state.config.cloudpayments_public_id).bind(state.config.cloudpayments_mode=="test")
    .fetch_optional(&mut *tx)
    .await?;
    let Some((sub_id, buyer_id, expected_k, status, is_test, auto_req, inv_kind)) = inv else {
        return Ok(Json(json!({ "code": 10 })).into_response());
    };
    if (!refund || payload.account_id.is_some()) && payload.account_id != Some(buyer_id) {
        return Ok(Json(json!({ "code": 11 })).into_response());
    }
    if ((!refund || payload.currency.is_some()) && payload.currency.as_deref() != Some("RUB")) || (!refund && amount_k != expected_k) {
        return Ok(Json(json!({ "code": 12 })).into_response());
    }
    let expected_mode = if is_test { "1" } else { "0" };
    if ((!refund || payload.test_mode.is_some()) && payload.test_mode.as_deref() != Some(expected_mode)) || (event=="pay" && payload.status.as_deref()!=Some("Completed")) {
        return Ok(Json(json!({ "code": 13 })).into_response());
    }

    if event == "check" {
        let can_pay=status=="pending" && sqlx::query_scalar::<_,bool>("SELECT (expires_at IS NULL OR expires_at>clock_timestamp()) AND fiscal_source=$2 AND (kind<>'renewal' OR EXISTS(SELECT FROM renewal_dispatch WHERE invoice_id=$1 AND state='sending')) FROM subscription_invoices WHERE id=$1")
        .bind(invoice_id).bind(super::mspos::mode(&mut tx,&state).await.unwrap_or_default()).fetch_one(&mut *tx).await?;
        return Ok(Json(json!({ "code": if can_pay { 0 } else { 13 } })).into_response());
    }
    if event=="fail" && inv_kind=="renewal" && status=="pending" {
        tx.rollback().await?;
        sb::mark_renewal_declined(&state,sub_id,invoice_id,"Оплата отклонена банком").await?;
        return Ok(Json(json!({"code":0})).into_response())
    }
    if event == "fail" {
        let _ = sqlx::query(
            "UPDATE subscription_invoices SET status = 'failed', last_error = 'Оплата отклонена банком'
             WHERE id = $1 AND status = 'pending'",
        )
        .bind(invoice_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        return Ok(Json(json!({ "code": 0 })).into_response());
    }
    if event == "pay" {
        let policy = sb::load_policy(&state.db).await;
        let sealed_token = if auto_req && policy.autopay_allowed() {
            payload
                .token
                .as_deref()
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .and_then(|t| crate::services::oauth_secret::seal(t.as_bytes(), &sb::token_aad(sub_id)).ok())
        } else {
            None
        };
        let last4 = payload
            .card_last_four
            .as_deref()
            .filter(|s| s.len() <= 4 && s.bytes().all(|b| b.is_ascii_digit()));

        let settled = if inv_kind == "renewal" {
            subscriptions::apply_verified_renewal(
                &mut tx,
                invoice_id,
                "cloudpayments",
                &payload.transaction_id,
                amount_k,
                "RUB",
            )
            .await
        } else {
            subscriptions::settle_checkout_invoice(
                &mut tx,
                invoice_id,
                "cloudpayments",
                &payload.transaction_id,
                amount_k,
                "RUB",
                sealed_token.as_deref(),
                last4,
            )
            .await
        };
        if let Err(err) = settled {
            tracing::warn!(%invoice_id, error = %err, "Subscription webhook settlement rejected");
            return Ok(Json(json!({ "code": 13 })).into_response());
        }
        tx.commit().await?;
        state.cache.bump_licensing();
        crate::services::web_push::wake_worker();
        return Ok(Json(json!({ "code": 0 })).into_response());
    }
    if event == "refund" {
        let result=sqlx::query_scalar::<_,String>("SELECT subscription_return($1,$2,$3)").bind(invoice_id).bind(&payload.transaction_id).bind(amount_k).fetch_one(&mut *tx).await?;
        if result!="full" {
            tx.commit().await?;
            return Ok(Json(json!({"code":if result=="invalid"{12}else{0}})).into_response())
        }
        let refunded: Option<(Uuid, i32, i64, bool)> = sqlx::query_as(
            "UPDATE subscription_invoices i
             SET status = 'refunded'
             WHERE i.id = $1 AND i.status = 'paid'
             RETURNING i.subscription_id,
                       i.cycle_number,
                       i.amount_kopecks,
                       (i.period_end >= (SELECT s.current_period_end FROM module_subscriptions s WHERE s.id = i.subscription_id))",
        )
        .bind(invoice_id)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some((ref_sub_id, ref_cycle, ref_amount_k, covers_current)) = refunded {
            if covers_current {
                sqlx::query(
                    "UPDATE module_subscriptions
                     SET status = 'canceled',
                         auto_renew = FALSE,
                         current_period_end = LEAST(current_period_end, now()),
                         next_charge_at = NULL,
                         next_dunning_at = NULL,
                         canceled_at = coalesce(canceled_at, now()),
                         refunded_at = now(),
                         updated_at = now()
                     WHERE id = $1",
                )
                .bind(ref_sub_id)
                .execute(&mut *tx)
                .await?;
                sqlx::query(
                    "UPDATE license_grants g
                     SET status = 'expired',
                         expires_at = LEAST(coalesce(g.expires_at, now()), now()),
                         grace_until = NULL,
                         rev_epoch = g.rev_epoch + 1,
                         updated_at = now()
                     FROM module_subscriptions s
                     WHERE s.id = $1
                       AND g.id = s.license_id
                       AND g.buyer_id = s.buyer_id
                       AND g.module_id = s.module_id
                       AND g.plan_kind = 'subscription_active' AND g.subscription_id=s.id",
                )
                .bind(ref_sub_id)
                .execute(&mut *tx)
                .await?;
            } else {
                sqlx::query(
                    "UPDATE module_subscriptions SET refunded_at = now(), updated_at = now() WHERE id = $1",
                )
                .bind(ref_sub_id)
                .execute(&mut *tx)
                .await?;
            }
            subscriptions::enqueue_subscription_webhook(&mut tx, ref_sub_id, "subscription.refunded", ref_cycle).await?;
            if let Ok(Some((email, m_title))) = sqlx::query_as::<_, (String, String)>(
                "SELECT coalesce(nullif(i.buyer_email, ''), u.email), m.title
                 FROM subscription_invoices i
                 JOIN module_subscriptions s ON s.id = i.subscription_id
                 JOIN modules m ON m.id = s.module_id
                 JOIN users u ON u.id = s.buyer_id
                 WHERE i.id = $1",
            )
            .bind(invoice_id)
            .fetch_optional(&mut *tx)
            .await
            {
                let rub = format!("{}.{:02}", ref_amount_k / 100, (ref_amount_k % 100).abs());
                let subject = format!("Оформлен возврат по подписке «{m_title}»");
                let body = format!(
                    "Здравствуйте!\n\nВозврат {rub} ₽ по подписке «{m_title}» подтверждён.\nЧек возврата прихода 54-ФЗ будет сформирован автоматически.\nДетали: /subscriptions/invoices/{invoice_id}\n\nМир OpenCart"
                );
                let key = format!("refunded:{invoice_id}");
                let _ = sb::enqueue_notice(
                    &mut tx,
                    ref_sub_id,
                    Some(invoice_id),
                    "refunded",
                    &email,
                    &subject,
                    &body,
                    &key,
                )
                .await;
            }
            tx.commit().await?;
            state.cache.bump_licensing();
            return Ok(Json(json!({ "code": 0 })).into_response());
        }
        tx.commit().await?;
        return Ok(Json(json!({ "code": 0 })).into_response());
    }
    Ok(Json(json!({ "code": 0 })).into_response())
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct KassirReceiptNotice {
    id: String,
    invoice_id: String,
    #[serde(rename = "Type")]
    kind: String,
    amount: String,
    url: String,
    fiscal_number: String,
    document_number: String,
    fiscal_sign: String,
}

/// Verified CloudKassir receipt callback (`POST /webhooks/cloudkassir/subscription-receipt`).
pub async fn cloudkassir_subscription_receipt_webhook(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Result<Response, AppError> {
    use crate::services::subscription_billing as sb;
    let secret = &state.config.cloudkassir_api_secret;
    if !sb::secret_ready(secret) {
        return Ok(StatusCode::SERVICE_UNAVAILABLE.into_response());
    }
    if !headers
        .get("content-hmac")
        .is_some_and(|sig| super::cloud_checkout::authenticate(secret.as_bytes(), &body, sig.as_bytes()))
    {
        return Err(AppError::Forbidden);
    }
    let notice: KassirReceiptNotice = serde_urlencoded::from_bytes(&body)
        .map_err(|_| AppError::BadRequest("Некорректное уведомление кассы".into()))?;
    if !matches!(notice.kind.as_str(), "Income" | "IncomeReturn")
        || notice.id.trim().is_empty()
        || notice.id.len() > 120
        || !sb::valid_receipt_url(&notice.url)
        || [&notice.fiscal_number, &notice.document_number, &notice.fiscal_sign]
            .into_iter()
            .any(|v| !sb::numeric_tx_id(v))
    {
        return Err(AppError::BadRequest("Неверные реквизиты фискального документа".into()));
    }
    let amount_k = super::seller_products::amount(&notice.amount)
        .filter(|v| *v > 0)
        .ok_or_else(|| AppError::BadRequest("Некорректная сумма чека".into()))?;

    // Parse invoice_id from "{uuid}-{kind}-{installment}" or "{uuid}-s{installment}"
    let (inv_id, job_kind, installment): (Uuid, String, i32) =
        if let Some((uid_s, rest)) = notice.invoice_id.split_once("-s") {
            let uid = uid_s.parse().map_err(|_| AppError::BadRequest("Некорректный InvoiceId".into()))?;
            let inst = rest.parse().map_err(|_| AppError::BadRequest("Некорректный этап".into()))?;
            (uid, "support_offset".to_owned(), inst)
        } else if notice.invoice_id.len() >= 36 {
            let uid = notice.invoice_id[..36]
                .parse()
                .map_err(|_| AppError::BadRequest("Некорректный InvoiceId".into()))?;
            let tail = notice.invoice_id[36..].trim_start_matches('-');
            let mut parts = tail.split('-');
            let kind = parts.next().unwrap_or("income").to_owned();
            let inst = parts.next().and_then(|s| s.parse().ok()).unwrap_or(1);
            (uid, kind, inst)
        } else {
            return Err(AppError::BadRequest("Некорректный формат InvoiceId".into()));
        };

    if !matches!(job_kind.as_str(), "income" | "support_offset" | "refund") {
        return Err(AppError::BadRequest("Неизвестный тип задания фискализации".into()));
    }
    let expected_type = if job_kind == "refund" { "IncomeReturn" } else { "Income" };
    if notice.kind != expected_type {
        return Err(AppError::BadRequest("Тип чека не соответствует заданию фискализации".into()));
    }

    let mut tx = state.db.begin().await?;
    let updated = sqlx::query(
        "UPDATE subscription_receipt_jobs
         SET state = 'issued',
             provider_document_id = $4,
             fiscal_url = $5,
             fiscal_number = $6,
             fiscal_document_number = $7,
             fiscal_sign = $8,
             last_error = '',
             issued_at = now()
         WHERE invoice_id = $1 AND kind = $2 AND installment = $3
           AND state IN ('pending', 'submitted', 'reconcile')
           AND (CASE WHEN kind = 'support_offset' THEN offset_kopecks ELSE electronic_kopecks END) = $9",
    )
    .bind(inv_id)
    .bind(&job_kind)
    .bind(installment)
    .bind(notice.id.trim())
    .bind(&notice.url)
    .bind(&notice.fiscal_number)
    .bind(&notice.document_number)
    .bind(&notice.fiscal_sign)
    .bind(amount_k)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() != 1 {
        return Err(AppError::BadRequest("Сумма или статус чека не совпадают с заданием".into()));
    }

    if job_kind == "income" {
        sqlx::query(
            "UPDATE subscription_invoices
             SET fiscal_receipt_status = 'issued',
                 fiscal_receipt_url = $2,
                 fiscal_number = $3,
                 fiscal_document_number = $4,
                 fiscal_sign = $5,
                 last_error = ''
             WHERE id = $1",
        )
        .bind(inv_id)
        .bind(&notice.url)
        .bind(&notice.fiscal_number)
        .bind(&notice.document_number)
        .bind(&notice.fiscal_sign)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(Json(json!({ "code": 0 })).into_response())
}

#[derive(Deserialize)]
pub struct SellerSubQuery {
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub q: String,
    #[serde(default)]
    pub page: i64,
}

fn csv_response(filename: &str, content: String) -> Response {
    let mut body = String::with_capacity(content.len() + 3);
    body.push('\u{feff}');
    body.push_str(&content);
    (
        StatusCode::OK,
        [
            (axum::http::header::CONTENT_TYPE, "text/csv; charset=utf-8".to_owned()),
            (
                axum::http::header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{filename}\""),
            ),
            (axum::http::header::CACHE_CONTROL, "no-store".to_owned()),
        ],
        body,
    )
        .into_response()
}

fn format_domains(main_dom: Option<&str>, test_dom: Option<&str>) -> String {
    let mut parts = Vec::new();
    if let Some(d) = main_dom.map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(d.to_owned());
    }
    if let Some(d) = test_dom.map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(format!("test: {d}"));
    }
    parts.join(", ")
}

fn invoice_kind_label(kind: &str) -> &'static str {
    match kind {
        "initial" => "Первичная",
        "renewal" => "Автопродление",
        "manual_renewal" => "Ручное",
        _ => "Оплата",
    }
}

fn invoice_status_label(st: &str) -> &'static str {
    match st {
        "paid" => "Оплачен",
        "pending" => "Ожидает оплаты",
        "failed" => "Отклонён",
        "refunded" => "Возврат",
        _ => "Неизвестно",
    }
}

/// Seller Subscribers Dashboard (`GET /seller/subscriptions`).
pub async fn seller_dashboard(
    State(state): State<AppState>,
    Extension(crate::i18n::ActiveLang(lang)): Extension<crate::i18n::ActiveLang>,
    axum::extract::Query(query): axum::extract::Query<SellerSubQuery>,
    headers: HeaderMap,
    admin: Option<Extension<AdminSession>>,
) -> Result<Response, AppError> {
    let (owner, _prefix) = seller_products::actor(&state, &headers, admin).await?;
    use crate::services::subscription_billing as sb;
    let filter = match query.status.as_str() {
        "active" | "past_due" | "paused" | "canceled" | "expired" => query.status.clone(),
        _ => "all".to_owned(),
    };
    let search = query.q.trim().chars().take(120).collect::<String>();
    let search_like = if search.is_empty() {
        String::new()
    } else {
        format!("%{}%", search.to_lowercase())
    };
    let page = query.page.max(1);
    let offset = (page - 1) * 50;

    let policy_fut = async { Ok::<_, AppError>(sb::load_policy(&state.db).await) };
    let stats_fut = sqlx::query_as::<_, (i64, i64, i64, i64, i64, i64)>(
        "SELECT
           count(*) FILTER (WHERE s.status IN ('active', 'trialing')),
           count(*) FILTER (WHERE s.status = 'past_due'),
           count(*) FILTER (WHERE s.status IN ('paused', 'canceled')),
           coalesce(sum(CASE WHEN s.status IN ('active', 'trialing')
             THEN s.price_kopecks / GREATEST(billing_months(p.interval_unit), 1)
             ELSE 0 END), 0)::bigint,
           count(*) FILTER (WHERE s.status IN ('active', 'trialing') AND s.auto_renew),
           count(*) FILTER (WHERE s.status IN ('canceled', 'expired') AND s.updated_at >= now() - interval '30 days')
         FROM module_subscriptions s
         JOIN module_subscription_plans p ON p.id = s.plan_id
         WHERE s.seller_id = $1 AND s.status <> 'pending_payment'",
    )
    .bind(owner)
    .fetch_one(&state.db);

    let stages_fut = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM support_stage_review
         WHERE seller_id = $1 AND state = 'awaiting_service' AND due_at <= now()",
    )
    .bind(owner)
    .fetch_one(&state.db);

    #[allow(clippy::type_complexity)]
    let rows_fut = sqlx::query(
        "SELECT s.id, s.module_id, m.title, p.title, p.billing_model, p.interval_unit,
                u.email, s.status, s.price_kopecks,
                to_char(s.current_period_end AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY'),
                to_char(s.next_charge_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY'),
                to_char(s.grace_until AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY'),
                s.last_charge_error,
                s.card_last4,
                g.main_domain,
                g.test_domain,
                s.auto_renew,
                coalesce((SELECT sum(i.amount_kopecks) FROM subscription_invoices i
                          WHERE i.subscription_id = s.id AND i.status = 'paid'), 0)::bigint,
                coalesce((SELECT i.fiscal_receipt_status FROM subscription_invoices i
                          WHERE i.subscription_id = s.id AND i.status IN ('paid', 'refunded')
                          ORDER BY i.paid_at DESC NULLS LAST LIMIT 1), 'pending')
         FROM module_subscriptions s
         JOIN module_subscription_plans p ON p.id = s.plan_id
         JOIN modules m ON m.id = s.module_id
         JOIN users u ON u.id = s.buyer_id
         LEFT JOIN license_grants g ON g.id = s.license_id
         WHERE s.seller_id = $1
           AND s.status <> 'pending_payment'
           AND ($2 = 'all' OR s.status = $2)
           AND ($3 = '' OR lower(m.title) LIKE $3 OR lower(p.title) LIKE $3 OR lower(coalesce(u.email, '')) LIKE $3)
         ORDER BY s.updated_at DESC
         LIMIT 51 OFFSET $4",
    )
    .bind(owner)
    .bind(&filter)
    .bind(&search_like)
    .bind(offset)
    .try_map(|row: sqlx::postgres::PgRow| { use sqlx::Row; Ok((row.try_get::<Uuid,_>(0)?,row.try_get::<Uuid,_>(1)?,row.try_get::<String,_>(2)?,row.try_get::<String,_>(3)?,row.try_get::<String,_>(4)?,row.try_get::<String,_>(5)?,row.try_get::<Option<String>,_>(6)?,row.try_get::<String,_>(7)?,row.try_get::<i64,_>(8)?,row.try_get::<String,_>(9)?,row.try_get::<Option<String>,_>(10)?,row.try_get::<Option<String>,_>(11)?,row.try_get::<String,_>(12)?,row.try_get::<String,_>(13)?,row.try_get::<Option<String>,_>(14)?,row.try_get::<Option<String>,_>(15)?,row.try_get::<bool,_>(16)?,row.try_get::<i64,_>(17)?,row.try_get::<String,_>(18)?)) })
    .fetch_all(&state.db);

    let (policy, (active_count, past_due_count, paused_count, mrr_kopecks, auto_on, churn_30d), pending_stages, mut raw_rows) =
        tokio::try_join!(
            policy_fut,
            async { stats_fut.await.map_err(AppError::from) },
            async { Ok::<i64, AppError>(stages_fut.await.unwrap_or(0)) },
            async { rows_fut.await.map_err(AppError::from) },
        )?;

    let auto_renew_pct = if active_count > 0 {
        (auto_on * 100) / active_count
    } else {
        0
    };
    let churn_base = active_count + churn_30d;
    let churn_30d_pct = if churn_base > 0 {
        (churn_30d * 100) / churn_base
    } else {
        0
    };

    let has_next = raw_rows.len() > 50;
    if has_next {
        raw_rows.truncate(50);
    }

    let sub_ids: Vec<Uuid> = raw_rows.iter().map(|r| r.0).collect();
    let mut invoices_by_sub: std::collections::HashMap<Uuid, Vec<miropencart_templates::SellerSubInvoiceRow>> =
        std::collections::HashMap::new();
    if !sub_ids.is_empty() {
        let inv_rows: Vec<(Uuid, Uuid, i32, String, String, i64, Option<String>, String, Option<String>)> =
            sqlx::query_as(
                "WITH ranked AS (
                     SELECT i.subscription_id, i.id, i.cycle_number, i.kind, i.status, i.amount_kopecks,
                            i.paid_at, i.created_at, i.fiscal_receipt_status, i.fiscal_receipt_url,
                            row_number() OVER (PARTITION BY i.subscription_id ORDER BY i.created_at DESC) AS rn
                     FROM subscription_invoices i
                     WHERE i.subscription_id = ANY($1)
                 )
                 SELECT subscription_id, id, cycle_number, kind, status, amount_kopecks,
                        to_char(coalesce(paid_at, created_at) AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI'),
                        fiscal_receipt_status,
                        fiscal_receipt_url
                 FROM ranked
                 WHERE rn <= 12
                 ORDER BY created_at DESC",
            )
            .bind(&sub_ids)
            .fetch_all(&state.db)
            .await?;
        for (sid, iid, cycle, kind, st, amt_k, paid_at, fiscal_st, fiscal_url) in inv_rows {
            let entry = invoices_by_sub.entry(sid).or_default();
            if entry.len() < 12 {
                entry.push(miropencart_templates::SellerSubInvoiceRow {
                    id: iid.to_string(),
                    cycle,
                    kind_label: invoice_kind_label(&kind),
                    status_label: invoice_status_label(&st),
                    status: st,
                    amount: miropencart_templates::Kopecks(amt_k),
                    paid_at: paid_at.unwrap_or_default(),
                    fiscal_label: sb::fiscal_status_label_ru(&fiscal_st),
                    fiscal_url: fiscal_url.unwrap_or_default(),
                });
            }
        }
    }

    let rows = raw_rows
        .into_iter()
        .map(
            |(
                id, module_id, module_title, plan_title, model, unit, email,
                status, price_k, period_end, next_charge_at, grace_until, last_error,
                card_last4, main_dom, test_dom, auto_renew, total_paid, fiscal_st,
            )| {
                let invoices = invoices_by_sub.remove(&id).unwrap_or_default();
                miropencart_templates::SellerSubscriberRow {
                    id: id.to_string(),
                    module_id: module_id.to_string(),
                    module_title,
                    plan_title,
                    model_label: sb::model_label_ru(&model),
                    interval_short: sb::interval_short_ru(&unit),
                    buyer_mask: mask_email(email.as_deref().unwrap_or("")),
                    status_label: sb::status_label_ru(&status),
                    status,
                    price: miropencart_templates::Kopecks(price_k),
                    period_end,
                    next_charge_at: next_charge_at.unwrap_or_default(),
                    grace_until: grace_until.unwrap_or_default(),
                    last_error,
                    card_last4,
                    domains: format_domains(main_dom.as_deref(), test_dom.as_deref()),
                    auto_renew,
                    total_paid: miropencart_templates::Kopecks(total_paid),
                    fiscal_label: sb::fiscal_status_label_ru(&fiscal_st),
                    invoices,
                }
            },
        )
        .collect();

    let modules_links: Vec<(String, String, i64)> = sqlx::query_as(
        "SELECT m.id::text, m.title,
                (SELECT count(*) FROM module_subscription_plans p WHERE p.module_id = m.id AND p.enabled)
         FROM modules m
         WHERE m.seller_id = $1
         ORDER BY m.updated_at DESC LIMIT 30",
    )
    .bind(owner)
    .fetch_all(&state.db)
    .await?;

    Ok(super::visitor::no_store(crate::error::HtmlTemplate(
        miropencart_templates::SellerSubscriptionsTemplate {
            lang,
            filter,
            query: search,
            page,
            has_next,
            active_count,
            past_due_count,
            paused_count,
            pending_stages,
            mrr_kopecks: miropencart_templates::Kopecks(mrr_kopecks),
            auto_renew_pct,
            churn_30d_pct,
            policy_mode: policy.mode.clone(),
            sub_acquiring_ready: sb::acquiring_ready(&state),
            sub_kassir_ready: subscription_register_ready(&state).await,
            sub_autopay_ready: policy.autopay_allowed(),
            rows,
            modules_links,
        },
    ))
    .into_response())
}

/// Seller Subscriptions CSV Export (`GET /seller/subscriptions/export.csv`).
pub async fn seller_export_csv(
    State(state): State<AppState>,
    axum::extract::Query(query): axum::extract::Query<SellerSubQuery>,
    headers: HeaderMap,
    admin: Option<Extension<AdminSession>>,
) -> Result<Response, AppError> {
    let (owner, _prefix) = seller_products::actor(&state, &headers, admin).await?;
    use crate::services::subscription_billing as sb;
    let filter = match query.status.as_str() {
        "active" | "past_due" | "paused" | "canceled" | "expired" => query.status.clone(),
        _ => "all".to_owned(),
    };
    let search = query.q.trim().chars().take(120).collect::<String>();
    let search_like = if search.is_empty() {
        String::new()
    } else {
        format!("%{}%", search.to_lowercase())
    };
    let rows: Vec<(
        Uuid, String, String, String, String, Option<String>, String, i64, bool,
        String, Option<String>, Option<String>, i64, String,
    )> = sqlx::query_as(
        "SELECT s.id, m.title, p.title, p.billing_model, p.interval_unit, u.email,
                s.status, s.price_kopecks, s.auto_renew,
                to_char(s.current_period_end AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY'),
                to_char(s.next_charge_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY'),
                to_char(s.grace_until AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY'),
                coalesce((SELECT sum(i.amount_kopecks) FROM subscription_invoices i
                          WHERE i.subscription_id = s.id AND i.status = 'paid'), 0)::bigint,
                s.last_charge_error
         FROM module_subscriptions s
         JOIN module_subscription_plans p ON p.id = s.plan_id
         JOIN modules m ON m.id = s.module_id
         JOIN users u ON u.id = s.buyer_id
         WHERE s.seller_id = $1
           AND s.status <> 'pending_payment'
           AND ($2 = 'all' OR s.status = $2)
           AND ($3 = '' OR lower(m.title) LIKE $3 OR lower(p.title) LIKE $3 OR lower(coalesce(u.email, '')) LIKE $3)
         ORDER BY s.updated_at DESC
         LIMIT 5000",
    )
    .bind(owner)
    .bind(&filter)
    .bind(&search_like)
    .fetch_all(&state.db)
    .await?;

    let mut csv = String::from("ID;Модуль;Тариф;Модель;Покупатель;Статус;Сумма_руб;Период;Автопродление;Оплачено_до;Следующее_списание;Льготный_до;Всего_оплачено_руб;Ошибка\n");
    for (id, m_title, p_title, model, unit, email, st, price_k, auto, end_d, next_d, grace_d, total_k, err) in rows {
        let price_rub = format!("{}.{:02}", price_k / 100, (price_k % 100).abs());
        let total_rub = format!("{}.{:02}", total_k / 100, (total_k % 100).abs());
        let line = [
            sb::csv_cell(&id.to_string()),
            sb::csv_cell(&m_title),
            sb::csv_cell(&p_title),
            sb::csv_cell(sb::model_label_ru(&model)),
            sb::csv_cell(&mask_email(email.as_deref().unwrap_or(""))),
            sb::csv_cell(sb::status_label_ru(&st)),
            sb::csv_cell(&price_rub),
            sb::csv_cell(&sb::interval_short_ru(&unit)),
            sb::csv_cell(if auto { "да" } else { "нет" }),
            sb::csv_cell(&end_d),
            sb::csv_cell(next_d.as_deref().unwrap_or("")),
            sb::csv_cell(grace_d.as_deref().unwrap_or("")),
            sb::csv_cell(&total_rub),
            sb::csv_cell(&err),
        ]
        .join(";");
        csv.push_str(&line);
        csv.push('\n');
    }
    Ok(csv_response("seller-subscriptions.csv", csv))
}

fn mask_email(raw: &str) -> String {
    let trimmed = raw.trim();
    let Some((local, domain)) = trimmed.split_once('@') else {
        return "Покупатель".to_owned();
    };
    let head: String = local.chars().take(2).collect();
    format!("{head}***@{domain}")
}

#[derive(Deserialize)]
pub struct AdminSubQuery {
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub q: String,
    #[serde(default)]
    pub page: i64,
    #[serde(default)]
    pub notice: String,
}

/// Owner/Admin Subscriptions Explorer, Platform Toggle & 54-FZ Fiscal Queue (`GET /admin/payments/subscriptions`).
pub async fn admin_overview(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    Extension(crate::i18n::ActiveLang(lang)): Extension<crate::i18n::ActiveLang>,
    axum::extract::Query(query): axum::extract::Query<AdminSubQuery>,
) -> Result<Response, AppError> {
    if admin.user_id != super::admin_access::OWNER {
        return Err(AppError::Forbidden);
    }
    use crate::services::subscription_billing as sb;
    let policy_edit = admin.fresh && admin.user_id == super::admin_access::OWNER;

    let filter_status = match query.status.as_str() {
        "active" | "trialing" | "past_due" | "paused" | "canceled" | "expired" => query.status.clone(),
        _ => "all".to_owned(),
    };
    let filter_model = match query.model.as_str() {
        "active_license" | "updates_support" | "support" => query.model.clone(),
        _ => "all".to_owned(),
    };
    let search = query.q.trim().chars().take(120).collect::<String>();
    let search_like = if search.is_empty() {
        String::new()
    } else {
        format!("%{}%", search.to_lowercase())
    };
    let page = query.page.max(1);
    let offset = (page - 1) * 50;

    let policy_fut = async { Ok::<_, AppError>(sb::load_policy(&state.db).await) };
    let subs_stats_fut = sqlx::query_as::<_, (i64, i64, i64, i64, i64, i64)>(
        "SELECT
           count(*) FILTER (WHERE s.status IN ('active', 'trialing')),
           count(*) FILTER (WHERE s.status = 'past_due'),
           count(*) FILTER (WHERE s.status = 'paused'),
           coalesce(sum(CASE WHEN s.status IN ('active', 'trialing')
             THEN s.price_kopecks / GREATEST(billing_months(p.interval_unit), 1)
             ELSE 0 END), 0)::bigint,
           count(*) FILTER (WHERE s.status IN ('active', 'trialing') AND s.auto_renew),
           count(*) FILTER (WHERE s.status IN ('canceled', 'expired') AND s.updated_at >= now() - interval '30 days')
         FROM module_subscriptions s
         JOIN module_subscription_plans p ON p.id = s.plan_id
         WHERE s.status <> 'pending_payment'",
    )
    .fetch_one(&state.db);

    let jobs_stats_fut = sqlx::query_as::<_, (i64, i64, i64)>(
        "SELECT
           count(*) FILTER (WHERE state IN ('pending', 'submitted')),
           count(*) FILTER (WHERE state = 'reconcile'),
           count(*) FILTER (WHERE state = 'issued')
         FROM subscription_receipt_jobs",
    )
    .fetch_one(&state.db);

    let disp_stats_fut = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM renewal_dispatch WHERE state IN ('sending', 'reconcile')",
    )
    .fetch_one(&state.db);

    let policy_log_fut = sqlx::query_as::<_, (i64, String, i16, String)>(
        "SELECT revision, mode, remind_before_days,
                to_char(changed_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI')
         FROM subscription_policy_history
         ORDER BY revision DESC
         LIMIT 10",
    )
    .fetch_all(&state.db);

    #[allow(clippy::type_complexity)]
    let raw_subs_fut = sqlx::query_as::<_, (
        Uuid, String, String, String, String, String, String, i64, String,
        bool, String, Option<String>, Option<String>, i64, String, String,
    )>(
        "SELECT s.id, m.title, p.title, p.billing_model,
                coalesce(nullif(su.display_name, ''), su.email),
                coalesce(bu.email, ''),
                s.status, s.price_kopecks, p.interval_unit, s.auto_renew,
                to_char(s.current_period_end AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY'),
                to_char(s.next_charge_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY'),
                to_char(s.grace_until AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY'),
                coalesce((SELECT sum(i.amount_kopecks) FROM subscription_invoices i
                          WHERE i.subscription_id = s.id AND i.status = 'paid'), 0)::bigint,
                coalesce((SELECT i.fiscal_receipt_status FROM subscription_invoices i
                          WHERE i.subscription_id = s.id AND i.status IN ('paid', 'refunded')
                          ORDER BY i.paid_at DESC NULLS LAST LIMIT 1), 'pending'),
                s.last_charge_error
         FROM module_subscriptions s
         JOIN module_subscription_plans p ON p.id = s.plan_id
         JOIN modules m ON m.id = s.module_id
         JOIN users su ON su.id = s.seller_id
         JOIN users bu ON bu.id = s.buyer_id
         WHERE s.status <> 'pending_payment'
           AND ($1 = 'all' OR s.status = $1)
           AND ($2 = 'all' OR p.billing_model = $2)
           AND ($3 = '' OR lower(m.title) LIKE $3 OR lower(p.title) LIKE $3 OR lower(coalesce(bu.email, '')) LIKE $3 OR lower(coalesce(su.display_name, '')) LIKE $3 OR lower(coalesce(su.email, '')) LIKE $3)
         ORDER BY s.updated_at DESC
         LIMIT 51 OFFSET $4",
    )
    .bind(&filter_status)
    .bind(&filter_model)
    .bind(&search_like)
    .bind(offset)
    .fetch_all(&state.db);

    #[allow(clippy::type_complexity)]
    let raw_jobs_fut = sqlx::query_as::<_, (
        Uuid, String, i32, String, String, String, String, i64, i64,
        Option<String>, Option<String>, Option<String>, String, String,
    )>(
        "SELECT invoice_id, kind, installment, state, module_title, plan_title, buyer_email,
                electronic_kopecks, offset_kopecks, fiscal_source, fiscal_url,
                provider_document_id, last_error,
                to_char(created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM HH24:MI')
         FROM subscription_fiscal_queue
         ORDER BY (state = 'reconcile') DESC, (state = 'pending') DESC, created_at DESC
         LIMIT 60",
    )
    .fetch_all(&state.db);

    let raw_disp_fut = sqlx::query_as::<_, (Uuid, Uuid, String, String, i64, Option<String>, String)>(
        "SELECT d.invoice_id, d.request_id, d.state, m.title, i.amount_kopecks, d.bank_reference,
                to_char(d.started_at AT TIME ZONE 'Europe/Moscow', 'DD.MM HH24:MI')
         FROM renewal_dispatch d
         JOIN subscription_invoices i ON i.id = d.invoice_id
         JOIN module_subscriptions s ON s.id = i.subscription_id
         JOIN modules m ON m.id = s.module_id
         ORDER BY (d.state IN ('sending', 'reconcile')) DESC, d.started_at DESC
         LIMIT 30",
    )
    .fetch_all(&state.db);

    let (
        policy,
        (active_subs, past_due_subs, paused_subs, mrr_kopecks, auto_on, churn_30d),
        (pending_jobs, reconcile_jobs, issued_jobs),
        reconcile_dispatches,
        raw_policy_log,
        mut raw_subs,
        raw_jobs,
        raw_disp,
    ) = tokio::try_join!(
        policy_fut,
        async { subs_stats_fut.await.map_err(AppError::from) },
        async { jobs_stats_fut.await.map_err(AppError::from) },
        async { disp_stats_fut.await.map_err(AppError::from) },
        async { Ok::<_, AppError>(policy_log_fut.await.unwrap_or_default()) },
        async { raw_subs_fut.await.map_err(AppError::from) },
        async { raw_jobs_fut.await.map_err(AppError::from) },
        async { raw_disp_fut.await.map_err(AppError::from) },
    )?;

    let auto_renew_pct = if active_subs > 0 {
        (auto_on * 100) / active_subs
    } else {
        0
    };
    let churn_base = active_subs + churn_30d;
    let churn_30d_pct = if churn_base > 0 {
        (churn_30d * 100) / churn_base
    } else {
        0
    };

    let policy_log = raw_policy_log
        .into_iter()
        .map(|(revision, mode, remind_before_days, changed_at)| {
            miropencart_templates::AdminPolicyLogRow {
                revision,
                mode_label: sb::policy_mode_label_ru(&mode),
                remind_before_days,
                changed_at,
            }
        })
        .collect();

    let has_next = raw_subs.len() > 50;
    if has_next {
        raw_subs.truncate(50);
    }
    let subscriptions = raw_subs
        .into_iter()
        .map(
            |(
                id, module_title, plan_title, model, seller_name, buyer_email,
                status, price_k, unit, auto_renew, period_end, next_charge_at,
                grace_until, total_paid, fiscal_st, last_error,
            )| {
                miropencart_templates::AdminSubscriptionRow {
                    id: id.to_string(),
                    module_title,
                    plan_title,
                    model_label: sb::model_label_ru(&model),
                    seller_name,
                    buyer_email,
                    status_label: sb::status_label_ru(&status),
                    status,
                    price: miropencart_templates::Kopecks(price_k),
                    interval_short: sb::interval_short_ru(&unit),
                    auto_renew,
                    period_end,
                    next_charge_at: next_charge_at.unwrap_or_default(),
                    grace_until: grace_until.unwrap_or_default(),
                    total_paid: miropencart_templates::Kopecks(total_paid),
                    fiscal_label: sb::fiscal_status_label_ru(&fiscal_st),
                    last_error,
                }
            },
        )
        .collect();

    let jobs = raw_jobs
        .into_iter()
        .map(|(inv_id, kind, inst, st, m_title, p_title, email, elec_k, off_k, src, url, doc_id, err, created_at)| {
            miropencart_templates::AdminFiscalJobRow {
                invoice_id: inv_id.to_string(),
                kind,
                installment: inst,
                state_label: sb::fiscal_status_label_ru(&st),
                state: st,
                module_title: m_title,
                plan_title: p_title,
                buyer_email: email,
                amount: miropencart_templates::Kopecks(if off_k > 0 { off_k } else { elec_k }),
                fiscal_source: src.unwrap_or_else(|| "cloud_kassir_own_kkt".to_owned()),
                fiscal_url: url.unwrap_or_default(),
                provider_document_id: doc_id.unwrap_or_default(),
                last_error: err,
                created_at,
            }
        })
        .collect();

    let dispatches = raw_disp
        .into_iter()
        .map(|(inv_id, req_id, st, m_title, amt, bank_ref, started_at)| {
            miropencart_templates::AdminDispatchRow {
                invoice_id: inv_id.to_string(),
                request_id: req_id.to_string(),
                state: st,
                module_title: m_title,
                amount: miropencart_templates::Kopecks(amt),
                bank_reference: bank_ref.unwrap_or_default(),
                started_at,
            }
        })
        .collect();

    let notice = match query.notice.as_str() {
        "policy_saved" => "Режим работы подписок сохранён и сразу применён на витрине.".to_owned(),
        "policy_conflict" => "Настройки уже были изменены в другой вкладке — обновите страницу.".to_owned(),
        "dispatch_confirmed" => "Списание подтверждено, период подписки и лицензия продлены.".to_owned(),
        "dispatch_declined" => "Списание помечено отклонённым, покупателю отправлено уведомление.".to_owned(),
        "fiscal_retried" => "Задание фискализации возвращено в очередь на повторную отправку.".to_owned(),
        "fiscal_voided" => "Задание фискализации отменено.".to_owned(),
        "bad_ref" => "Для подтверждения списания укажите непустой номер транзакции банка.".to_owned(),
        _ => String::new(),
    };

    Ok(super::visitor::no_store(crate::error::HtmlTemplate(
        miropencart_templates::AdminSubscriptionsTemplate {
            lang,
            acquiring_ready: sb::acquiring_ready(&state),
            kassir_ready: subscription_register_ready(&state).await,
            autopay_ready: policy.autopay_allowed(),
            autopay_env_enabled: sb::autopay_enabled(),
            policy_revision: policy.revision,
            reminders:policy.reminders.clone(),retry_days:policy.dunning_days.iter().map(i16::to_string).collect::<Vec<_>>().join(", "),
            policy_label: sb::policy_mode_label_ru(&policy.mode),
            policy_mode: policy.mode,
            remind_before_days: policy.remind_before_days,
            policy_edit,
            policy_log,
            notice,
            filter_status,
            filter_model,
            query: search,
            page,
            has_next,
            active_subs,
            past_due_subs,
            paused_subs,
            mrr_kopecks: miropencart_templates::Kopecks(mrr_kopecks),
            auto_renew_pct,
            churn_30d_pct,
            pending_jobs,
            reconcile_jobs,
            issued_jobs,
            reconcile_dispatches,
            subscriptions,
            jobs,
            dispatches,
        },
    ))
    .into_response())
}

#[derive(Deserialize)]
pub struct AdminPolicyForm {
    pub reminders:String, pub retry_days:String,
    pub revision: i64,
    pub mode: String,
    pub remind_before_days: i16,
}

/// Owner updates platform subscription policy (`POST /admin/payments/subscriptions/policy`).
pub async fn admin_save_policy(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    headers: HeaderMap,
    Form(form): Form<AdminPolicyForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    if admin.user_id != super::admin_access::OWNER || !admin.fresh {
        return Err(AppError::Forbidden);
    }
    if !matches!(form.mode.as_str(), "off" | "manual_only" | "autopay") {
        return Err(AppError::BadRequest("Некорректный режим подписок".into()));
    }
    let retry:Vec<i16>=form.retry_days.split(',').map(str::trim).filter(|x|!x.is_empty()).map(|x|x.parse().unwrap_or(-1)).collect();
    if !matches!(form.reminders.as_str(),"all"|"off"|"before"|"failures") || retry.len()>7 || retry.iter().any(|d|!(1..=30).contains(d)) || retry.windows(2).any(|a|a[0]>=a[1]){
        return Err(AppError::BadRequest("Укажите до 7 дней по возрастанию от 1 до 30.".into()));
    }
    let remind_days = form.remind_before_days.clamp(0, 14);
    let mut tx = state.db.begin().await?;
    let next_rev: Option<i64> = sqlx::query_scalar(
        "UPDATE subscription_policy
         SET revision = revision + 1,
             mode = $2,
             remind_before_days = $3, reminders=$5, dunning_days=$6,
             updated_at = now(),
             updated_by = $4
         WHERE id = 1 AND revision = $1
         RETURNING revision",
    )
    .bind(form.revision)
    .bind(&form.mode)
    .bind(remind_days)
    .bind(admin.user_id).bind(&form.reminders).bind(&retry)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(new_rev) = next_rev else {
        return Ok(Redirect::to("/admin/payments/subscriptions?notice=policy_conflict#policy").into_response());
    };
    sqlx::query(
        "INSERT INTO subscription_policy_history (revision, actor, mode, remind_before_days,reminders,retry_days)
         VALUES ($1, $2, $3, $4,$5,$6)",
    )
    .bind(new_rev)
    .bind(admin.user_id)
    .bind(&form.mode)
    .bind(remind_days).bind(&form.reminders).bind(&retry)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    state.cache.bump_catalog();
    state.cache.bump_licensing();
    Ok(Redirect::to("/admin/payments/subscriptions?notice=policy_saved#policy").into_response())
}

#[derive(Deserialize)]
pub struct ReconcileDispatchForm {
    pub action: String,
    #[serde(default)]
    pub bank_reference: String,
    #[serde(default)]
    pub note: String,
}

/// Owner manually resolves a stuck renewal dispatch (`POST /admin/payments/subscriptions/dispatch/{invoice_id}`).
pub async fn admin_reconcile_dispatch(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    Path(invoice_id): Path<Uuid>,
    headers: HeaderMap,
    Form(form): Form<ReconcileDispatchForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    if admin.user_id != super::admin_access::OWNER || !admin.fresh {
        return Err(AppError::Forbidden);
    }
    let note: String = form.note.trim().chars().take(240).collect();
    match form.action.as_str() {
        "confirm" => {
            let bank_ref = form.bank_reference.trim();
            if bank_ref.is_empty() || bank_ref.len() > 120 || bank_ref.chars().any(char::is_control) {
                return Ok(Redirect::to("/admin/payments/subscriptions?notice=bad_ref#dispatches").into_response());
            }
            let mut tx = state.db.begin().await?;
            let inv: Option<(i64, String)> = sqlx::query_as(
                "SELECT amount_kopecks, provider FROM subscription_invoices WHERE id = $1 FOR UPDATE",
            )
            .bind(invoice_id)
            .fetch_optional(&mut *tx)
            .await?;
            let Some((amount_k, provider)) = inv else {
                return Err(AppError::NotFound);
            };
            let settled = subscriptions::apply_verified_renewal(
                &mut tx,
                invoice_id,
                &provider,
                bank_ref,
                amount_k,
                "RUB",
            )
            .await
            .map_err(|e| AppError::BadRequest(e.to_string()))?;
            if !settled {
                return Err(AppError::BadRequest("Счёт уже обработан или не может быть подтверждён".into()));
            }
            sqlx::query(
                "UPDATE renewal_dispatch
                 SET state = 'confirmed', bank_reference = $2
                 WHERE invoice_id = $1 AND state IN ('sending', 'reconcile')",
            )
            .bind(invoice_id)
            .bind(bank_ref)
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "INSERT INTO subscription_reconcile_log (actor_id, target_kind, invoice_id, action, reference, note)
                 VALUES ($1, 'dispatch', $2, 'confirm', $3, $4)",
            )
            .bind(admin.user_id)
            .bind(invoice_id)
            .bind(bank_ref)
            .bind(&note)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            state.cache.bump_licensing();
            crate::services::web_push::wake_worker();
            Ok(Redirect::to("/admin/payments/subscriptions?notice=dispatch_confirmed#dispatches").into_response())
        }
        "decline" => {
            let sub_id: Option<Uuid> = sqlx::query_scalar(
                "SELECT subscription_id FROM subscription_invoices WHERE id = $1",
            )
            .bind(invoice_id)
            .fetch_optional(&state.db)
            .await?;
            let Some(sub_id) = sub_id else {
                return Err(AppError::NotFound);
            };
            let reason = if note.is_empty() { "Отклонено при ручной сверке" } else { note.as_str() };
            crate::services::subscription_billing::mark_renewal_declined(&state, sub_id, invoice_id, reason)
                .await
                .map_err(|e| AppError::BadRequest(e.to_string()))?;
            let _ = sqlx::query(
                "UPDATE renewal_dispatch SET state = 'declined'
                 WHERE invoice_id = $1 AND state IN ('sending', 'reconcile')",
            )
            .bind(invoice_id)
            .execute(&state.db)
            .await;
            let _ = sqlx::query(
                "INSERT INTO subscription_reconcile_log (actor_id, target_kind, invoice_id, action, note)
                 VALUES ($1, 'dispatch', $2, 'decline', $3)",
            )
            .bind(admin.user_id)
            .bind(invoice_id)
            .bind(reason)
            .execute(&state.db)
            .await;
            Ok(Redirect::to("/admin/payments/subscriptions?notice=dispatch_declined#dispatches").into_response())
        }
        _ => Err(AppError::BadRequest("Неизвестное действие сверки".into())),
    }
}

#[derive(Deserialize)]
pub struct ReconcileFiscalForm {
    pub kind: String,
    pub installment: i32,
    pub action: String,
    #[serde(default)]
    pub note: String,
}

/// Owner manually retries or voids a fiscal receipt job (`POST /admin/payments/subscriptions/fiscal/{invoice_id}`).
pub async fn admin_reconcile_fiscal(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    Path(invoice_id): Path<Uuid>,
    headers: HeaderMap,
    Form(form): Form<ReconcileFiscalForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    if admin.user_id != super::admin_access::OWNER || !admin.fresh {
        return Err(AppError::Forbidden);
    }
    if !matches!(form.kind.as_str(), "income" | "support_offset" | "refund") || form.installment < 1 {
        return Err(AppError::BadRequest("Некорректные параметры задания".into()));
    }
    let note: String = form.note.trim().chars().take(240).collect();
    let mut tx = state.db.begin().await?;
    if note.is_empty(){return Err(AppError::BadRequest("Опишите основание для изменения задания".into()))}
    if sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM mspos_jobs m JOIN subscription_receipt_jobs j ON j.request_id=m.subscription_job WHERE j.invoice_id=$1 AND j.kind=$2 AND j.installment=$3 AND m.claimed_at IS NOT NULL)").bind(invoice_id).bind(&form.kind).bind(form.installment).fetch_one(&mut *tx).await? {
        return Err(AppError::BadRequest("Задание уже принято терминалом. Сначала сверьте документ с ОФД.".into()))
    }
    let notice = match form.action.as_str() {
        "retry" => {
            let res = sqlx::query(
                "UPDATE subscription_receipt_jobs
                 SET state = 'pending', next_attempt_at = now(), last_error = ''
                 WHERE invoice_id = $1 AND kind = $2 AND installment = $3 AND state = 'reconcile'",
            )
            .bind(invoice_id)
            .bind(&form.kind)
            .bind(form.installment)
            .execute(&mut *tx)
            .await?;
            if res.rows_affected() != 1 {
                return Err(AppError::BadRequest("Задание не находится на сверке".into()));
            }
            "fiscal_retried"
        }
        "void" => {
            let res = sqlx::query(
                "UPDATE subscription_receipt_jobs
                 SET state = 'voided', last_error = coalesce(nullif($4, ''), last_error)
                 WHERE invoice_id = $1 AND kind = $2 AND installment = $3
                   AND state IN ('reconcile', 'pending', 'awaiting_service')",
            )
            .bind(invoice_id)
            .bind(&form.kind)
            .bind(form.installment)
            .bind(&note)
            .execute(&mut *tx)
            .await?;
            if res.rows_affected() != 1 {
                return Err(AppError::BadRequest("Задание уже фискализировано или отменено".into()));
            }
            "fiscal_voided"
        }
        _ => return Err(AppError::BadRequest("Неизвестное действие".into())),
    };
    sqlx::query(
        "INSERT INTO subscription_reconcile_log
           (actor_id, target_kind, invoice_id, job_kind, installment, action, note)
         VALUES ($1, 'fiscal_job', $2, $3, $4, $5, $6)",
    )
    .bind(admin.user_id)
    .bind(invoice_id)
    .bind(&form.kind)
    .bind(form.installment)
    .bind(&form.action)
    .bind(&note)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Redirect::to(&format!("/admin/payments/subscriptions?notice={notice}#fiscal")).into_response())
}

/// Owner CSV Export of all platform subscriptions (`GET /admin/payments/subscriptions/export.csv`).
pub async fn admin_export_csv(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    axum::extract::Query(query): axum::extract::Query<AdminSubQuery>,
) -> Result<Response, AppError> {
    if admin.user_id != super::admin_access::OWNER {
        return Err(AppError::Forbidden);
    }
    use crate::services::subscription_billing as sb;
    let filter_status = match query.status.as_str() {
        "active" | "trialing" | "past_due" | "paused" | "canceled" | "expired" => query.status.clone(),
        _ => "all".to_owned(),
    };
    let filter_model = match query.model.as_str() {
        "active_license" | "updates_support" | "support" => query.model.clone(),
        _ => "all".to_owned(),
    };
    let search = query.q.trim().chars().take(120).collect::<String>();
    let search_like = if search.is_empty() {
        String::new()
    } else {
        format!("%{}%", search.to_lowercase())
    };
    let rows: Vec<(
        Uuid, String, String, String, String, String, String, i64, String,
        bool, String, Option<String>, Option<String>, i64, String,
    )> = sqlx::query_as(
        "SELECT s.id, m.title, p.title, p.billing_model,
                coalesce(nullif(su.display_name, ''), su.email),
                coalesce(bu.email, ''),
                s.status, s.price_kopecks, p.interval_unit, s.auto_renew,
                to_char(s.current_period_end AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY'),
                to_char(s.next_charge_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY'),
                to_char(s.grace_until AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY'),
                coalesce((SELECT sum(i.amount_kopecks) FROM subscription_invoices i
                          WHERE i.subscription_id = s.id AND i.status = 'paid'), 0)::bigint,
                s.last_charge_error
         FROM module_subscriptions s
         JOIN module_subscription_plans p ON p.id = s.plan_id
         JOIN modules m ON m.id = s.module_id
         JOIN users su ON su.id = s.seller_id
         JOIN users bu ON bu.id = s.buyer_id
         WHERE s.status <> 'pending_payment'
           AND ($1 = 'all' OR s.status = $1)
           AND ($2 = 'all' OR p.billing_model = $2)
           AND ($3 = '' OR lower(m.title) LIKE $3 OR lower(p.title) LIKE $3 OR lower(coalesce(bu.email, '')) LIKE $3 OR lower(coalesce(su.display_name, '')) LIKE $3 OR lower(coalesce(su.email, '')) LIKE $3)
         ORDER BY s.updated_at DESC
         LIMIT 10000",
    )
    .bind(&filter_status)
    .bind(&filter_model)
    .bind(&search_like)
    .fetch_all(&state.db)
    .await?;

    let mut csv = String::from("ID;Модуль;Тариф;Модель;Автор;Покупатель;Статус;Сумма_руб;Период;Автопродление;Оплачено_до;Следующее_списание;Льготный_до;Всего_оплачено_руб;Ошибка\n");
    for (id, m_title, p_title, model, seller, buyer, st, price_k, unit, auto, end_d, next_d, grace_d, total_k, err) in rows {
        let price_rub = format!("{}.{:02}", price_k / 100, (price_k % 100).abs());
        let total_rub = format!("{}.{:02}", total_k / 100, (total_k % 100).abs());
        let line = [
            sb::csv_cell(&id.to_string()),
            sb::csv_cell(&m_title),
            sb::csv_cell(&p_title),
            sb::csv_cell(sb::model_label_ru(&model)),
            sb::csv_cell(&seller),
            sb::csv_cell(&buyer),
            sb::csv_cell(sb::status_label_ru(&st)),
            sb::csv_cell(&price_rub),
            sb::csv_cell(&sb::interval_short_ru(&unit)),
            sb::csv_cell(if auto { "да" } else { "нет" }),
            sb::csv_cell(&end_d),
            sb::csv_cell(next_d.as_deref().unwrap_or("")),
            sb::csv_cell(grace_d.as_deref().unwrap_or("")),
            sb::csv_cell(&total_rub),
            sb::csv_cell(&err),
        ]
        .join(";");
        csv.push_str(&line);
        csv.push('\n');
    }
    Ok(csv_response("platform-subscriptions.csv", csv))
}

async fn subscription_register_ready(state:&AppState)->bool {
    let Ok(mut tx)=state.db.begin().await else{return false};
    match super::mspos::mode(&mut tx,state).await.as_deref(){
        Ok("mspos")=>sqlx::query_scalar("SELECT subscription_sdk FROM mspos_control").fetch_one(&mut *tx).await.unwrap_or(false),
        Ok("cloud_checks"|"cloud_kassir_own_kkt")=>true,
        _=>false
    }
}
