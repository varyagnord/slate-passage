use axum::{
    Form,
    extract::{Extension, Path, Query, State},
    http::HeaderMap,
    response::{IntoResponse, Redirect},
};
use miropencart_templates::{
    Kopecks, PriceRuleView, SellerModuleLink, SellerModulesTemplate, SellerProduct,
    SellerProductTemplate,
};
use serde::Deserialize;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::auth::{AdminSession, require_same_origin};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    services::{pricing, video_embed::parse_video_embed},
    state::AppState,
};

pub async fn list(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    admin: Option<Extension<AdminSession>>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, AppError> {
    let (owner, prefix) = actor(&state, &headers, admin).await?;
    let rows: Vec<(Uuid, String, String)> = sqlx::query_as(
        "SELECT id,title,status FROM modules WHERE seller_id=$1 ORDER BY updated_at DESC LIMIT 200",
    )
    .bind(owner)
    .fetch_all(&state.db)
    .await?;
    let rows = rows
        .into_iter()
        .map(|(id, title, status)| SellerModuleLink {
            id: id.to_string(),
            title,
            status: match status.as_str() {
                "published" => "Опубликован",
                "draft" => "Черновик",
                "pending_review" => "На модерации",
                "rejected" => "Отклонён",
                _ => "В архиве",
            }
            .into(),
        })
        .collect();
    Ok(super::visitor::no_store(HtmlTemplate(
        SellerModulesTemplate { lang, rows, prefix },
    )))
}

pub(super) async fn actor(
    state: &AppState,
    headers: &HeaderMap,
    admin: Option<Extension<AdminSession>>,
) -> Result<(Uuid, &'static str), AppError> {
    match admin {
        Some(Extension(admin)) => Ok((admin.user_id, "/admin/modules")),
        None => Ok((
            super::media::seller_id(state, headers).await?,
            "/seller/modules",
        )),
    }
}

#[derive(Deserialize, Default)]
pub struct PreviewQuery {
    quantity: Option<i32>,
}

pub async fn new(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    admin: Option<Extension<AdminSession>>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, AppError> {
    let (_, prefix) = actor(&state, &headers, admin).await?;
    let categories = categories(&state).await?;
    Ok(super::visitor::no_store(HtmlTemplate(
        SellerProductTemplate {
            extra_categories: vec![],
            lang,
            item: SellerProduct::default(),
            prefix,
            categories,
            volume: Vec::new(),
            promotions: Vec::new(),
            coupons: Vec::new(),
            preview: None,
        },
    )))
}

async fn categories(state: &AppState) -> sqlx::Result<Vec<(String, String)>> {
    sqlx::query_as("SELECT id::text,name_ru FROM categories WHERE published ORDER BY sort_order,name_ru")
        .fetch_all(&state.db)
        .await
}

pub async fn edit(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    admin: Option<Extension<AdminSession>>,
    Path(id): Path<Uuid>,
    Query(query): Query<PreviewQuery>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, AppError> {
    let (owner, prefix) = actor(&state, &headers, admin).await?;
    editor(
        &state,
        lang,
        owner,
        prefix,
        id,
        query.quantity.map(|q| (q, String::new())),
    )
    .await
}

async fn editor(
    state: &AppState,
    lang: String,
    owner: Uuid,
    prefix: &'static str,
    id: Uuid,
    preview_input: Option<(i32, String)>,
) -> Result<axum::response::Response, AppError> {
    let (slug, title, summary, content, video, price, category, gallery): (
        String,
        String,
        String,
        String,
        String,
        i64,
        String,
        serde_json::Value,
    ) = sqlx::query_as(
        "SELECT slug,title,short_summary,description_html,
                coalesce(gallery_media->0->>'source_url',''),price_kopecks,category_id::text,gallery_media
            FROM modules WHERE id=$1 AND seller_id=$2",
    )
    .bind(id)
    .bind(owner)
    .fetch_optional(&state.db)
    .await?
    .ok_or(AppError::NotFound)?;
    let preview = if let Some((quantity, code)) = preview_input {
        let mut tx = state.db.begin().await?;
        let result = pricing::quote(&mut tx, id, price, quantity, &code, None).await?;
        tx.rollback().await?;
        Some((quantity, Kopecks(result.unit), Kopecks(result.total)))
    } else {
        None
    };
    let volume = rules(state, id, "volume").await?;
    let promotions = rules(state, id, "campaign").await?;
    let coupons = rules(state, id, "coupon").await?;
    Ok(super::visitor::no_store(HtmlTemplate(
        SellerProductTemplate {
            lang,
            prefix,
            categories: categories(state).await?,
            extra_categories: sqlx::query_scalar("SELECT category_id::text FROM module_extra_categories WHERE module_id=$1").bind(id).fetch_all(&state.db).await?,
            item: SellerProduct {
                id: id.to_string(),
                slug,
                title,
                summary,
                gallery: gallery.as_array().into_iter().flatten().filter_map(|entry| {
                    if entry["type"] != "image" { return None; }
                    let url = entry["url"].as_str()?.to_owned();
                    Some((url, entry["alt"].as_str().unwrap_or_default().to_owned()))
                }).collect(),
                content,
                video_url: video,
                price: rubles(price),
                category_id: category,
            },
            volume,
            promotions,
            coupons,
            preview,
        },
    )))
}

#[derive(Deserialize)]
pub struct GalleryForm {
    gallery: String,
}

#[derive(Deserialize)]
struct GalleryEntry {
    url: String,
    alt: String,
}

pub async fn save_gallery(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    admin: Option<Extension<AdminSession>>,
    headers: HeaderMap,
    Form(form): Form<GalleryForm>,
) -> Result<Redirect, AppError> {
    require_same_origin(&state, &headers)?;
    let (owner, prefix) = actor(&state, &headers, admin).await?;
    let invalid = || AppError::BadRequest("Проверьте изображения и подписи галереи".into());
    let entries: Vec<GalleryEntry> = serde_json::from_str(&form.gallery).map_err(|_| invalid())?;
    let mut urls = std::collections::HashSet::new();
    if entries.len() > 12 || entries.iter().any(|entry| entry.alt.chars().count() > 160 || !urls.insert(&entry.url)) {
        return Err(invalid());
    }
    let mut transaction = state.db.begin().await?;
    let current: serde_json::Value = sqlx::query_scalar(
        "SELECT gallery_media FROM modules WHERE id=$1 AND seller_id=$2 FOR UPDATE",
    ).bind(id).bind(owner).fetch_optional(&mut *transaction).await?.ok_or(AppError::NotFound)?;
    let mut gallery: Vec<_> = current.as_array().into_iter().flatten()
        .filter(|entry| entry["type"] != "image").cloned().collect();
    for entry in &entries {
        if !super::catalog::gallery_images(&current).any(|url| url == entry.url) {
            let (image, extension) = crate::services::media::image_location(&entry.url).ok_or_else(invalid)?;
            let owned: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM media_images WHERE id=$1 AND extension=$2 AND uploaded_by=$3)",
            ).bind(image).bind(extension).bind(owner).fetch_one(&mut *transaction).await?;
            if !owned { return Err(invalid()); }
        }
        gallery.push(serde_json::json!({"type":"image","url":entry.url,"alt":entry.alt.trim()}));
    }
    sqlx::query("UPDATE modules SET gallery_media=$2,updated_at=now() WHERE id=$1")
        .bind(id).bind(serde_json::Value::Array(gallery)).execute(&mut *transaction).await?;
    transaction.commit().await?;
    Ok(Redirect::to(&format!("{prefix}/{id}#gallery")))
}

#[derive(sqlx::FromRow)]
struct Rule {
    id: String,
    code: String,
    quantity: i32,
    discount: String,
    fixed: Option<i64>,
    start: String,
    end: String,
    max_uses: String,
    per_buyer: String,
    enabled: bool,
}

async fn rules(state: &AppState, module: Uuid, kind: &str) -> sqlx::Result<Vec<PriceRuleView>> {
    let query = match kind {
        "volume" => "SELECT id::text,'' AS code,min_qty AS quantity,discount_percent::text AS discount,
            NULL::bigint AS fixed,'' AS start,'' AS \"end\",'' AS max_uses,'' AS per_buyer,true AS enabled
            FROM module_volume_discounts WHERE module_id=$1 ORDER BY min_qty",
        "campaign" => "SELECT id::text,'' AS code,1 AS quantity,coalesce(discount_percent::text,'') AS discount,
            fixed_unit_kopecks AS fixed,coalesce(to_char(lower(active_period) AT TIME ZONE 'Europe/Moscow','YYYY-MM-DD\"T\"HH24:MI'),'') AS start,
            coalesce(to_char(upper(active_period) AT TIME ZONE 'Europe/Moscow','YYYY-MM-DD\"T\"HH24:MI'),'') AS \"end\",
            '' AS max_uses,'' AS per_buyer,enabled FROM module_timed_discounts WHERE module_id=$1 ORDER BY enabled DESC,lower(active_period) DESC",
        _ => "SELECT id::text,code,1 AS quantity,discount_percent::text AS discount,NULL::bigint AS fixed,
            coalesce(to_char(lower(active_period) AT TIME ZONE 'Europe/Moscow','YYYY-MM-DD\"T\"HH24:MI'),'') AS start,
            coalesce(to_char(upper(active_period) AT TIME ZONE 'Europe/Moscow','YYYY-MM-DD\"T\"HH24:MI'),'') AS \"end\",
            coalesce(max_uses::text,'') AS max_uses,coalesce(per_buyer::text,'') AS per_buyer,enabled
            FROM module_promo_codes WHERE module_id=$1 ORDER BY enabled DESC,code",
    };
    Ok(sqlx::query_as::<_, Rule>(query)
        .bind(module)
        .fetch_all(&state.db)
        .await?
        .into_iter()
        .map(|r| PriceRuleView {
            id: r.id,
            code: r.code,
            quantity: r.quantity,
            discount: r.discount,
            fixed: r.fixed.map(rubles).unwrap_or_default(),
            start: r.start,
            end: r.end,
            max_uses: r.max_uses,
            per_buyer: r.per_buyer,
            enabled: r.enabled,
        })
        .collect())
}

pub(super) fn rubles(amount: i64) -> String {
    format!("{}.{:02}", amount / 100, amount % 100)
}

pub(super) fn amount(input: &str) -> Option<i64> {
    let normalized = input.trim().replace(',', ".");
    let (whole, fraction) = normalized.split_once('.').unwrap_or((&normalized, ""));
    if whole.is_empty()
        || whole.len() > 10
        || fraction.len() > 2
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    Some(
        whole.parse::<i64>().ok()? * 100
            + fraction.parse::<i64>().unwrap_or(0) * if fraction.len() == 1 { 10 } else { 1 },
    )
}

#[derive(Deserialize)]
pub struct ProductForm {
    pub(super) slug: String,
    pub(super) title: String,
    pub(super) summary: String,
    pub(super) content: String,
    pub(super) category_id: Uuid,
    #[serde(default)]
    pub(super) extra_categories: Option<String>,
    pub(super) price: String,
    pub(super) video_url: String,
}

struct ValidProduct<'a> {
    slug: &'a str,
    title: &'a str,
    summary: &'a str,
    content: String,
    category_id: Uuid,
    price: i64,
    video: Option<&'a str>,
}

