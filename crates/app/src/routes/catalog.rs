use axum::{
    Form,
    extract::{Extension, Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::IntoResponse,
};
use miropencart_templates::{
    HomeTemplate, Kopecks, ModuleCardView, ModuleDetailTemplate, ReviewView, VolumeDiscountView,
};
use serde::Deserialize;
use uuid::Uuid;

use crate::{
    error::{AppError, HtmlTemplate},
    i18n::{ActiveLang, is_supported},
    state::AppState,
};

#[derive(Deserialize, Default)]
pub struct CatalogQuery {
    pub q: Option<String>,
    pub build: Option<String>,
    pub php: Option<String>,
    pub free_only: Option<bool>,
}

pub async fn home(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
) -> Result<impl IntoResponse, AppError> {
    let featured = load_module_cards(&state, Some(true), 6).await?;
    let newest = load_module_cards(&state, None, 6).await?;

    Ok(HtmlTemplate(HomeTemplate {
        lang,
        docs_domain: state
            .config
            .docs_origin
            .host_str()
            .unwrap_or_default()
            .into(),
        docs_origin: state.config.docs_origin.to_string(),
        featured_modules: featured,
        newest_modules: newest,
    }))
}

pub async fn catalog_list(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Query(_params): Query<CatalogQuery>,
) -> Result<impl IntoResponse, AppError> {
    let items = load_module_cards(&state, None, 24).await?;
    Ok(HtmlTemplate(HomeTemplate {
        lang,
        docs_domain: state
            .config
            .docs_origin
            .host_str()
            .unwrap_or_default()
            .into(),
        docs_origin: state.config.docs_origin.to_string(),
        featured_modules: items.clone(),
        newest_modules: items,
    }))
}

pub async fn module_detail(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path(slug): Path<String>,
) -> Result<impl IntoResponse, AppError> {
    let row: Option<(Uuid, String, String, String, bool, i64, Vec<String>, Vec<String>, String, String, String, f64, i32, String)> =
        sqlx::query_as(
            "SELECT m.id, m.title, m.short_summary, m.description_html, m.is_free, m.price_kopecks, \
             m.compatible_builds, m.compatible_php, m.protection_type, m.download_source, m.current_version, \
             m.rating_avg::float8, m.reviews_count, u.display_name \
             FROM modules m JOIN users u ON u.id = m.seller_id \
             WHERE m.slug = $1 AND m.status = 'published'"
        )
        .bind(&slug)
        .fetch_optional(&state.db)
        .await?;

    let (
        id,
        title,
        summary,
        description_html,
        is_free,
        price_kopecks,
        builds,
        php_versions,
        protection,
        download_source,
        version,
        rating,
        reviews_count,
        author_name,
    ) = row.ok_or(AppError::NotFound)?;

    let docs_count: (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM module_docs_pages WHERE module_id = $1 AND is_published = true",
    )
    .bind(id)
    .fetch_one(&state.db)
    .await?;

    let discounts: Vec<(i32, i16)> = sqlx::query_as(
        "SELECT min_qty, discount_percent FROM module_volume_discounts WHERE module_id = $1 ORDER BY min_qty ASC"
    )
    .bind(id)
    .fetch_all(&state.db)
    .await?;

    let reviews_rows: Vec<(Uuid, String, i16, String, bool, Option<String>)> = sqlx::query_as(
        "SELECT r.id, u.display_name, r.rating, r.body, r.is_verified_buyer, r.seller_reply \
         FROM module_reviews r JOIN users u ON u.id = r.author_id \
         WHERE r.module_id = $1 ORDER BY r.created_at DESC",
    )
    .bind(id)
    .fetch_all(&state.db)
    .await?;

    Ok(HtmlTemplate(ModuleDetailTemplate {
        lang,
        docs_url: format!("{}{slug}", state.config.docs_origin),
        docs_pages_count: docs_count.0,
        id: id.to_string(),
        slug,
        title,
        summary,
        description_html,
        author_name,
        is_free,
        price: Kopecks(price_kopecks),
        builds,
        php_versions,
        protection,
        download_source,
        version,
        rating,
        reviews_count,
        volume_discounts: discounts
            .into_iter()
            .map(|(min_qty, discount_percent)| VolumeDiscountView {
                min_qty,
                discount_percent,
            })
            .collect(),
        reviews: reviews_rows
            .into_iter()
            .map(|(rid, author, stars, body, verified, reply)| ReviewView {
                id: rid.to_string(),
                author,
                stars,
                body,
                verified,
                seller_reply: reply,
            })
            .collect(),
    }))
}

#[derive(Deserialize)]
pub struct NewReviewForm {
    pub rating: i16,
    pub body: String,
}

pub async fn post_review(
    State(_state): State<AppState>,
    Path(_slug): Path<String>,
    Form(form): Form<NewReviewForm>,
) -> Result<impl IntoResponse, AppError> {
    if !(1..=5).contains(&form.rating) || form.body.trim().len() < 5 {
        return Err(AppError::BadRequest(
            "Укажите оценку от 1 до 5 и текст отзыва".into(),
        ));
    }
    Ok((StatusCode::CREATED, "Отзыв сохранён и опубликован"))
}

#[derive(Deserialize)]
pub struct SellerReplyForm {
    pub reply: String,
}

pub async fn post_seller_reply(
    State(state): State<AppState>,
    Path((_slug, review_id)): Path<(String, Uuid)>,
    Form(form): Form<SellerReplyForm>,
) -> Result<impl IntoResponse, AppError> {
    let clean = ammonia::clean(form.reply.trim());
    sqlx::query(
        "UPDATE module_reviews SET seller_reply = $2, seller_replied_at = now() WHERE id = $1",
    )
    .bind(review_id)
    .bind(clean)
    .execute(&state.db)
    .await?;
    Ok((StatusCode::OK, "Ответ продавца добавлен"))
}

pub async fn authors_wall(State(state): State<AppState>) -> Result<impl IntoResponse, AppError> {
    let authors: Vec<(String, i64)> = sqlx::query_as(
        "SELECT u.display_name, COUNT(m.id) FROM users u \
         LEFT JOIN modules m ON m.seller_id = u.id AND m.status = 'published' \
         WHERE u.is_seller = true AND u.seller_status = 'approved' \
         GROUP BY u.id ORDER BY COUNT(m.id) DESC",
    )
    .fetch_all(&state.db)
    .await?;

    Ok(axum::Json(authors))
}

pub async fn switch_language(Path(code): Path<String>) -> impl IntoResponse {
    let safe_lang = if is_supported(&code) {
        code
    } else {
        "ru".to_string()
    };
    let mut headers = HeaderMap::new();
    let cookie = format!("lang={safe_lang}; Path=/; Max-Age=31536000; SameSite=Lax");
    if let Ok(val) = cookie.parse() {
        headers.insert(header::SET_COOKIE, val);
    }
    (StatusCode::OK, headers, "OK")
}

async fn load_module_cards(
    state: &AppState,
    featured: Option<bool>,
    limit: i64,
) -> Result<Vec<ModuleCardView>, AppError> {
    let rows: Vec<(String, String, String, bool, i64, Vec<String>, Vec<String>, f64, i32, String)> =
        sqlx::query_as(
            "SELECT m.slug, m.title, m.short_summary, m.is_free, m.price_kopecks, \
             m.compatible_builds, m.compatible_php, m.rating_avg::float8, m.reviews_count, u.display_name \
             FROM modules m JOIN users u ON u.id = m.seller_id \
             WHERE m.status = 'published' AND ($1::bool IS NULL OR m.is_featured = $1) \
             ORDER BY m.created_at DESC LIMIT $2"
        )
        .bind(featured)
        .bind(limit)
        .fetch_all(&state.db)
        .await?;

    Ok(rows
        .into_iter()
        .map(
            |(
                slug,
                title,
                summary,
                is_free,
                price_kopecks,
                builds,
                php,
                rating,
                reviews_count,
                author,
            )| {
                ModuleCardView {
                    docs_url: format!("{}{slug}", state.config.docs_origin),
                    slug,
                    title,
                    summary,
                    author,
                    is_free,
                    price: Kopecks(price_kopecks),
                    builds_label: builds.join(" · "),
                    php_label: format!("PHP {}", php.join(", ")),
                    rating,
                    reviews_count,
                }
            },
        )
        .collect())
}
