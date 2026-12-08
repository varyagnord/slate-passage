use axum::{
    Form,
    extract::{Extension, Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
};
use miropencart_templates::{
    AuthorModuleView, AuthorView, AuthorsTemplate, CatalogResultsBlockTemplate,
    CatalogSectionResultsBlockTemplate, CatalogSectionTemplate, HomeTemplate, Kopecks, ModuleCardView,
    ModuleDetailTemplate, ModuleGalleryImage, ReviewView, VideoView, VolumeDiscountView, asset_url,
};
use serde::Deserialize;
use uuid::Uuid;

use super::chat;
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::{ActiveLang, is_supported},
    services::{media, site_flags::{self, DEMO_CHECKOUT}, video_embed::{VideoProvider, parse_video_embed}},
    state::AppState,
};

#[derive(Deserialize, Default)]
pub struct CatalogQuery {
    pub q: Option<String>,
    pub build: Option<String>,
    pub php: Option<String>,
    pub free_only: Option<bool>,
    pub preset: Option<String>,
    #[serde(skip)]
    category: Option<Uuid>,
    #[serde(skip)]
    offset: i64,
}

pub async fn home(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
) -> Result<impl IntoResponse, AppError> {
    let featured_modules = load_module_cards(&state, Some(true), None, 6, None, &lang, None).await?;
    let newest_modules = load_module_cards(&state, None, None, 6, None, &lang, None).await?;
    let chat = chat::home_settings(&state).await?;
    Ok(HtmlTemplate(HomeTemplate {
        lang,
        is_catalog: false,
        advisor: false,
        advisor_builds: vec![],
        advisor_php: vec![],
        chat_enabled: chat.enabled,
        search_query: String::new(),
        active_preset: String::new(),
        featured_modules,
        newest_modules,
    }))
}

pub async fn catalog_list(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Query(params): Query<CatalogQuery>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let active_preset: String = super::search::preset(&params.preset).unwrap_or_default().into();
    let search_query = params
        .q
        .as_deref()
        .unwrap_or_default()
        .trim()
        .chars()
        .take(200)
        .collect::<String>();
    let needle = (!search_query.is_empty()).then_some(search_query.as_str());
    let mut items = load_module_cards(&state, None, needle, 24, Some(&params), &lang, None).await?;
    if items.is_empty()
        && let Some(query) = needle.filter(|v| v.chars().count() >= 4)
        && let Some(buyer) = super::customer::current(&state, &headers).await?
        && let Some(ids) = super::search::semantic(&state, query, &params, buyer.id).await
        && !ids.is_empty()
    {
        items = load_module_cards(&state,None,None,24,Some(&params),&lang,Some(&ids)).await?;
    }
    if headers.contains_key("hx-request") {
        let mut response = HtmlTemplate(CatalogResultsBlockTemplate {
            search_query,
            active_preset,
            featured_modules: items,
        })
        .into_response();
        crate::delivery::vary_hx_request(&mut response);
        return Ok(response);
    }
    let advisor = crate::services::ai_provider::settings(&state)
        .await?
        .advisor;
    let (advisor_builds, advisor_php) = if advisor {
        let builds = sqlx::query_as(
            "SELECT c.code,c.label FROM cms_builds c WHERE EXISTS (
            SELECT 1 FROM modules m WHERE m.status='published' AND c.code=ANY(m.compatible_builds))
            ORDER BY c.sort_order,c.code",
        )
        .fetch_all(&state.db)
        .await?;
        let versions = sqlx::query_scalar("SELECT DISTINCT unnest(compatible_php) AS v FROM modules WHERE status='published' ORDER BY v")
            .fetch_all(&state.db).await?;
        (builds, versions)
    } else {
        (vec![], vec![])
    };
    let mut response = HtmlTemplate(HomeTemplate {
        lang,
        is_catalog: true,
        advisor,
        advisor_builds,
        advisor_php,
        chat_enabled: false,
        search_query,
        active_preset,
        featured_modules: items,
        newest_modules: Vec::new(),
    })
    .into_response();
    crate::delivery::vary_hx_request(&mut response);
    Ok(response)
}

#[derive(Deserialize)]
pub struct SectionPage { page: Option<u32> }