fn validate(form: &ProductForm) -> Result<ValidProduct<'_>, AppError> {
    let price = amount(&form.price)
        .filter(|v| *v <= 999_999_999)
        .ok_or_else(|| AppError::BadRequest("Укажите цену в рублях".into()))?;
    let slug = form.slug.trim();
    let title = form.title.trim();
    let summary = form.summary.trim();
    if slug.len() > 80
        || slug.split('-').any(|p| {
            p.is_empty()
                || !p
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
        || title.chars().count() < 3
        || title.chars().count() > 160
        || summary.is_empty()
        || summary.chars().count() > 400
        || form.content.len() > 60_000
        || form.content.trim().is_empty()
    {
        return Err(AppError::BadRequest(
            "Проверьте название, адрес, анонс и описание".into(),
        ));
    }
    let video = if form.video_url.trim().is_empty() {
        None
    } else {
        let url = form.video_url.trim();
        parse_video_embed(url).ok_or_else(|| {
            AppError::BadRequest("Укажите ссылку на видео поддерживаемого сервиса".into())
        })?;
        Some(url)
    };
    let content = super::media::clean_editor_html(&form.content);
    if content.trim().is_empty() {
        return Err(AppError::BadRequest("Добавьте описание модуля".into()));
    }
    Ok(ValidProduct { slug, title, summary, content, category_id:form.category_id, price, video })
}

async fn update_product(
    conn: impl sqlx::PgExecutor<'_>, id: Uuid, owner: Uuid, product: ValidProduct<'_>,
) -> Result<(), AppError> {
    let changed = sqlx::query(
            "UPDATE modules SET title=$3,short_summary=$4,description_html=$5,category_id=$6,
                price_kopecks=$7,is_free=$7=0,
                gallery_media=(CASE WHEN $8::text IS NULL THEN '[]'::jsonb
                    ELSE jsonb_build_array(jsonb_build_object('type','embed','source_url',$8::text)) END)
                    || jsonb_path_query_array(gallery_media,'$[*] ? (@.type != \"embed\")'),
                updated_at=now()
             WHERE id=$1 AND seller_id=$2",
    ).bind(id).bind(owner).bind(product.title).bind(product.summary).bind(&product.content)
        .bind(product.category_id).bind(product.price).bind(product.video).execute(conn).await?;
    if changed.rows_affected()!=1 {
        return Err(AppError::NotFound);
    }
    Ok(())
}

async fn ensure_category(tx: &mut sqlx::Transaction<'_,sqlx::Postgres>, category: Uuid) -> Result<(), AppError> {
    sqlx::query_scalar::<_,Uuid>("SELECT id FROM categories WHERE id=$1 AND published FOR SHARE")
        .bind(category).fetch_optional(&mut **tx).await?
        .ok_or_else(||AppError::BadRequest("Выберите опубликованный раздел.".into()))?;
    Ok(())
}

fn parse_extra_categories(input: &str) -> Result<Vec<Uuid>, AppError> {
    let bad = || AppError::BadRequest("Проверьте дополнительные разделы.".into());
    let mut ids = input.split(',').filter(|v|!v.is_empty()).map(Uuid::parse_str)
        .collect::<Result<Vec<_>,_>>().map_err(|_|bad())?;
    if ids.len()>20 {return Err(bad());}
    ids.sort_unstable();
    ids.dedup();
    Ok(ids)
}

pub(super) async fn update_api(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>, id: Uuid, owner: Uuid, form: &ProductForm,
) -> Result<(), AppError> {
    ensure_category(tx,form.category_id).await?;
    update_product(&mut **tx,id,owner,validate(form)?).await?;
    sqlx::query("DELETE FROM module_extra_categories WHERE module_id=$1 AND category_id=$2")
        .bind(id).bind(form.category_id).execute(&mut **tx).await?;
    Ok(())
}

async fn save(
    state: &AppState,
    owner: Uuid,
    prefix: &str,
    id: Option<Uuid>,
    form: ProductForm,
) -> Result<Redirect, AppError> {
    let product = validate(&form)?;
    let primary = product.category_id;
    let extras = form.extra_categories.as_deref().map(parse_extra_categories).transpose()?;
    let mut tx = state.db.begin().await?;
    ensure_category(&mut tx, primary).await?;
    if let Some(extras) = &extras {
        for &category in extras {ensure_category(&mut tx,category).await?;}
    }
    let id = if let Some(id) = id {
        update_product(&mut *tx, id, owner, product).await?;
        id
    } else {
        sqlx::query_scalar(
            "INSERT INTO modules(seller_id,category_id,slug,title,short_summary,description_html,price_kopecks,is_free,status,gallery_media)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$7=0,'draft',
                CASE WHEN $8::text IS NULL THEN '[]'::jsonb ELSE jsonb_build_array(jsonb_build_object('type','embed','source_url',$8::text)) END)
             ON CONFLICT (slug) DO NOTHING RETURNING id",
        ).bind(owner).bind(product.category_id).bind(product.slug).bind(product.title).bind(product.summary).bind(&product.content).bind(product.price).bind(product.video)
        .fetch_optional(&mut *tx).await?.ok_or_else(|| AppError::BadRequest("Этот адрес модуля уже занят".into()))?
    };
    if let Some(mut extras) = extras {
        extras.retain(|category| *category != primary);
        sqlx::query("DELETE FROM module_extra_categories WHERE module_id=$1 AND NOT(category_id=ANY($2))")
            .bind(id).bind(&extras).execute(&mut *tx).await?;
        sqlx::query("INSERT INTO module_extra_categories(module_id,category_id) SELECT $1,id FROM unnest($2::uuid[]) id ON CONFLICT DO NOTHING")
            .bind(id).bind(extras).execute(&mut *tx).await?;
    } else {
        sqlx::query("DELETE FROM module_extra_categories WHERE module_id=$1 AND category_id=$2").bind(id).bind(primary).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    *state.presentation.lock().await = None;
    Ok(Redirect::to(&format!("{prefix}/{id}")))
}

pub async fn create(
    State(state): State<AppState>,
    admin: Option<Extension<AdminSession>>,
    headers: HeaderMap,
    Form(form): Form<ProductForm>,
) -> Result<Redirect, AppError> {
    require_same_origin(&state, &headers)?;
    let (owner, prefix) = actor(&state, &headers, admin).await?;
    save(&state, owner, prefix, None, form).await
}

pub async fn update(
    State(state): State<AppState>,
    admin: Option<Extension<AdminSession>>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Form(form): Form<ProductForm>,
) -> Result<Redirect, AppError> {
    require_same_origin(&state, &headers)?;
    let (owner, prefix) = actor(&state, &headers, admin).await?;
    save(&state, owner, prefix, Some(id), form).await
}

#[derive(Deserialize)]
pub struct RuleForm {
    id: Option<String>,
    kind: String,
    action: String,
    quantity: Option<i32>,
    discount: Option<String>,
    fixed: Option<String>,
    start: Option<String>,
    end: Option<String>,
    code: Option<String>,
    max_uses: Option<String>,
    per_buyer: Option<String>,
    enabled: Option<String>,
}

fn number<T: std::str::FromStr>(input: Option<&str>) -> Result<Option<T>, AppError> {
    match input.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => s.parse().map(Some).map_err(|_| invalid_rule()),
        None => Ok(None),
    }
}

