use axum::{
    Form,
    extract::{Extension, Path, Query, State},
    http::HeaderMap,
    response::{IntoResponse, Redirect},
};
use miropencart_templates::{
    Kopecks, PriceRuleView, SellerModuleLink, SellerModulesTemplate, SellerProduct,
    SellerProductTemplate, SellerTransferTemplate, TransferSourceSummary,
};
use serde::Deserialize;
use sqlx::{Postgres, Transaction, types::Json};
use uuid::Uuid;

use super::auth::{AdminSession, require_same_origin};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    services::{pricing, video_embed::parse_video_embed},
    state::AppState,
};

const MAX_FAQ_PAIRS: usize = 12;
type Faq = Vec<(String, String)>;

#[allow(dead_code)]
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

pub(super) async fn edit_scope(
    state: &AppState,
    headers: &HeaderMap,
    admin: Option<Extension<AdminSession>>,
) -> Result<(Uuid, Option<Uuid>, &'static str, bool), AppError> {
    match admin {
        Some(Extension(admin)) => {
            let can_edit_any =
                super::admin_modules::has_permission(state, &admin, "modules.edit_any").await?;
            let filter = if can_edit_any {
                None
            } else {
                Some(admin.user_id)
            };
            Ok((admin.user_id, filter, "/admin/modules", true))
        }
        None => {
            let seller = super::media::seller_id(state, headers).await?;
            Ok((seller, Some(seller), "/seller/modules", false))
        }
    }
}

#[derive(Deserialize, Default)]
pub struct PreviewQuery {
    quantity: Option<i32>,
}

#[derive(Deserialize)]
pub struct NewProductQuery { kind: Option<String> }

pub async fn new(
    Query(query): Query<NewProductQuery>,
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    admin: Option<Extension<AdminSession>>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, AppError> {
    let (_, prefix) = actor(&state, &headers, admin).await?;
    let categories = categories(&state).await?;
    let mut item = SellerProduct::default();
    let mut listing = ("module".to_owned(),String::new(),String::new(),String::new(),String::new());
    if query.kind.as_deref() == Some("theme") {
        item.category_id = sqlx::query_scalar("SELECT id::text FROM categories WHERE slug='themes' AND published")
            .fetch_optional(&state.db).await?.ok_or(AppError::NotFound)?;
        listing.0 = "theme".into();
    }
    Ok(super::visitor::no_store(HtmlTemplate(
        SellerProductTemplate { listing,
            demand_topic_options: super::ecosystem::DEMAND_TOPICS.iter().map(|s| (*s).to_owned()).collect(),
            specs:super::specs::options(&state,None).await?,
            extra_categories: vec![],
            lang,
            test_copy:true,
            item,
            prefix,
            categories,
            volume: Vec::new(),
            promotions: Vec::new(),
            coupons: Vec::new(),
            preview: None,
        },
    )))
}

pub async fn transfer_page(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, AppError> {
    let seller = super::media::seller_id(&state, &headers).await?;
    let db = &state.db;
    let (categories, raw_sources, active_counts, vcs_count) = tokio::try_join!(
        categories(&state),
        async {
            sqlx::query_as::<_, (Uuid, String, String, bool, Option<Uuid>, String)>(
                "SELECT id, address, phase, (proved_at IS NOT NULL),                         CASE WHEN expires > now() AND phase = 'pending' THEN challenge END,                         coalesce(reason, '')                  FROM import_sources WHERE seller = $1 ORDER BY created DESC LIMIT 40",
            )
            .bind(seller)
            .fetch_all(db)
            .await
            .map_err(AppError::from)
        },
        async {
            sqlx::query_as::<_, (i64, i64)>(
                "SELECT count(*) FILTER (WHERE phase = 'queued')::bigint, count(*)::bigint                  FROM import_rows                  WHERE seller = $1 AND batch = (                      SELECT batch FROM import_rows WHERE seller = $1 AND phase = 'queued' ORDER BY id DESC LIMIT 1                  )",
            )
            .bind(seller)
            .fetch_one(db)
            .await
            .map_err(AppError::from)
        },
        async {
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*)::bigint FROM module_vcs_sync WHERE seller_id = $1 AND enabled = true",
            )
            .bind(seller)
            .fetch_one(db)
            .await
            .map_err(AppError::from)
        }
    )?;
    let sources: Vec<TransferSourceSummary> = raw_sources
        .into_iter()
        .map(|(id, address, phase, proved, token, reason)| TransferSourceSummary {
            id: id.to_string(),
            address,
            phase,
            proved,
            token: token.map(|t| t.to_string()).unwrap_or_default(),
            reason,
        })
        .collect();
    let verified_count = sources.iter().filter(|s| s.phase == "verified").count();
    Ok(super::visitor::no_store(HtmlTemplate(
        SellerTransferTemplate {
            lang,
            categories,
            sources,
            verified_count,
            active_queued: active_counts.0,
            active_total: active_counts.1,
            vcs_count,
            prefix: "/seller/modules",
        },
    )))
}