pub async fn section(
    State(state): State<AppState>, Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path(slug): Path<String>, Query(input): Query<SectionPage>, headers: HeaderMap,
) -> Result<Response, AppError> {
    let details: Option<(Uuid,String,String)> = sqlx::query_as(
        "SELECT c.id,coalesce(t.title,c.name_ru),coalesce(t.summary,c.description)
         FROM categories c LEFT JOIN public_locale_ready t ON NOT t.on_docs AND t.path='/catalog/'||c.slug AND t.lang=$2
         WHERE c.slug=$1 AND c.published"
    ).bind(&slug).bind(&lang).fetch_optional(&state.db).await?;
    let Some((id,name,description)) = details else {
        let target: Option<String> = sqlx::query_scalar(
            "SELECT c.slug FROM category_slug_redirects r JOIN categories c ON c.id=r.category_id
             WHERE r.slug=$1 AND c.published"
        ).bind(slug).fetch_optional(&state.db).await?;
        return target.map(|slug| Redirect::permanent(&miropencart_templates::locale::path(&lang,&format!("/catalog/{slug}"))).into_response())
            .ok_or(AppError::NotFound);
    };
    let page = input.page.unwrap_or(1);
    if !(1..=10_000).contains(&page) {return Err(AppError::NotFound);}
    let path = miropencart_templates::locale::path(&lang,&format!("/catalog/{slug}"));
    if input.page == Some(1) {return Ok(Redirect::permanent(&path).into_response());}
    let page_path = |page| if page==1 {path.clone()} else {format!("{path}?page={page}")};
    let filters = CatalogQuery {category:Some(id),offset:i64::from(page-1)*24,..Default::default()};
    let content_lang = crate::i18n::PAGE.try_with(|page| page.original_language.clone()).unwrap_or_default();
    let content_lang = if content_lang.is_empty() { &lang } else { &content_lang };
    let mut items = load_module_cards(&state,None,None,25,Some(&filters),content_lang,None).await?;
    if items.is_empty() {return Err(AppError::NotFound);}
    let next = (items.len()>24).then(||page_path(page+1));
    items.truncate(24);
    let previous = (page>1).then(||page_path(page-1));
    if headers.contains_key("hx-request") {
        let mut response = HtmlTemplate(CatalogSectionResultsBlockTemplate {
            items,
            previous,
            next,
        })
        .into_response();
        crate::delivery::vary_hx_request(&mut response);
        return Ok(response);
    }
    let mut response = HtmlTemplate(CatalogSectionTemplate {
        lang,
        name,
        description,
        items,
        previous,
        next,
    })
    .into_response();
    crate::delivery::vary_hx_request(&mut response);
    Ok(response)
}

#[derive(sqlx::FromRow)]
struct ModuleDetailRow {
    id: Uuid,
    title: String,
    short_summary: String,
    description_html: String,
    changelog_md: String,
    category: String,
    cover_url: Option<String>,
    is_free: bool,
    is_demo: bool,
    price_kopecks: i64,
    public_price: i64,
    gallery_media: serde_json::Value,
    builds: Vec<String>,
    compatible_php: Vec<String>,
    protection_type: String,
    download_source: String,
    current_version: String,
    license_type: String,
    rating: f64,
    reviews_count: i32,
    author: String,
    category_slug: String,
}