fn invalid_rule() -> AppError {
    AppError::BadRequest(
        "Проверьте параметры правила и даты. Одновременно может действовать одна акция.".into(),
    )
}

pub async fn save_rule(
    State(state): State<AppState>,
    admin: Option<Extension<AdminSession>>,
    Path(module): Path<Uuid>,
    headers: HeaderMap,
    Form(form): Form<RuleForm>,
) -> Result<Redirect, AppError> {
    require_same_origin(&state, &headers)?;
    let (owner, prefix) = actor(&state, &headers, admin).await?;
    let mut tx = state.db.begin().await?;
    let base: i64 = sqlx::query_scalar(
        "SELECT price_kopecks FROM modules WHERE id=$1 AND seller_id=$2 FOR UPDATE",
    )
    .bind(module)
    .bind(owner)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;
    let id = form
        .id
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(Uuid::parse_str)
        .transpose()
        .map_err(|_| invalid_rule())?;
    if form.action == "remove" {
        let id = id.ok_or_else(invalid_rule)?;
        let sql = match form.kind.as_str() {
            "volume" => "DELETE FROM module_volume_discounts WHERE id=$1 AND module_id=$2",
            "campaign" => {
                "UPDATE module_timed_discounts SET enabled=false WHERE id=$1 AND module_id=$2"
            }
            "coupon" => "UPDATE module_promo_codes SET enabled=false WHERE id=$1 AND module_id=$2",
            _ => return Err(invalid_rule()),
        };
        sqlx::query(sql)
            .bind(id)
            .bind(module)
            .execute(&mut *tx)
            .await?;
    } else if form.action == "save" {
        let result = write_rule(&mut tx, module, id, base, form).await;
        match result {
            Err(AppError::Database(sqlx::Error::Database(e)))
                if matches!(
                    e.code().as_deref(),
                    Some("23P01" | "23505" | "23514" | "22000" | "22007" | "22008")
                ) =>
            {
                return Err(invalid_rule());
            }
            other => other?,
        }
    } else {
        return Err(invalid_rule());
    }
    tx.commit().await?;
    Ok(Redirect::to(&format!("{prefix}/{module}#pricing")))
}

