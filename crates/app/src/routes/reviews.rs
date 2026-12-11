use axum::{
    Form,
    extract::{Extension, Path, State},
    http::HeaderMap,
    response::{IntoResponse, Redirect},
};
use serde::Deserialize;
use uuid::Uuid;

use super::{auth, customer, visitor};
use crate::{error::AppError, i18n::ActiveLang, state::AppState};

const ELIGIBLE: &str = "
    SELECT m.id, paid.eligible IS TRUE AS paid,
           paid.eligible IS NULL AND free.buyer_id IS NOT NULL AS free,
           CASE WHEN paid.eligible IS TRUE THEN paid.version ELSE free.last_version END AS version
    FROM modules m
    LEFT JOIN LATERAL (
        SELECT true AS eligible, i.last_downloaded_version AS version
        FROM order_items i JOIN orders o ON o.id=i.order_id
        LEFT JOIN cloudpayments_orders c ON c.order_id=o.id
        LEFT JOIN business_orders b ON b.order_id=o.id
        WHERE i.module_id=m.id AND o.buyer_id=$2 AND o.paid_at IS NOT NULL
          AND o.status IN ('paid','refunded')
          AND ((o.provider='cloudpayments' AND NOT c.is_test AND NOT c.smoke)
            OR (o.provider='bank_invoice' AND NOT b.is_test AND b.reconciliation='verified'))
        ORDER BY (i.last_downloaded_version IS NOT NULL) DESC, o.paid_at DESC, o.id
        LIMIT 1
    ) paid ON true
    LEFT JOIN buyer_free_modules free ON free.module_id=m.id AND free.buyer_id=$2
    WHERE m.slug=$1 AND m.status='published' AND NOT m.is_demo AND m.seller_id<>$2
      AND (paid.eligible IS TRUE OR free.buyer_id IS NOT NULL)
      AND NOT EXISTS (SELECT FROM module_reviews r WHERE r.module_id=m.id AND r.author_id=$2)
";

pub(super) async fn can_review(
    state: &AppState,
    slug: &str,
    buyer: Option<Uuid>,
) -> Result<bool, AppError> {
    let Some(buyer) = buyer else { return Ok(false); };
    let sql = format!("SELECT EXISTS({ELIGIBLE})");
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(slug)
        .bind(buyer)
        .fetch_one(&state.db)
        .await?)
}

#[derive(Deserialize)]
pub(super) struct ReviewForm {
    rating: i16,
    body: String,
}

pub(super) async fn post(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path(slug): Path<String>,
    headers: HeaderMap,
    Form(form): Form<ReviewForm>,
) -> Result<impl IntoResponse, AppError> {
    auth::require_same_origin(&state, &headers)?;
    let buyer = customer::current(&state, &headers).await?.ok_or(AppError::Unauthorized)?;
    let body = form.body.trim();
    if !(1..=5).contains(&form.rating) || !(5..=2000).contains(&body.chars().count()) {
        return Err(AppError::BadRequest("Укажите оценку от 1 до 5 и напишите от 5 до 2 000 символов.".into()));
    }
    let sql = format!("INSERT INTO module_reviews
        (module_id,author_id,rating,body,is_verified_buyer,reviewed_free,reviewed_version)
        SELECT id,$2,$3,$4,paid,free,version FROM ({ELIGIBLE}) AS eligible
        ON CONFLICT (module_id,author_id) DO NOTHING");
    let mut tx = state.db.begin().await?;
    let module: Uuid = sqlx::query_scalar(
        "SELECT id FROM modules WHERE slug=$1 AND status='published' AND NOT is_demo FOR UPDATE",
    ).bind(&slug).fetch_optional(&mut *tx).await?.ok_or(AppError::NotFound)?;
    let change = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(&slug)
        .bind(buyer.id)
        .bind(form.rating)
        .bind(body)
        .execute(&mut *tx)
        .await?;
    if change.rows_affected() != 1 {
        return Err(AppError::Classified(
            axum::http::StatusCode::FORBIDDEN,
            "Оставить один отзыв можно после подтверждённой оплаты или скачивания бесплатного модуля из кабинета.",
            "review_eligibility",
        ));
    }
    sqlx::query(
        "UPDATE modules SET (rating_avg,reviews_count) = (
            SELECT coalesce(round(avg(rating),2),0),count(*)::int
            FROM module_reviews WHERE module_id=$1 AND (is_verified_buyer OR reviewed_free)
         ) WHERE id=$1",
    ).bind(module).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(visitor::no_store(Redirect::to(&reviews_url(&lang, &slug))))
}

#[derive(Deserialize)]
pub(super) struct ReplyForm {
    reply: String,
}

pub(super) async fn reply(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path((slug, review_id)): Path<(String, Uuid)>,
    headers: HeaderMap,
    Form(form): Form<ReplyForm>,
) -> Result<impl IntoResponse, AppError> {
    auth::require_same_origin(&state, &headers)?;
    let actor = match auth::admin_session(&state, &headers).await? {
        Some(admin) => admin.user_id,
        None => super::media::seller_id(&state, &headers).await?,
    };
    let reply = form.reply.trim();
    if !(1..=2000).contains(&reply.chars().count()) {
        return Err(AppError::BadRequest("Напишите ответ длиной до 2 000 символов.".into()));
    }
    let changed = sqlx::query(
        "UPDATE module_reviews r SET seller_reply=$4,seller_replied_at=now()
         FROM modules m WHERE r.id=$1 AND m.id=r.module_id AND m.slug=$2
           AND m.seller_id=$3 AND m.status='published' AND NOT m.is_demo",
    )
    .bind(review_id)
    .bind(&slug)
    .bind(actor)
    .bind(reply)
    .execute(&state.db)
    .await?;
    if changed.rows_affected() != 1 { return Err(AppError::NotFound); }
    Ok(visitor::no_store(Redirect::to(&reviews_url(&lang, &slug))))
}

fn reviews_url(lang: &str, slug: &str) -> String {
    miropencart_templates::locale::path(lang, &format!("/module/{slug}#section-reviews"))
}
