use axum::{
    Form,
    extract::{Extension, Path, State},
    http::{HeaderMap, HeaderValue},
    response::{IntoResponse, Redirect, Response},
};
use miropencart_templates::{ModuleReviewsPartialTemplate, ReviewView};
use serde::Deserialize;
use uuid::Uuid;

use super::{auth, customer, visitor};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    state::AppState,
};

pub(super) type CachedReviewRow = (Uuid, String, i16, String, bool, Option<String>, bool, Option<String>,String);

pub(super) async fn load_module_reviews_cached(
    state: &AppState,
    module_id: Uuid,
    lang: &str,
) -> Result<Vec<CachedReviewRow>, AppError> {
    let rev_key = format!("mod:rev:{module_id}:{lang}:{}:{}", state.cache.reviews_epoch(),state.cache.locale_epoch());
    let lang=lang.to_owned();
    let db_rev = state.db.clone();
    let cached = state
        .cache
        .get_or_load::<Vec<CachedReviewRow>, _, _>(
            rev_key,
            |rows| (rows.len() * 384 + 128) as u32,
            move || async move {
                let rows = sqlx::query_as(
                    "SELECT r.id, u.display_name, r.rating,coalesce(rt.title,r.body), r.is_verified_buyer,coalesce(st.title,r.seller_reply),
                            r.reviewed_free, r.reviewed_version,coalesce(u.photo_id::text,'')
                     FROM module_reviews r JOIN users u ON u.id = r.author_id
                     JOIN modules m ON m.id=r.module_id
                     LEFT JOIN community_ready rt ON rt.path='/module/'||m.slug||'#review-'||r.id AND rt.lang=$2
                     LEFT JOIN community_ready st ON st.path='/module/'||m.slug||'#reply-'||r.id AND st.lang=$2
                     WHERE r.module_id = $1 ORDER BY r.created_at DESC, r.id DESC",
                )
                .bind(module_id).bind(lang)
                .fetch_all(&db_rev)
                .await?;
                Ok(rows)
            },
        )
        .await?;
    Ok((*cached).clone())
}