async fn write_rule(
    tx: &mut Transaction<'_, Postgres>,
    module: Uuid,
    id: Option<Uuid>,
    base: i64,
    form: RuleForm,
) -> Result<(), AppError> {
    let discount: Option<i16> = number(form.discount.as_deref())?;
    let table = match form.kind.as_str() {
        "volume" => "module_volume_discounts",
        "campaign" => "module_timed_discounts",
        "coupon" => "module_promo_codes",
        _ => return Err(invalid_rule()),
    };
    if let Some(id) = id {
        let sql = format!("SELECT EXISTS(SELECT 1 FROM {table} WHERE id=$1 AND module_id=$2)");
        let owned: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .bind(module)
            .fetch_one(&mut **tx)
            .await?;
        if !owned {
            return Err(AppError::NotFound);
        }
    }
    let enabled = form.enabled.is_some();
    let start = form.start.filter(|s| !s.is_empty());
    let end = form.end.filter(|s| !s.is_empty());
    if let (Some(start), Some(end)) = (&start, &end)
        && start >= end
    {
        return Err(invalid_rule());
    }
    match form.kind.as_str() {
        "volume" => {
            let quantity = form
                .quantity
                .filter(|q| (2..=100).contains(q))
                .ok_or_else(invalid_rule)?;
            let discount = discount
                .filter(|d| (1..=75).contains(d))
                .ok_or_else(invalid_rule)?;
            sqlx::query("INSERT INTO module_volume_discounts(id,module_id,min_qty,discount_percent)
                VALUES (coalesce($1,uuidv7()),$2,$3,$4)
                ON CONFLICT(id) DO UPDATE SET min_qty=excluded.min_qty,discount_percent=excluded.discount_percent")
            .bind(id).bind(module).bind(quantity).bind(discount).execute(&mut **tx).await?;
        }
        "campaign" => {
            let fixed = form
                .fixed
                .filter(|s| !s.trim().is_empty())
                .map(|s| {
                    amount(&s)
                        .filter(|value| *value > 0 && *value < base)
                        .ok_or_else(invalid_rule)
                })
                .transpose()?;
            if discount.is_some() == fixed.is_some()
                || discount.is_some_and(|d| !(1..=90).contains(&d))
            {
                return Err(invalid_rule());
            }
            sqlx::query("INSERT INTO module_timed_discounts(id,module_id,discount_percent,fixed_unit_kopecks,active_period,enabled)
                VALUES (coalesce($1,uuidv7()),$2,$3,$4,tstzrange($5::text::timestamp AT TIME ZONE 'Europe/Moscow',$6::text::timestamp AT TIME ZONE 'Europe/Moscow','[)'),$7)
                ON CONFLICT(id) DO UPDATE SET discount_percent=excluded.discount_percent,fixed_unit_kopecks=excluded.fixed_unit_kopecks,active_period=excluded.active_period,enabled=excluded.enabled")
            .bind(id).bind(module).bind(discount).bind(fixed).bind(start).bind(end).bind(enabled).execute(&mut **tx).await?;
        }
        _ => {
            let code = pricing::normalize_code(form.code.as_deref().unwrap_or_default())
                .ok_or_else(invalid_rule)?;
            let discount = discount
                .filter(|d| (1..=90).contains(d))
                .ok_or_else(invalid_rule)?;
            let max_uses: Option<i32> = number(form.max_uses.as_deref())?;
            let per_buyer: Option<i32> = number(form.per_buyer.as_deref())?;
            if max_uses.is_some_and(|v| v < 1) || per_buyer.is_some_and(|v| v < 1) {
                return Err(invalid_rule());
            }
            sqlx::query("INSERT INTO module_promo_codes(id,module_id,code,discount_percent,max_uses,per_buyer,active_period,enabled)
                VALUES (coalesce($1,uuidv7()),$2,$3,$4,$5,$6,tstzrange($7::text::timestamp AT TIME ZONE 'Europe/Moscow',$8::text::timestamp AT TIME ZONE 'Europe/Moscow','[)'),$9)
                ON CONFLICT(id) DO UPDATE SET code=excluded.code,discount_percent=excluded.discount_percent,max_uses=excluded.max_uses,per_buyer=excluded.per_buyer,active_period=excluded.active_period,enabled=excluded.enabled")
            .bind(id).bind(module).bind(code).bind(discount).bind(max_uses).bind(per_buyer).bind(start).bind(end).bind(enabled)
            .execute(&mut **tx).await?;
        }
    }
    Ok(())
}

#[derive(Deserialize)]
pub struct PreviewForm {
    quantity: i32,
    code: String,
}

pub async fn preview(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    admin: Option<Extension<AdminSession>>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Form(form): Form<PreviewForm>,
) -> Result<impl IntoResponse, AppError> {
    require_same_origin(&state, &headers)?;
    let (owner, prefix) = actor(&state, &headers, admin).await?;
    editor(
        &state,
        lang,
        owner,
        prefix,
        id,
        Some((form.quantity, form.code)),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_currency_without_rounding() {
        assert_eq!(amount("490"), Some(49_000));
        assert_eq!(amount("9,5"), Some(950));
        assert_eq!(amount("9.01"), Some(901));
        assert_eq!(amount("-1"), None);
        assert_eq!(amount("9.001"), None);
    }
}