async fn categories(state: &AppState) -> Result<Vec<(String, String)>, AppError> {
    let key = format!("seller:categories:{}", state.cache.catalog_epoch());
    let db = state.db.clone();
    let cached = state
        .cache
        .get_or_load::<Vec<(String, String)>, _, _>(
            key,
            |rows| (rows.len() * 64 + 64) as u32,
            move || async move {
                let rows: Vec<(String, String)> = sqlx::query_as(
                    "SELECT id::text,name_ru FROM categories WHERE published ORDER BY sort_order,name_ru",
                )
                .fetch_all(&db)
                .await?;
                Ok(rows)
            },
        )
        .await?;
    Ok((*cached).clone())
}

pub async fn edit(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    admin: Option<Extension<AdminSession>>,
    Path(id): Path<Uuid>,
    Query(query): Query<PreviewQuery>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, AppError> {
    let (_, owner_filter, prefix, _) = edit_scope(&state, &headers, admin).await?;
    editor(
        &state,
        lang,
        owner_filter,
        prefix,
        id,
        query.quantity.map(|q| (q, String::new())),
    )
    .await
}

async fn editor(
    state: &AppState,
    lang: String,
    owner: Option<Uuid>,
    prefix: &'static str,
    id: Uuid,
    preview_input: Option<(i32, String)>,
) -> Result<axum::response::Response, AppError> {
    let (slug, title, summary, content, cover, price, category, gallery, search_title, search_description, faq, featured, test_copy, Json(listing)): (
        String,
        String,
        String,
        String,
        String,
        i64,
        String,
        serde_json::Value,
        String,
        String,
        Json<Faq>,
        bool, bool, Json<(String,String,String,String,String)>,
    ) = sqlx::query_as(
        "SELECT m.slug,m.title,m.short_summary,m.description_html,
                coalesce(m.cover_url,''),m.price_kopecks,m.category_id::text,m.gallery_media,
                coalesce(e.search_title,''),coalesce(e.search_description,''),coalesce(e.faq,'[]'::jsonb),m.is_featured,m.test_copy,jsonb_build_array(m.listing_kind,coalesce(m.demo_storefront_url,''),coalesce(m.demo_admin_url,''),coalesce(m.pagespeed_mobile::text,''),coalesce(m.pagespeed_desktop::text,''))
            FROM modules m LEFT JOIN module_editorial e ON e.module_id=m.id AND e.lang=m.source_lang
            WHERE m.id=$1 AND ($2::uuid IS NULL OR m.seller_id=$2)",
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
    let ((volume, promotions, coupons), cats, extra_categories, demand_topics) = tokio::try_join!(
        async { rules(state, id).await.map_err(AppError::from) },
        categories(state),
        async {
            sqlx::query_scalar::<_, String>(
                "SELECT category_id::text FROM module_extra_categories WHERE module_id=$1",
            )
            .bind(id)
            .fetch_all(&state.db)
            .await
            .map_err(AppError::from)
        },
        async {
            sqlx::query_scalar::<_, Vec<String>>(
                "SELECT demand_topics FROM modules WHERE id=$1",
            )
            .bind(id)
            .fetch_one(&state.db)
            .await
            .map_err(AppError::from)
        },
    )?;
    Ok(super::visitor::no_store(HtmlTemplate(
        SellerProductTemplate { listing,
            demand_topic_options: super::ecosystem::DEMAND_TOPICS.iter().map(|s| (*s).to_owned()).collect(),
            specs:super::specs::options(&state,Some(id)).await?,
            lang,
            prefix,
            categories: cats,
            extra_categories,
            test_copy,
            item: SellerProduct {
                search_title,
                search_description,
                faq: faq.0,
                featured,
                id: id.to_string(),
                slug,
                title,
                summary,
                gallery: gallery.as_array().into_iter().flatten().filter_map(|entry| {
                    if entry["type"] != "image" { return None; }
                    let url = entry["url"].as_str()?.to_owned();
                    Some((url, entry["alt"].as_str().unwrap_or_default().to_owned(), entry.get("crop").filter(|c|c.is_array()).map_or_else(String::new, ToString::to_string)))
                }).collect(),
                inline_videos:crate::services::video_embed::description(&content).1,
                featured_video:gallery.as_array().into_iter().flatten().find(|e|e["type"]=="featured_video").and_then(|e|e["url"].as_str()).unwrap_or_default().into(),
                content,
                video_url: String::new(),
                default_cover: super::catalog::card_cover(&serde_json::Value::Null, Some(&cover)).unwrap_or_default().into(),
                card_cover: gallery.as_array().into_iter().flatten().find(|e|e["type"]=="card_cover").and_then(|e| e["url"].as_str()).unwrap_or_default().into(),
                gallery_revision: gallery_revision(&gallery),
                videos: gallery.as_array().into_iter().flatten().filter(|e| e["type"]=="embed").filter_map(|e| Some((e["source_url"].as_str()?.into(), e["title"].as_str().unwrap_or_default().into(),e["in_gallery"].as_bool().unwrap_or(true)))).collect(),
                price: rubles(price),
                category_id: category,
                demand_topics,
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
    revision: Option<String>,
    videos: Option<String>,
    featured_video: Option<String>,
    card_cover: Option<String>,
}

fn gallery_revision(value: &serde_json::Value) -> String {
    use sha2::{Digest, Sha256};
    use base64::Engine as _;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(value.to_string()))
}

#[derive(Deserialize)]
struct GalleryVideo { url: String, title: String, in_gallery: Option<bool> }

#[derive(Deserialize)]
struct GalleryEntry {
    url: String,
    alt: String,
    crop: Option<[u16; 4]>,
}

pub async fn save_gallery(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    admin: Option<Extension<AdminSession>>,
    headers: HeaderMap,
    Form(form): Form<GalleryForm>,
) -> Result<Redirect, AppError> {
    require_same_origin(&state, &headers)?;
    let (actor_id, owner_filter, prefix, is_admin) = edit_scope(&state, &headers, admin).await?;
    let invalid = || AppError::BadRequest("Проверьте изображения и подписи галереи".into());
    let entries: Vec<GalleryEntry> = serde_json::from_str(&form.gallery).map_err(|_| invalid())?;
    let mut urls = std::collections::HashSet::new();
    if entries.len() > 12 || entries.iter().any(|entry| entry.alt.chars().count() > 160 || !urls.insert(&entry.url)) {
        return Err(invalid());
    }
    let mut transaction = state.db.begin().await?;
    let current: serde_json::Value = sqlx::query_scalar(
        "SELECT gallery_media FROM modules WHERE id=$1 AND ($2::uuid IS NULL OR seller_id=$2) FOR UPDATE",
    ).bind(id).bind(owner_filter).fetch_optional(&mut *transaction).await?.ok_or(AppError::NotFound)?;
    if form.revision.as_ref().is_some_and(|r| r != &gallery_revision(&current)) {
        return Err(AppError::EditConflict);
    }
    let old = current.as_array().map(Vec::as_slice).unwrap_or_default();
    let mut gallery: Vec<_> = old.iter().filter(|e| match e["type"].as_str() {
        Some("image") => false,
        Some("embed") => form.videos.is_none(),
        Some("featured_video") => form.featured_video.is_none(),
        Some("card_cover") => form.card_cover.is_none(),
        _ => true,
    }).cloned().collect();
    if let Some(raw) = &form.videos {
        let videos: Vec<GalleryVideo> = serde_json::from_str(raw).map_err(|_| invalid())?;
        let mut seen = std::collections::HashSet::new();
        if videos.len() > 12 { return Err(invalid()); }
        for item in videos {
            let video = parse_video_embed(&item.url).ok_or_else(|| AppError::BadRequest("Проверьте ссылку на видеообзор".into()))?;
            if item.url.len() > 600 || item.title.chars().count() > 160 || !seen.insert(video.embed_url) { return Err(invalid()); }
            gallery.push(serde_json::json!({"type":"embed","source_url":video.original_url,"title":item.title.trim(),"in_gallery":item.in_gallery.unwrap_or_else(|| old.iter().any(|e|e["source_url"]==item.url && e["in_gallery"].as_bool().unwrap_or(true)))}));
        }
    }
    if let Some(url) = form.featured_video.as_ref().filter(|s|!s.is_empty()) {
        let video=parse_video_embed(url).ok_or_else(invalid)?;
        gallery.push(serde_json::json!({"type":"featured_video","url":video.original_url}));
    }
    let custom_cover = form.card_cover.as_deref().filter(|url| !url.is_empty());
    let mut checked = std::collections::HashSet::new();
    for url in entries.iter().map(|e|e.url.as_str()).chain(custom_cover) {
        if checked.insert(url) && !old.iter().any(|e| matches!(e["type"].as_str(),Some("card_cover"|"image")) && e["url"] == url) {
            let (image, extension) = crate::services::media::image_location(url).ok_or_else(invalid)?;
            let owned: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM media_images WHERE id=$1 AND extension=$2 AND uploaded_by=$3)",
            ).bind(image).bind(extension).bind(actor_id).fetch_one(&mut *transaction).await?;
            if !owned { return Err(invalid()); }
        }
    }
    if let Some(url) = custom_cover {
        gallery.push(serde_json::json!({"type":"card_cover","url":url}));
    }
    for entry in &entries {
        let mut image = serde_json::json!({"type":"image","url":entry.url,"alt":entry.alt.trim()});
        if let Some([x,y,w,h]) = entry.crop {
            if w == 0 || h == 0 || u32::from(x)+u32::from(w)>100 || u32::from(y)+u32::from(h)>100 { return Err(invalid()); }
            image["crop"] = serde_json::json!([x,y,w,h]);
        } else if form.revision.is_none() && let Some(crop) = old.iter().find(|e|e["type"]=="image" && e["url"]==entry.url).and_then(|e|e.get("crop")) {
            image["crop"] = crop.clone();
        }
        gallery.push(image);
    }
    let images_count = entries.len();
    sqlx::query("UPDATE modules SET gallery_media=$2,updated_at=now() WHERE id=$1")
        .bind(id).bind(serde_json::Value::Array(gallery)).execute(&mut *transaction).await?;
    if is_admin {
        super::admin_modules::record_audit(
            &mut transaction,
            id,
            actor_id,
            "edit_gallery",
            "",
            &format!("Обновлена галерея ({images_count} изобр.)"),
            serde_json::json!({}),
            serde_json::json!({"images_count": images_count}),
            false,
        )
        .await?;
    }
    transaction.commit().await?;
    state.cache.bump_catalog();
    state.chat_hub.publish_storefront(
        crate::services::chat_hub::StorefrontEvent::CatalogUpdated {
            epoch: state.cache.catalog_epoch(),
        },
    );
    Ok(Redirect::to(&format!("{prefix}/{id}#gallery")))
}

#[derive(sqlx::FromRow)]
struct Rule {
    kind: String,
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

type PriceGroups = (Vec<PriceRuleView>, Vec<PriceRuleView>, Vec<PriceRuleView>);

// A single statement gives all three private rule lists the same snapshot.
async fn rules(state: &AppState, module: Uuid) -> sqlx::Result<PriceGroups> {
    let query = "(SELECT 'volume' AS kind,id::text,'' AS code,min_qty AS quantity,discount_percent::text AS discount,
            NULL::bigint AS fixed,'' AS start,'' AS \"end\",'' AS max_uses,'' AS per_buyer,true AS enabled
            FROM module_volume_discounts WHERE module_id=$1)
        UNION ALL (SELECT 'campaign' AS kind,id::text,'' AS code,1 AS quantity,coalesce(discount_percent::text,'') AS discount,
            fixed_unit_kopecks AS fixed,coalesce(to_char(lower(active_period) AT TIME ZONE 'Europe/Moscow','YYYY-MM-DD\"T\"HH24:MI'),'') AS start,
            coalesce(to_char(upper(active_period) AT TIME ZONE 'Europe/Moscow','YYYY-MM-DD\"T\"HH24:MI'),'') AS \"end\",
            '' AS max_uses,'' AS per_buyer,enabled FROM module_timed_discounts WHERE module_id=$1)
        UNION ALL (SELECT 'coupon' AS kind,id::text,code,1 AS quantity,discount_percent::text AS discount,NULL::bigint AS fixed,
            coalesce(to_char(lower(active_period) AT TIME ZONE 'Europe/Moscow','YYYY-MM-DD\"T\"HH24:MI'),'') AS start,
            coalesce(to_char(upper(active_period) AT TIME ZONE 'Europe/Moscow','YYYY-MM-DD\"T\"HH24:MI'),'') AS \"end\",
            coalesce(max_uses::text,'') AS max_uses,coalesce(per_buyer::text,'') AS per_buyer,enabled
            FROM module_promo_codes WHERE module_id=$1)
        ORDER BY kind,enabled DESC,quantity,code,start DESC,id";
    let mut groups = PriceGroups::default();
    let rows = sqlx::query_as::<_, Rule>(query)
        .bind(module)
        .fetch_all(&state.db)
        .await?;
    for r in rows {
        let target = match r.kind.as_str() {
            "volume" => &mut groups.0,
            "campaign" => &mut groups.1,
            _ => &mut groups.2,
        };
        target.push(PriceRuleView {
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
        });
    }
    Ok(groups)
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

#[derive(Deserialize, serde::Serialize)]
pub struct ProductForm {
    pub(super) listing_kind:Option<String>,
    pub(super) demo_storefront_url:Option<String>,
    pub(super) demo_admin_url:Option<String>,
    pub(super) pagespeed_mobile:Option<String>,
    pub(super) pagespeed_desktop:Option<String>,

    pub(super) specs:Option<String>,
    pub(super) slug: String,
    pub(super) title: String,
    pub(super) summary: String,
    pub(super) content: String,
    pub(super) category_id: Uuid,
    #[serde(default)]
    pub(super) extra_categories: Option<String>,
    pub(super) price: String,
    pub(super) video_url: Option<String>,
    pub(super) search_title: Option<String>,
    pub(super) search_description: Option<String>,
    pub(super) faq: Option<String>,
    #[serde(default)]
    pub(super) changelog_md: Option<String>,
    pub(super) featured: Option<bool>,
    pub(super) test_copy: Option<bool>,
    #[serde(default)]
    pub(super) demand_topics: Option<String>,
}

fn parse_faq(input: &str) -> Result<Json<Faq>, AppError> {
    let invalid = || AppError::BadRequest("Проверьте вопросы и ответы. Можно добавить до 12 пар.".into());
    let pairs: Faq = serde_json::from_str(input).map_err(|_| invalid())?;
    if pairs.len() > MAX_FAQ_PAIRS {
        return Err(invalid());
    }
    let mut faq = Vec::with_capacity(pairs.len());
    for (question, answer) in &pairs {
        let question = question.trim();
        let answer = answer.trim();
        if question.is_empty() && answer.is_empty() {
            continue;
        }
        if question.is_empty() || answer.is_empty() {
            return Err(AppError::BadRequest("Заполните и вопрос, и ответ.".into()));
        }
        if question.chars().count() > 160 || answer.chars().count() > 2_000
            || question.chars().any(char::is_control) || answer.contains('\0')
        {
            return Err(AppError::BadRequest("Вопрос должен вмещаться в 160 символов, ответ — в 2 000.".into()));
        }
        faq.push((question.to_owned(), answer.to_owned()));
    }
    Ok(Json(faq))
}

struct ValidProduct<'a> {
    slug: &'a str,
    title: &'a str,
    summary: &'a str,
    content: String,
    category_id: Uuid,
    price: i64,
    video: Option<&'a str>,
    edit_video: bool,
    description_videos: Vec<String>,
}

pub(super) fn import_snapshot(form: &ProductForm) -> Result<serde_json::Value, AppError> {
    use sha2::Digest;
    let v = validate(form)?;
    Ok(serde_json::json!({"title":v.title,"summary":v.summary,"price":v.price,"category":v.category_id,
        "body":sha2::Sha256::digest(v.content.as_bytes()).iter().map(|b|format!("{b:02x}")).collect::<String>()}))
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
    let video = if form.video_url.as_deref().unwrap_or_default().trim().is_empty() {
        None
    } else {
        let url = form.video_url.as_deref().unwrap_or_default().trim();
        parse_video_embed(url).ok_or_else(|| {
            AppError::BadRequest("Укажите ссылку на видео поддерживаемого сервиса".into())
        })?;
        Some(url)
    };
    let (marked,description_videos) = crate::services::video_embed::description(&form.content);
    let content = super::media::clean_listing_html(&marked);
    if content.trim().is_empty() {
        return Err(AppError::BadRequest("Добавьте описание модуля".into()));
    }
    Ok(ValidProduct { slug, title, summary, content, category_id:form.category_id, price, video, description_videos, edit_video: form.video_url.is_some() })
}

async fn update_product(
    conn: impl sqlx::PgExecutor<'_>, id: Uuid, owner: Option<Uuid>, product: ValidProduct<'_>,
) -> Result<(), AppError> {
    let changed = sqlx::query(
            "UPDATE modules SET title=$3,short_summary=$4,description_html=$5,category_id=$6,
                previous_price_kopecks=CASE WHEN price_kopecks<>$7 THEN price_kopecks ELSE previous_price_kopecks END,
                price_changed_at=CASE WHEN price_kopecks<>$7 THEN now() ELSE price_changed_at END,
                price_kopecks=$7,is_free=$7=0,description_videos=$10,
                gallery_media=CASE WHEN NOT $9 OR $8::text IS NOT DISTINCT FROM
                    (jsonb_path_query_first(gallery_media,'$[*] ? (@.type == \"embed\").source_url') #>> '{}')
                    THEN gallery_media ELSE
                    (CASE WHEN $8::text IS NULL THEN '[]'::jsonb
                     ELSE jsonb_build_array(jsonb_build_object('type','embed','source_url',$8::text)) END)
                    || COALESCE((SELECT jsonb_agg(entry ORDER BY pos)
                       FROM jsonb_array_elements(gallery_media) WITH ORDINALITY AS g(entry,pos)
                       WHERE pos IS DISTINCT FROM (SELECT min(n) FROM jsonb_array_elements(gallery_media) WITH ORDINALITY AS v(e,n) WHERE e->>'type'='embed')
                         AND NOT (entry->>'type'='embed' AND entry->>'source_url' IS NOT DISTINCT FROM $8::text)), '[]'::jsonb)
                    END,
                updated_at=now()
             WHERE id=$1 AND ($2::uuid IS NULL OR seller_id=$2)",
    ).bind(id).bind(owner).bind(product.title).bind(product.summary).bind(&product.content)
        .bind(product.category_id).bind(product.price).bind(product.video).bind(product.edit_video).bind(&product.description_videos).execute(conn).await?;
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
    let search_title = form.search_title.as_deref().map(str::trim);
    let search_description = form.search_description.as_deref().map(str::trim);
    if search_title.is_some_and(|s| s.chars().count() > 160)
        || search_description.is_some_and(|s| s.chars().count() > 400)
    {
        return Err(AppError::BadRequest("Сократите поисковый заголовок или описание.".into()));
    }
    ensure_category(tx,form.category_id).await?;
    update_product(&mut **tx,id,Some(owner),validate(form)?).await?;
    if let Some(raw_changelog) = form.changelog_md.as_deref() {
        let clean: String = raw_changelog
            .replace('\0', "")
            .trim()
            .chars()
            .take(32_000)
            .collect();
        sqlx::query("UPDATE modules SET changelog_md=$2, updated_at=now() WHERE id=$1 AND seller_id=$3")
            .bind(id)
            .bind(&clean)
            .bind(owner)
            .execute(&mut **tx)
            .await?;
    }
    if search_title.is_some() || search_description.is_some() {
        sqlx::query(
            "INSERT INTO module_editorial(module_id,lang,search_title,search_description,faq)
             SELECT id,source_lang,coalesce($2,''),coalesce($3,''),'[]'::jsonb FROM modules WHERE id=$1 AND seller_id=$4
             ON CONFLICT(module_id,lang) DO UPDATE SET
               search_title=coalesce($2,module_editorial.search_title),
               search_description=coalesce($3,module_editorial.search_description),
               updated_at=now()",
        )
        .bind(id)
        .bind(search_title)
        .bind(search_description)
        .bind(owner)
        .execute(&mut **tx)
        .await?;
    }
    sqlx::query("DELETE FROM module_extra_categories WHERE module_id=$1 AND category_id=$2")
        .bind(id).bind(form.category_id).execute(&mut **tx).await?;
    Ok(())
}

async fn save(
    state: &AppState,
    actor_id: Uuid,
    owner_filter: Option<Uuid>,
    prefix: &str,
    is_admin: bool,
    id: Option<Uuid>,
    form: ProductForm,
) -> Result<String, AppError> {
    let mut tx = state.db.begin().await?;
    let id = persist(&mut tx, actor_id, owner_filter, prefix, is_admin, id, form).await?;
    tx.commit().await?;
    state.presentation.layout.invalidate();
    state.presentation.advisor.invalidate();
    state.cache.bump_catalog();
    state.cache.bump_layout();
    state.chat_hub.publish_storefront(
        crate::services::chat_hub::StorefrontEvent::CatalogUpdated {
            epoch: state.cache.catalog_epoch(),
        },
    );
    Ok(format!("{prefix}/{id}"))
}

pub(super) async fn persist(
    tx: &mut Transaction<'_, Postgres>,
    actor_id: Uuid,
    owner_filter: Option<Uuid>,
    prefix: &str,
    is_admin: bool,
    id: Option<Uuid>,
    form: ProductForm,
) -> Result<Uuid, AppError> {
    let product = validate(&form)?;
    let primary = product.category_id;
    let audit_title = product.title.to_owned();
    let audit_price = product.price;
    let extras = form.extra_categories.as_deref().map(parse_extra_categories).transpose()?;
    let faq = form.faq.as_deref().map(parse_faq).transpose()?;

    ensure_category(tx, primary).await?;
    if let Some(extras) = &extras {
        for &category in extras {ensure_category(tx,category).await?;}
    }
    let search_title = form.search_title.as_deref().map(str::trim);
    let search_description = form.search_description.as_deref().map(str::trim);
    if search_title.is_some_and(|s| s.chars().count() > 160)
        || search_description.is_some_and(|s| s.chars().count() > 400)
    {
        return Err(AppError::BadRequest("Сократите поисковый заголовок или описание.".into()));
    }
    let was_existing = id.is_some();
    let id = if let Some(id) = id {
        update_product(&mut **tx, id, owner_filter, product).await?;
        id
    } else {
        let env_wm_key = crate::services::archive_watermark::env_master_key().is_some();
        sqlx::query_scalar(
            "INSERT INTO modules(seller_id,category_id,slug,title,short_summary,description_html,price_kopecks,is_free,status,description_videos,gallery_media,watermark_enabled)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$7::bigint=0,'draft',$9,
                CASE WHEN $8::text IS NULL THEN '[]'::jsonb ELSE jsonb_build_array(jsonb_build_object('type','embed','source_url',$8::text,'in_gallery',false)) END,
                $7::bigint > 0 AND EXISTS(SELECT 1 FROM site_watermark_settings WHERE id=1 AND default_new_modules AND ($10 OR active_key_enc IS NOT NULL)))
             ON CONFLICT (slug) DO NOTHING RETURNING id",
        ).bind(actor_id).bind(product.category_id).bind(product.slug).bind(product.title).bind(product.summary).bind(&product.content).bind(product.price).bind(product.video).bind(&product.description_videos).bind(env_wm_key)
        .fetch_optional(&mut **tx).await?.ok_or_else(|| AppError::BadRequest("Этот адрес модуля уже занят".into()))?
    };
    if let Some(kind)=form.listing_kind.as_deref(){
        let demo=|v:Option<String>|->Result<Option<String>,AppError>{
            let Some(v)=v.filter(|s|!s.trim().is_empty()) else{return Ok(None)};
            let url=reqwest::Url::parse(v.trim()).ok().filter(|u|u.scheme()=="https" && u.domain().is_some_and(|d|d.contains('.')&&!d.ends_with(".local")) && u.username().is_empty() && u.password().is_none() && u.query().is_none() && u.fragment().is_none() && u.as_str().len()<=512).ok_or_else(||AppError::BadRequest("Нужна публичная ссылка HTTPS без параметров и пароля.".into()))?;
            Ok(Some(url.to_string()))
        };
        let score=|v:Option<String>|->Result<Option<i16>,AppError>{v.filter(|s|!s.is_empty()).map(|s|s.parse::<i16>().ok().filter(|x|(0..=100).contains(x)).ok_or_else(||AppError::BadRequest("PageSpeed от 0 до 100.".into()))).transpose()};
        let front=demo(form.demo_storefront_url)?;
        let admin=demo(form.demo_admin_url)?;
        let mobile=score(form.pagespeed_mobile)?;
        let desktop=score(form.pagespeed_desktop)?;
        if !matches!(kind,"module"|"theme"|"bundle") || (kind!="theme" && (front.is_some()||admin.is_some()||mobile.is_some()||desktop.is_some())) {return Err(AppError::BadRequest("Демо и PageSpeed доступны для шаблонов.".into()));}
        if sqlx::query("UPDATE modules m SET listing_kind=$2,demo_storefront_url=$3,demo_admin_url=$4,pagespeed_mobile=$5,pagespeed_desktop=$6 FROM categories c WHERE m.id=$1 AND c.id=m.category_id AND (c.slug='themes')=($2='theme')").bind(id).bind(kind).bind(front).bind(admin).bind(mobile).bind(desktop).execute(&mut **tx).await?.rows_affected()!=1{return Err(AppError::BadRequest("Сверьте тип товара и основной раздел «Шаблоны и темы».".into()))}
    }
    if let Some(values)=form.specs.as_deref(){super::specs::save(tx,id,values).await?;}
    if let Some(enabled)=form.test_copy {
        sqlx::query("UPDATE modules SET test_copy=$2 WHERE id=$1 AND test_copy<>$2 AND ($3::uuid IS NULL OR seller_id=$3)")
            .bind(id).bind(enabled).bind(owner_filter).execute(&mut **tx).await?;
    }
    if search_title.is_some() || search_description.is_some() || faq.is_some() {
        sqlx::query(
            "INSERT INTO module_editorial(module_id,lang,search_title,search_description,faq)
             SELECT id,source_lang,coalesce($2,''),coalesce($3,''),coalesce($4,'[]'::jsonb) FROM modules WHERE id=$1
             ON CONFLICT(module_id,lang) DO UPDATE SET
               search_title=coalesce($2,module_editorial.search_title),
               search_description=coalesce($3,module_editorial.search_description),
               faq=coalesce($4,module_editorial.faq),updated_at=now()
             WHERE (module_editorial.search_title,module_editorial.search_description,module_editorial.faq) IS DISTINCT FROM
               (coalesce($2,module_editorial.search_title),coalesce($3,module_editorial.search_description),coalesce($4,module_editorial.faq))",
        )
        .bind(id).bind(search_title).bind(search_description).bind(faq).execute(&mut **tx).await?;
    }
    if let Some(raw_changelog) = form.changelog_md.as_deref() {
        let clean: String = raw_changelog
            .replace('\0', "")
            .trim()
            .chars()
            .take(32_000)
            .collect();
        if !clean.is_empty() {
            sqlx::query(
                "UPDATE modules SET changelog_md=$2, updated_at=now()
                 WHERE id=$1 AND ($3::uuid IS NULL OR seller_id=$3) AND btrim(changelog_md)=''",
            )
            .bind(id)
            .bind(&clean)
            .bind(owner_filter)
            .execute(&mut **tx)
            .await?;
        }
    }
    if let Some(raw_topics) = form.demand_topics.as_deref() {
        let mut selected: Vec<String> = Vec::new();
        for part in raw_topics.split(',') {
            if let Some(norm) = super::ecosystem::normalize_demand_topic(part) {
                let s = norm.to_owned();
                if !selected.contains(&s) {
                    selected.push(s);
                }
                if selected.len() >= 2 {
                    break;
                }
            }
        }
        sqlx::query(
            "UPDATE modules SET demand_topics=$2 WHERE id=$1 AND ($3::uuid IS NULL OR seller_id=$3)",
        )
        .bind(id)
        .bind(&selected)
        .bind(owner_filter)
        .execute(&mut **tx)
        .await?;
    } else if !was_existing {
        let inferred: Vec<String> = super::ecosystem::missing_topic(&audit_title)
            .into_iter()
            .map(str::to_owned)
            .collect();
        if !inferred.is_empty() {
            sqlx::query("UPDATE modules SET demand_topics=$2 WHERE id=$1")
                .bind(id)
                .bind(&inferred)
                .execute(&mut **tx)
                .await?;
        }
    }
    if prefix == "/admin/modules" && let Some(featured) = form.featured {
        sqlx::query("UPDATE modules SET is_featured=$2 WHERE id=$1 AND ($3::uuid IS NULL OR seller_id=$3) AND is_featured<>$2")
            .bind(id).bind(featured).bind(owner_filter).execute(&mut **tx).await?;
    }
    if let Some(mut extras) = extras {
        extras.retain(|category| *category != primary);
        sqlx::query("DELETE FROM module_extra_categories WHERE module_id=$1 AND NOT(category_id=ANY($2))")
            .bind(id).bind(&extras).execute(&mut **tx).await?;
        sqlx::query("INSERT INTO module_extra_categories(module_id,category_id) SELECT $1,id FROM unnest($2::uuid[]) id ON CONFLICT DO NOTHING")
            .bind(id).bind(extras).execute(&mut **tx).await?;
    } else {
        sqlx::query("DELETE FROM module_extra_categories WHERE module_id=$1 AND category_id=$2").bind(id).bind(primary).execute(&mut **tx).await?;
    }
    if is_admin && was_existing {
        super::admin_modules::record_audit(
            tx,
            id,
            actor_id,
            "edit_content",
            "",
            "Карточка, описание или SEO обновлены администратором",
            serde_json::json!({}),
            serde_json::json!({"title": audit_title, "price_kopecks": audit_price, "category_id": primary.to_string()}),
            false,
        )
        .await?;
    }
    Ok(id)
}

// Only the enhanced editor negotiates JSON. Native forms keep their 303 redirect.
fn saved(headers: &HeaderMap, outcome: Result<String, AppError>) -> Result<axum::response::Response, AppError> {
    if !headers.contains_key("x-module-editor") {
        return Ok(Redirect::to(&outcome?).into_response());
    }
    let body = match outcome {
        Ok(path) => axum::Json(serde_json::json!({"path":path})).into_response(),
        Err(AppError::BadRequest(message)) => (
            axum::http::StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({"message":message})),
        ).into_response(),
        Err(err) => return Err(err),
    };
    Ok(super::visitor::no_store(body))
}

pub async fn create(
    State(state): State<AppState>,
    admin: Option<Extension<AdminSession>>,
    headers: HeaderMap,
    Form(form): Form<ProductForm>,
) -> Result<axum::response::Response, AppError> {
    require_same_origin(&state, &headers)?;
    let (actor_id, owner_filter, prefix, is_admin) = edit_scope(&state, &headers, admin).await?;
    saved(&headers, save(&state, actor_id, owner_filter, prefix, is_admin, None, form).await)
}

pub async fn update(
    State(state): State<AppState>,
    admin: Option<Extension<AdminSession>>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Form(form): Form<ProductForm>,
) -> Result<axum::response::Response, AppError> {
    require_same_origin(&state, &headers)?;
    let (actor_id, owner_filter, prefix, is_admin) = edit_scope(&state, &headers, admin).await?;
    saved(&headers, save(&state, actor_id, owner_filter, prefix, is_admin, Some(id), form).await)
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
    let (actor_id, owner_filter, prefix, is_admin) = edit_scope(&state, &headers, admin).await?;
    let rule_kind = form.kind.clone();
    let rule_action = form.action.clone();
    let mut tx = state.db.begin().await?;
    let base: i64 = sqlx::query_scalar(
        "SELECT price_kopecks FROM modules WHERE id=$1 AND ($2::uuid IS NULL OR seller_id=$2) FOR UPDATE",
    )
    .bind(module)
    .bind(owner_filter)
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
        let result = write_rule(&mut tx, module, id, base, form, actor_id).await;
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
    if is_admin {
        super::admin_modules::record_audit(
            &mut tx,
            module,
            actor_id,
            "edit_pricing_rules",
            "",
            &format!("{rule_kind}: {rule_action}"),
            serde_json::json!({}),
            serde_json::json!({"kind": rule_kind, "action": rule_action}),
            false,
        )
        .await?;
    }
    tx.commit().await?;
    state.cache.bump_catalog();
    state.chat_hub.publish_storefront(
        crate::services::chat_hub::StorefrontEvent::CatalogUpdated {
            epoch: state.cache.catalog_epoch(),
        },
    );
    Ok(Redirect::to(&format!("{prefix}/{module}#pricing")))
}

async fn write_rule(
    tx: &mut Transaction<'_, Postgres>,
    module: Uuid,
    id: Option<Uuid>,
    base: i64,
    form: RuleForm,
    actor_id: Uuid,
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
            sqlx::query("INSERT INTO module_promo_codes(id,module_id,code,discount_percent,max_uses,per_buyer,active_period,enabled,created_by)
                VALUES (coalesce($1,uuidv7()),$2,$3,$4,$5,$6,tstzrange($7::text::timestamp AT TIME ZONE 'Europe/Moscow',$8::text::timestamp AT TIME ZONE 'Europe/Moscow','[)'),$9,$10)
                ON CONFLICT(id) DO UPDATE SET created_by=excluded.created_by,code=excluded.code,discount_percent=excluded.discount_percent,max_uses=excluded.max_uses,per_buyer=excluded.per_buyer,active_period=excluded.active_period,enabled=excluded.enabled")
            .bind(id).bind(module).bind(code).bind(discount).bind(max_uses).bind(per_buyer).bind(start).bind(end).bind(enabled).bind(actor_id)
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
    let (_, owner_filter, prefix, _) = edit_scope(&state, &headers, admin).await?;
    editor(
        &state,
        lang,
        owner_filter,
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

#[derive(Deserialize)]
pub struct VideoLookup { url: String }

pub async fn video_lookup(
    State(state): State<AppState>, admin: Option<Extension<AdminSession>>,
    headers: HeaderMap, Form(form): Form<VideoLookup>,
) -> Result<axum::Json<serde_json::Value>, AppError> {
    require_same_origin(&state,&headers)?;
    let (owner,_) = actor(&state,&headers,admin).await?;
    let video = parse_video_embed(&form.url).ok_or_else(|| AppError::BadRequest("Укажите ссылку на поддерживаемый видеохостинг".into()))?;
    if !crate::services::auth::permit(&state.db,"video-metadata",&owner.to_string(),60,60).await? {
        return Err(AppError::BadRequest("Попробуйте через минуту".into()));
    }
    let meta = crate::services::video_metadata::editor(&state,&video).await?;
    Ok(axum::Json(serde_json::json!({"url":video.original_url,"title":meta.title,"thumbnail":meta.thumbnail,"provider":video.provider.label()})))
}