async fn render_reviews_partial(
    state: &AppState,
    slug: &str,
    lang: &str,
    viewer_id: Option<Uuid>,
    notice: &str,
    toast: &str,
) -> Result<Response, AppError> {
    let (module_id, is_demo, seller_id): (Uuid, bool, Uuid) = sqlx::query_as(
        "SELECT id, is_demo, seller_id FROM modules WHERE slug = $1 AND status = 'published'",
    )
    .bind(slug)
    .fetch_optional(&state.db)
    .await?
    .ok_or(AppError::NotFound)?;

    let (rows, can_rev, is_admin) = tokio::try_join!(
        load_module_reviews_cached(state, module_id,lang),
        can_review(state, slug, viewer_id),
        async {
            if let Some(uid) = viewer_id {
                let adm: bool = sqlx::query_scalar("SELECT role_code IN ('admin','superadmin') FROM users WHERE id = $1")
                    .bind(uid)
                    .fetch_optional(&state.db)
                    .await?
                    .unwrap_or(false);
                Ok::<bool, AppError>(adm)
            } else {
                Ok(false)
            }
        },
    )?;

    let (reviews_count, review_sum) = rows
        .iter()
        .filter(|row| row.4 || row.6 || is_demo)
        .fold((0_i32, 0_f64), |(c, s), row| (c.saturating_add(1), s + f64::from(row.2)));
    let score = if reviews_count > 0 { review_sum / f64::from(reviews_count) } else { 0.0 };
    let rating = (score * 100.0).round() / 100.0;
    let can_reply = viewer_id == Some(seller_id) || is_admin;

    let reviews = rows
        .into_iter()
        .map(|(rid, author, stars, body, verified, reply, free, reviewed_version,photo)| ReviewView { photo,
            id: rid.to_string(),
            author,
            stars,
            body,
            verified,
            free,
            reviewed_version,
            seller_reply: reply,
        })
        .collect();

    let mut resp = visitor::no_store(HtmlTemplate(ModuleReviewsPartialTemplate {
        slug: slug.to_owned(),
        can_review: can_rev,
        can_reply,
        is_demo,
        reviews_count,
        rating,
        reviews,
        notice: notice.to_owned(),
    }));
    crate::delivery::vary_hx_request(&mut resp);
    let trig = serde_json::json!({ "miro:toast": { "message": toast, "tone": "success" } }).to_string();
    if let Ok(val) = HeaderValue::from_str(&trig) {
        resp.headers_mut().insert(
            axum::http::header::HeaderName::from_static("hx-trigger"),
            val,
        );
    }
    Ok(resp)
}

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
) -> Result<Response, AppError> {
    auth::require_same_origin(&state, &headers)?;
    let buyer = customer::current(&state, &headers).await?.ok_or(AppError::Unauthorized)?;
    let body = form.body.trim();
    if !(1..=5).contains(&form.rating) || !(5..=2000).contains(&body.chars().count()) {
        return Err(AppError::BadRequest("Укажите оценку от 1 до 5 и напишите от 5 до 2 000 символов.".into()));
    }
    let sql = format!("INSERT INTO module_reviews
        (module_id,author_id,rating,body,is_verified_buyer,reviewed_free,reviewed_version,source_lang)
        SELECT id,$2,$3,$4,paid,free,version,$5 FROM ({ELIGIBLE}) AS eligible
        ON CONFLICT (module_id,author_id) DO NOTHING");
    let mut tx = state.db.begin().await?;
    let (module, seller_id, module_title): (Uuid, Uuid, String) = sqlx::query_as(
        "SELECT id, seller_id, title FROM modules WHERE slug=$1 AND status='published' AND NOT is_demo FOR UPDATE",
    ).bind(&slug).fetch_optional(&mut *tx).await?.ok_or(AppError::NotFound)?;
    let change = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(&slug)
        .bind(buyer.id)
        .bind(form.rating)
        .bind(body).bind(&lang)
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
    state.cache.bump_reviews();
    let preview: String = body.chars().take(240).collect();
    let _ = crate::services::author_notifications::enqueue_event(
        &state.db,
        seller_id,
        crate::services::author_notifications::AuthorEventKind::Review,
        Some(&format!("review:{module}:{}", buyer.id)),
        &format!("Новый отзыв ({}/5) на «{module_title}»", form.rating),
        &preview,
        &format!("/module/{slug}#reviews"),
    )
    .await;
    if headers.contains_key("hx-request") {
        return render_reviews_partial(
            &state,
            &slug,
            &lang,
            Some(buyer.id),
            "Спасибо! Ваш отзыв опубликован и учтён в рейтинге.",
            "Отзыв опубликован",
        )
        .await;
    }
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
) -> Result<Response, AppError> {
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
        "UPDATE module_reviews r SET seller_reply=$4,reply_lang=$5,seller_replied_at=now()
         FROM modules m WHERE r.id=$1 AND m.id=r.module_id AND m.slug=$2
           AND m.seller_id=$3 AND m.status='published' AND NOT m.is_demo",
    )
    .bind(review_id)
    .bind(&slug)
    .bind(actor)
    .bind(reply).bind(&lang)
    .execute(&state.db)
    .await?;
    if changed.rows_affected() != 1 { return Err(AppError::NotFound); }
    state.cache.bump_reviews();
    if headers.contains_key("hx-request") {
        return render_reviews_partial(
            &state,
            &slug,
            &lang,
            Some(actor),
            "Ответ автора добавлен к отзыву.",
            "Ответ автора опубликован",
        )
        .await;
    }
    Ok(visitor::no_store(Redirect::to(&reviews_url(&lang, &slug))))
}

fn reviews_url(lang: &str, slug: &str) -> String {
    miropencart_templates::locale::path(lang, &format!("/module/{slug}#section-reviews"))
}