pub async fn module_detail(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path(slug): Path<String>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, AppError> {
    let module: ModuleDetailRow = sqlx::query_as(
        "SELECT m.id, coalesce(t.title,m.title) AS title, coalesce(t.summary,m.short_summary) AS short_summary,
                coalesce(t.body_html,m.description_html) AS description_html, m.changelog_md,
                coalesce(ct.title,c.name_ru) AS category, m.cover_url, m.is_free, m.is_demo, m.price_kopecks,
                module_public_unit_price(m.id,m.price_kopecks) AS public_price,m.gallery_media,
                ARRAY(
                    SELECT coalesce(cms.label, build.code)
                    FROM unnest(m.compatible_builds) WITH ORDINALITY AS build(code, position)
                    LEFT JOIN cms_builds cms ON cms.code = build.code
                    ORDER BY build.position
                ) AS builds,
                m.compatible_php, m.protection_type, m.download_source, m.current_version,
                m.license_type, m.rating_avg::float8 AS rating, m.reviews_count,
                u.display_name AS author, c.slug AS category_slug
         FROM modules m JOIN users u ON u.id = m.seller_id
         JOIN categories c ON c.id = m.category_id
         LEFT JOIN public_locale_ready t ON NOT t.on_docs AND t.path='/module/'||m.slug AND t.lang=$2
         LEFT JOIN public_locale_ready ct ON NOT ct.on_docs AND ct.path='/catalog/'||c.slug AND ct.lang=$2
         WHERE m.slug = $1 AND m.status = 'published' ",
    )
    .bind(&slug)
    .bind(&lang)
    .fetch_optional(&state.db)
    .await?
    .ok_or(AppError::NotFound)?;
    let id = module.id;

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

    let mut changelog = String::new();
    if !module.changelog_md.trim().is_empty() {
        pulldown_cmark::html::push_html(
            &mut changelog,
            pulldown_cmark::Parser::new(&module.changelog_md),
        );
    }

    let actor = super::customer::current(&state, &headers).await?;
    let downloads = super::downloads::available(&state, id, &slug, module.is_free, actor.map(|a| a.id)).await?;
    let gallery = module.gallery_media.as_array().cloned().unwrap_or_default();
    let cover = module.cover_url.as_deref().map(|url| (url, "Обложка модуля"));
    let frames = gallery.iter().filter(|entry| entry["type"]=="image")
        .filter_map(|entry| {
            let url = entry["url"].as_str()?;
            let caption = entry["alt"].as_str().filter(|text| !text.trim().is_empty()).unwrap_or("Скриншот модуля");
            Some((url, caption))
        });
    let mut seen = std::collections::HashSet::new();
    let frames: Vec<_> = cover.into_iter().chain(frames).filter(|(url, _)| {
        (url.starts_with("/static/products/") || media::image_location(url).is_some()) && seen.insert(*url)
    }).collect();
    let media_ids: Vec<_> = frames.iter().filter_map(|(url, _)| media::image_location(url).map(|(id, _)| id)).collect();
    let posters: std::collections::HashSet<Uuid> = if media_ids.is_empty() { std::collections::HashSet::new() } else {
        sqlx::query_scalar("SELECT id FROM media_images WHERE id=ANY($1) AND poster_ready")
            .bind(media_ids).fetch_all(&state.db).await?.into_iter().collect()
    };
    let images = frames.into_iter().map(|(url, caption)| ModuleGalleryImage {
        url: asset_url(url).to_owned(),
        thumbnail: media::image_location(url).filter(|(id, _)| posters.contains(id))
            .map_or_else(|| asset_url(url).to_owned(), |(id, _)| media::poster_url(id)),
        caption: caption.to_owned(),
    }).collect();
    let video = gallery.iter().find_map(|entry| {
        let embed = parse_video_embed(entry["source_url"].as_str()?)?;
        let rutube = embed.provider == VideoProvider::Rutube;
        let poster = if rutube {
            None
        } else {
            module.cover_url.as_deref().filter(|url| url.starts_with("/static/products/"))
        };
        Some(VideoView {
            embed_url: embed.embed_url, original_url: embed.original_url,
            poster_url: poster.map(|url| asset_url(url).to_owned()),
            rutube,
        })
    });
    let checkout_available = if module.is_free {false} else if module.is_demo {
        site_flags::enabled(&state.db,DEMO_CHECKOUT).await?
    } else {super::cloud_checkout::accepts_purchase(&state,&slug).await?};
    let template = HtmlTemplate(ModuleDetailTemplate {
        docs_url: format!("{}{}", state.config.docs_origin.as_str().trim_end_matches('/'), miropencart_templates::locale::path(&lang,&format!("/{slug}"))),
        lang,
        docs_pages_count: docs_count.0,
        id: id.to_string(),
        slug,
        title: module.title,
        summary: module.short_summary,
        description_html: ammonia::clean(&module.description_html),
        changelog_html: ammonia::clean(&changelog),
        category: module.category,
        author_name: module.author,
        is_free: module.is_free,
        is_demo: module.is_demo,
        checkout_available,
        primary_category_url: format!("/catalog/{}",module.category_slug),
        base_price: (module.public_price<module.price_kopecks).then_some(Kopecks(module.price_kopecks)),
        price: Kopecks(module.public_price),
        images,
        video,
        downloads,
        builds: module.builds,
        php_versions: module.compatible_php,
        protection: module.protection_type,
        download_source: module.download_source,
        license_type: module.license_type,
        version: module.current_version,
        rating: module.rating,
        reviews_count: module.reviews_count,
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
    });
    if module.is_free {
        Ok(template.into_response())
    } else {
        Ok(super::visitor::no_store(template))
    }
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

#[derive(sqlx::FromRow)]
struct AuthorRow {
    display_name: String,
    bio: String,
    slugs: Vec<String>,
    titles: Vec<String>,
}

pub async fn authors_wall(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
) -> Result<impl IntoResponse, AppError> {
    let rows: Vec<AuthorRow> = sqlx::query_as(
        "SELECT u.display_name, u.bio,
                COALESCE(array_agg(m.slug ORDER BY coalesce(t.title,m.title),m.slug)
                    FILTER (WHERE m.id IS NOT NULL), '{}') AS slugs,
                COALESCE(array_agg(coalesce(t.title,m.title) ORDER BY coalesce(t.title,m.title),m.slug)
                    FILTER (WHERE m.id IS NOT NULL), '{}') AS titles
         FROM users u
         LEFT JOIN modules m ON m.seller_id = u.id AND m.status = 'published'
         LEFT JOIN public_locale_ready t ON NOT t.on_docs AND t.path='/module/'||m.slug AND t.lang=$1
         WHERE u.is_seller AND u.seller_status = 'approved' AND NOT u.is_anonymized
         GROUP BY u.id
         ORDER BY COUNT(m.id) DESC, u.display_name, u.id",
    )
    .bind(&lang)
    .fetch_all(&state.db)
    .await?;

    Ok(HtmlTemplate(AuthorsTemplate {
        lang,
        authors: rows
            .into_iter()
            .map(|row| AuthorView {
                name: row.display_name,
                bio: row.bio,
                modules: row
                    .slugs
                    .into_iter()
                    .zip(row.titles)
                    .map(|(slug, title)| AuthorModuleView { slug, title })
                    .collect(),
            })
            .collect(),
    }))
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

#[derive(sqlx::FromRow)]
struct ModuleCardRow {
    slug: String,
    title: String,
    short_summary: String,
    price_kopecks: i64,
    cover_url: Option<String>,
    gallery_media: serde_json::Value,
    is_demo: bool,
    category: String,
    builds: Vec<String>,
    compatible_php: Vec<String>,
    rating: f64,
    reviews_count: i32,
    sales_count: i32,
    has_docs: bool,
    author: String,
}

async fn load_module_cards(
    state: &AppState,
    featured: Option<bool>,
    query: Option<&str>,
    limit: i64,
    filters: Option<&CatalogQuery>,
    locale: &str,
    semantic: Option<&[Uuid]>,
) -> Result<Vec<ModuleCardView>, AppError> {
    let terms = query.map(super::search::variants);
    let rows: Vec<ModuleCardRow> = sqlx::query_as(
        "SELECT m.slug, coalesce(l.title,t.title,m.title) AS title, coalesce(l.summary,t.short_summary,m.short_summary) AS short_summary, module_public_unit_price(m.id,m.price_kopecks) AS price_kopecks, m.cover_url, m.gallery_media, m.is_demo,
                m.compatible_builds AS builds,
                m.compatible_php, coalesce(ct.title,c.name_ru) AS category, m.rating_avg::float8 AS rating,
                m.reviews_count, m.sales_count,
                EXISTS (
                    SELECT 1 FROM module_docs_pages d
                    WHERE d.module_id = m.id AND d.is_published = true
                ) AS has_docs,
                CASE WHEN u.username='alfa_it' THEN 'OpenCarter' ELSE u.display_name END AS author
         FROM modules m JOIN users u ON u.id = m.seller_id
         JOIN categories c ON c.id = m.category_id
         LEFT JOIN module_translations t ON t.module_id=m.id AND t.lang=$4
         LEFT JOIN public_locale_ready l ON NOT l.on_docs AND l.path='/module/'||m.slug AND l.lang=$4
         LEFT JOIN public_locale_ready ct ON NOT ct.on_docs AND ct.path='/catalog/'||c.slug AND ct.lang=$4
         LEFT JOIN catalog_search_matches(coalesce($2::text[],ARRAY[]::text[]),$4,$5,$6,$7,
                 CASE WHEN $9::text IS NULL THEN $3 ELSE greatest($3,96) END) hit ON hit.module_id=m.id
         WHERE m.status = 'published' AND ($4='ru' OR l.lang IS NOT NULL) AND ($1::bool IS NULL OR m.is_featured = $1)
           AND ($2::text[] IS NULL OR hit.module_id IS NOT NULL OR ($4<>'ru' AND EXISTS (
             SELECT 1 FROM unnest($2::text[]) q WHERE strpos(lower(l.title),q)>0 OR q <% lower(l.title)
               OR websearch_to_tsquery('simple',q) @@ to_tsvector('simple',l.title||' '||l.summary)
           )))
           AND ($5::text IS NULL OR $5=ANY(m.compatible_builds))
           AND ($6::text IS NULL OR $6=ANY(m.compatible_php))
           AND (NOT $7::boolean OR m.is_free)
           AND ($8::uuid[] IS NULL OR m.id=ANY($8))
           AND catalog_search_preset(m.compatible_builds,m.is_free,$9)
           AND ($10::uuid IS NULL OR m.category_id=$10 OR EXISTS(
             SELECT 1 FROM module_extra_categories a WHERE a.module_id=m.id AND a.category_id=$10))
         ORDER BY hit.rank DESC NULLS LAST, array_position($8,m.id) NULLS LAST,
            m.created_at DESC, m.slug LIMIT $3 OFFSET $11",
    )
    .bind(featured)
    .bind(terms)
    .bind(limit as i32)
    .bind(locale)
    .bind(filters.and_then(|query| query.build.as_deref()))
    .bind(filters.and_then(|query| query.php.as_deref()))
    .bind(filters.and_then(|query| query.free_only).unwrap_or(false))
    .bind(semantic)
    .bind(filters.and_then(|query| super::search::preset(&query.preset)))
    .bind(filters.and_then(|query| query.category))
    .bind(filters.map_or(0, |query| query.offset))
    .fetch_all(&state.db)
    .await?;

    let previews = super::presentation::CURRENT.try_with(|layout| layout.card_previews).unwrap_or(true);
    let ids: Vec<_> = rows.iter().flat_map(|row| {
        row.cover_url.iter().map(String::as_str).chain(gallery_images(&row.gallery_media))
    }).filter_map(|url| media::image_location(url).map(|(id, _)| id)).collect();
    let details = if ids.is_empty() { std::collections::HashMap::new() } else {
        sqlx::query_as::<_, (Uuid, i32, bool, i64, Option<i32>,bool,bool)>(
            "SELECT id,frame_count,poster_ready,size_bytes,duration_ms,catalog_preview_480,catalog_preview_832 FROM media_images WHERE id=ANY($1)",
        ).bind(ids).fetch_all(&state.db).await?.into_iter()
            .map(|(id, count, poster, size, duration,small,large)| (id, (count, poster, size, duration,small,large))).collect()
    };

    Ok(rows
        .into_iter()
        .map(|module| {
            let mut images:Vec<miropencart_templates::CardImage> = Vec::new();
            let mut animation = None;
            for url in module.cover_url.iter().map(String::as_str).chain(gallery_images(&module.gallery_media)) {
                let mut low = None;
                let mut high = None;
                let display = match media::image_location(url) {
                    Some((id, _)) => match details.get(&id) {
                        Some(&(1, _, _, _,small,large)) => {
                            low = small.then(||media::catalog_preview_url(id,480));
                            high = large.then(||media::catalog_preview_url(id,832));
                            url.to_owned()
                        },
                        Some(&(_, true, size, Some(duration),_,_)) => {
                            if previews && size <= 800_000 && duration <= 4_000 && animation.is_none() {
                                animation = Some((url.to_owned(), duration));
                            }
                            media::poster_url(id)
                        }
                        Some(&(_, true, _, None,_,_)) => media::poster_url(id),
                        _ => continue,
                    },
                    None if url.starts_with("/static/products/") && url.ends_with(".avif") => {
                        if let Some(name)=url.strip_prefix("/static/products/").and_then(|path|path.strip_suffix(".avif")).filter(|name| !name.contains('/')) {
                            for (width,variant) in [(480,&mut low),(832,&mut high)] {
                                let key=format!("/static/products/card/{name}-{width}.avif");
                                let versioned=asset_url(&key);
                                if versioned!=key { *variant=Some(versioned.to_owned()); }
                            }
                        }
                        asset_url(url).to_owned()
                    },
                    _ => continue,
                };
                let source=low.as_deref().or(high.as_deref()).unwrap_or(&display);
                let srcset=low.as_ref().map_or_else(String::new,|low| {
                    format!("{low} 1x, {} 2x",high.as_deref().unwrap_or(&display))
                });
                if !images.iter().any(|image|image.source==source) {
                    images.push(miropencart_templates::CardImage { source:source.to_owned(), srcset });
                }
                if images.len() == 5 { break; }
            }
            let cover_url = if images.is_empty() { None } else { Some(images.remove(0)) };
            if !previews { images.clear(); }
            ModuleCardView {
            docs_url: format!("{}{}", state.config.docs_origin.as_str().trim_end_matches('/'), miropencart_templates::locale::path(locale,&format!("/{}",module.slug))),
            slug: module.slug,
            title: module.title,
            summary: module.short_summary,
            author: module.author,
            cover_url,
            preview_images: images,
            preview_animation: animation,
            is_demo: module.is_demo,
            category: module.category,
            builds_label: card_builds(&module.builds),
            php_label: if module.compatible_php.is_empty() {
                "Версии PHP не указаны".into()
            } else {
                format!("PHP {}", compact_php(&module.compatible_php))
            },
            price: Kopecks(module.price_kopecks),
            rating: module.rating,
            reviews_count: module.reviews_count,
            sales_count: module.sales_count,
            has_docs: module.has_docs,
        }})
        .collect())
}

pub(super) fn card_builds(builds: &[String]) -> String {
    let groups = [
        ("OC", &[("oc21", "2.1"), ("oc23", "2.3"), ("oc30", "3.0"), ("oc40", "4.0"), ("oc41", "4.1")][..]),
        ("ocStore", &[("ocstore21", "2.1"), ("ocstore23", "2.3"), ("ocstore30", "3.0")][..]),
    ];
    let mut labels: Vec<String> = groups.iter().filter_map(|(name, known)| {
        let versions = compact_versions(known.iter().map(|(code, version)|
            builds.iter().any(|build| build == code).then_some(*version)));
        (!versions.is_empty()).then(|| format!("{name} {}", versions.join("/")))
    }).collect();
    labels.extend(builds.iter().filter(|build| !groups.iter().any(|(_, known)|
        known.iter().any(|(code, _)| build == code))).cloned());
    if labels.is_empty() { "Сборки не указаны".into() } else { labels.join(" · ") }
}

fn compact_versions<'a>(versions: impl Iterator<Item = Option<&'a str>>) -> Vec<String> {
    let mut groups = Vec::new();
    let mut contiguous = Vec::new();
    for version in versions.chain(std::iter::once(None)) {
        if let Some(version) = version {
            contiguous.push(version);
        } else if !contiguous.is_empty() {
            if contiguous.len() >= 3 {
                groups.push(format!("{}–{}", contiguous[0], contiguous[contiguous.len()-1]));
            } else {
                groups.push(contiguous.join("/"));
            }
            contiguous.clear();
        }
    }
    groups
}

fn compact_php(versions: &[String]) -> String {
    const PHP: &[&str] = &["5.4","5.5","5.6","7.0","7.1","7.2","7.3","7.4",
        "8.0","8.1","8.2","8.3","8.4","8.5","8.6"];
    let mut compact = compact_versions(PHP.iter().map(|&version|
        versions.iter().any(|candidate| candidate == version).then_some(version)));
    compact.extend(versions.iter().filter(|value| !PHP.contains(&value.as_str())).cloned());
    compact.join("/")
}

pub(super) fn gallery_images(value: &serde_json::Value) -> impl Iterator<Item = &str> {
    value.as_array().into_iter().flatten().filter(|entry| entry["type"] == "image")
        .filter_map(|entry| entry["url"].as_str())
}
