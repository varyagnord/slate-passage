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
    pub context: Option<String>,
    pub q: Option<String>,
    pub build: Option<String>,
    pub php: Option<String>,
    pub free_only: Option<bool>,
    pub preset: Option<String>,
    pub page: Option<u32>,
    #[serde(skip)]
    category: Option<Uuid>,
    #[serde(skip)]
    offset: i64,
}

pub async fn home(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
) -> Result<impl IntoResponse, AppError> {
    let blocks = super::presentation::CURRENT.with(|layout| layout.blocks("home"));
    let show_featured = blocks.iter().any(|block| block.id == "featured");
    let show_newest = blocks.iter().any(|block| block.id == "newest");
    let show_chat = blocks.iter().any(|block| block.id == "chat");
    let (featured_modules, mut newest_modules, chat_enabled) = tokio::try_join!(
        async {
            if show_featured {
                load_module_cards(&state, Some(true), None, 6, None, &lang, None).await
            } else {
                Ok(vec![])
            }
        },
        async {
            if show_newest {
                load_module_cards(&state, None, None, 6, None, &lang, None).await
            } else {
                Ok(vec![])
            }
        },
        async {
            Ok(show_chat && chat::home_settings(&state).await?.enabled)
        },
    )?;
    newest_modules.retain(|item| !featured_modules.iter().any(|featured| featured.slug == item.slug));
    let first_images = blocks.iter().find(|block| match block.id.as_str() {
        "featured" => !featured_modules.is_empty(),
        "newest" => !newest_modules.is_empty(),
        "chat" => chat_enabled,
        _ => false,
    }).map(|block| block.id.clone()).unwrap_or_default();
    Ok(HtmlTemplate(HomeTemplate {
        first_images,
        lang,
        is_catalog: false,
        advisor: false,
        advisor_builds: vec![],
        advisor_php: vec![],
        chat_enabled,
        search_query: String::new(),
        active_preset: String::new(),
        featured_modules,
        previous: None, next: None, newest_modules,
    }))
}

pub async fn catalog_list(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Query(mut params): Query<CatalogQuery>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let page = params.page.unwrap_or(1);
    if !(1..=10_000).contains(&page) { return Err(AppError::NotFound); }
    params.offset = i64::from(page - 1) * 24;
    let page_link = |number: u32| {
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        for (key, value) in [("q", &params.q), ("build", &params.build), ("php", &params.php), ("preset", &params.preset)] {
            if let Some(value) = value.as_ref().filter(|v| !v.is_empty()) { query.append_pair(key,value); }
        }
        if params.free_only == Some(true) { query.append_pair("free_only","true"); }
        if number > 1 { query.append_pair("page",&number.to_string()); }
        let query = query.finish();
        let mut path = miropencart_templates::locale::path(&lang,"/catalog");
        if !query.is_empty() {path.push('?');path.push_str(&query);}
        path
    };
    if params.page == Some(1) {return Ok(Redirect::permanent(&page_link(1)).into_response());}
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
    let mut items = load_module_cards(&state, None, needle, 25, Some(&params), &lang, None).await?;
    if page == 1 && items.is_empty()
        && let Some(query) = needle.filter(|v| v.chars().count() >= 4)
        && let Some(ids) = super::search::semantic(&state, query, &params, &headers).await
        && !ids.is_empty()
    {
        items = load_module_cards(&state,None,None,25,Some(&params),&lang,Some(&ids)).await?;
    }
    if page > 1 && items.is_empty() { return Err(AppError::NotFound); }
    let previous = (page > 1).then(||page_link(page-1));
    let next = (items.len()>24).then(||page_link(page+1));
    items.truncate(24);
    if headers.contains_key("hx-request") {
        let mut response = HtmlTemplate(CatalogResultsBlockTemplate {
            search_query,
            active_preset,
            previous, next, featured_modules: items,
        })
        .into_response();
        crate::delivery::vary_hx_request(&mut response);
        return Ok(response);
    }
    let advisor = crate::services::ai_provider::settings(&state)
        .await?
        .advisor;
    let (advisor_builds, advisor_php) = if advisor {
        let filters = super::presentation::advisor_filters(&state).await?;
        (filters.builds.clone(), filters.php.clone())
    } else {
        (vec![], vec![])
    };
    let mut response = HtmlTemplate(HomeTemplate {
        lang,
        first_images: String::new(),
        is_catalog: true,
        advisor,
        advisor_builds,
        advisor_php,
        chat_enabled: false,
        search_query,
        active_preset,
        featured_modules: items,
        previous, next, newest_modules: Vec::new(),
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
    archived: bool,
    id: Uuid,
    chapter: Option<String>,
    volume_discounts: sqlx::types::Json<Vec<(i32, i16)>>,
    title: String,
    short_summary: String,
    description_html: String,
    changelog_md: String,
    translated_history: String,
    translated_copy: serde_json::Value,
    source_lang: String,
    category: String,
    cover_url: Option<String>,
    is_free: bool,
    is_demo: bool,
    price_kopecks: i64,
    public_price: i64,
    gallery_media: serde_json::Value,
    description_videos: Vec<String>,
    builds: Vec<String>,
    build_codes: Vec<String>,
    compatible_php: Vec<String>,
    protection_type: String,
    download_source: String,
    current_version: String,
    license_type: String,
    author: String,
    category_slug: String,
    seller_id: Uuid,
    search_title: String,
    search_description: String,
    faq: sqlx::types::Json<Vec<(String, String)>>,
    updated_iso: String,
    updated_label: String,
}

#[derive(Deserialize)]
pub struct ArchiveFilter { build: Option<String> }

fn static_stage_width(name: &str) -> Option<u32> {
    match name {
        "tbank-cover" => Some(1200),
        "easychat-opencart-catalog" | "indexnow-catalog" => Some(832),
        _ => None,
    }
}

pub async fn module_detail(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path(slug): Path<String>,
    Query(filter): Query<ArchiveFilter>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, AppError> {
    let module: Option<ModuleDetailRow> = sqlx::query_as(
        "SELECT m.status='archived' AS archived,m.id, coalesce(t.title,m.title) AS title, coalesce(t.summary,m.short_summary) AS short_summary,
                coalesce(t.body_html,m.description_html) AS description_html, m.changelog_md,
                coalesce(copy.body_html,'') AS translated_history, coalesce(copy.fields,'{}') AS translated_copy,m.source_lang,
                coalesce(ct.title,c.name_ru) AS category, m.cover_url, m.is_free, m.is_demo, m.price_kopecks,
                module_public_unit_price(m.id,m.price_kopecks) AS public_price,m.gallery_media,coalesce(m.description_videos,ARRAY[]::text[]) AS description_videos,
                ARRAY(
                    SELECT coalesce(cms.label, build.code)
                    FROM unnest(m.compatible_builds) WITH ORDINALITY AS build(code, position)
                    LEFT JOIN cms_builds cms ON cms.code = build.code
                    ORDER BY build.position
                ) AS builds,m.compatible_builds AS build_codes,
                m.compatible_php, m.protection_type, m.download_source, m.current_version,
                m.license_type,m.seller_id,
                coalesce(nullif(e.search_title,''),copy.fields->>'search-title','') AS search_title,
                coalesce(nullif(e.search_description,''),copy.fields->>'search-description','') AS search_description,
                coalesce(source_copy.faq,'[]'::jsonb) AS faq,
                to_char(greatest(m.updated_at,source_copy.updated_at,e.updated_at) AT TIME ZONE 'Europe/Moscow','YYYY-MM-DD') AS updated_iso,
                to_char(greatest(m.updated_at,source_copy.updated_at,e.updated_at) AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY') AS updated_label,
                u.display_name AS author, c.slug AS category_slug,
                first_docs_chapter(m.id,m.slug,$2) AS chapter,
                coalesce((
                    SELECT jsonb_agg(jsonb_build_array(d.min_qty, d.discount_percent) ORDER BY d.min_qty)
                    FROM module_volume_discounts d WHERE d.module_id = m.id
                ), '[]'::jsonb) AS volume_discounts
         FROM modules m JOIN users u ON u.id = m.seller_id
         JOIN categories c ON c.id = m.category_id
         LEFT JOIN public_locale_ready t ON NOT t.on_docs AND t.path='/module/'||m.slug AND t.lang=$2
         LEFT JOIN public_locale_ready ct ON NOT ct.on_docs AND ct.path='/catalog/'||c.slug AND ct.lang=$2
         LEFT JOIN public_locale_supplement_ready copy ON NOT copy.on_docs AND copy.path='/module/'||m.slug||'#copy' AND copy.lang=$2
         LEFT JOIN module_editorial e ON e.module_id=m.id AND e.lang=$2
         LEFT JOIN module_editorial source_copy ON source_copy.module_id=m.id AND source_copy.lang=m.source_lang
         WHERE m.slug = $1 AND (m.status='published' OR (m.status='archived' AND m.public_archive AND NOT m.is_demo)) ",
    )
    .bind(&slug)
    .bind(&lang)
    .fetch_optional(&state.db)
    .await?;
    let Some(module) = module else {return crate::recovery::historical(&state,false,&format!("/module/{slug}"),&lang).await;};
    if module.archived {
        let buyer=super::customer::current(&state,&headers).await?.map(|a|a.id);
        let item=super::downloads::entitled(&state,module.id,buyer).await?;
        let order:Option<Uuid>=if let Some(item)=item {sqlx::query_scalar("SELECT order_id FROM order_items WHERE id=$1").bind(item).fetch_optional(&state.db).await?}else{None};
        let downloads=if order.is_some(){super::downloads::available(&state,module.id,false,buyer).await?}else{vec![]};
        let docs=module.chapter.map(|c| format!("{}{}",state.config.docs_origin.as_str().trim_end_matches('/'),miropencart_templates::locale::path(&lang,&format!("/{slug}/{c}"))));
        let alternatives=super::alternatives::matches(&state,module.id,&lang,filter.build.as_deref().filter(|v|!v.is_empty())).await?;
        return Ok(super::visitor::no_store(HtmlTemplate(miropencart_templates::recovery::Archive {
            lang,title:module.title,summary:module.short_summary,version:module.current_version,builds:module.builds,docs,order:order.map(|id|format!("/account/orders/{id}")),guest:buyer.is_none(),alternatives,downloads
        })));
    }
    let id = module.id;

    let buyer = super::customer::current(&state, &headers).await?.map(|actor| actor.id);
    let checkout = async {
        if module.is_free {
            Ok(false)
        } else if module.is_demo {
            Ok(site_flags::enabled(&state.db, DEMO_CHECKOUT).await?)
        } else {
            super::cloud_checkout::accepts_purchase(&state, &slug).await
        }
    };
    let (reviews_rows, mut downloads, checkout_available, relations, can_review, compatibility_filters) = tokio::try_join!(
        async {
            let rows: Vec<(Uuid, String, i16, String, bool, Option<String>, bool, Option<String>)> = sqlx::query_as(
                "SELECT r.id, u.display_name, r.rating, r.body, r.is_verified_buyer, r.seller_reply,
                        r.reviewed_free, r.reviewed_version
                 FROM module_reviews r JOIN users u ON u.id = r.author_id
                 WHERE r.module_id = $1 ORDER BY r.created_at DESC, r.id DESC",
            )
            .bind(id)
            .fetch_all(&state.db)
            .await?;
            Ok(rows)
        },
        super::downloads::available(&state, id, module.is_free, buyer),
        checkout,
        async {
            Ok(sqlx::query_as("SELECT slug,title,kind,note FROM catalog_relations($1,$2)")
                .bind(id)
                .bind(&lang)
                .fetch_all(&state.db)
                .await?)
        },
        super::reviews::can_review(&state, &slug, buyer),
        super::presentation::advisor_filters(&state),
    )?;
    let can_reply = !module.is_demo && !reviews_rows.is_empty() && (buyer == Some(module.seller_id)
        || super::auth::admin_session(&state, &headers).await?.is_some_and(|admin| admin.user_id == module.seller_id));

    let original_language = lang == module.source_lang;
    let mut changelog = module.translated_history;
    if original_language {
        pulldown_cmark::html::push_html(
            &mut changelog,
            pulldown_cmark::Parser::new(&module.changelog_md),
        );
    }
    let copy = &module.translated_copy;
    let translate = |text| miropencart_templates::locale::translate(&lang, text);
    if !original_language {
        for file in &mut downloads {
            let id = file.href.rsplit('/').next().unwrap_or_default();
            file.label = copy[format!("archive:{id}")].as_str().unwrap_or_else(|| {
                if file.label == "Установщик" { translate("Установщик") } else { &file.filename }
            }).to_owned();
        }
    }
    let faq = if original_language { module.faq.0 } else {
        (1..=module.faq.0.len()).filter_map(|index| Some((
            copy[format!("question:{index}")].as_str()?.to_owned(),
            copy[format!("answer:{index}")].as_str()?.to_owned(),
        ))).collect()
    };

    let gallery = module.gallery_media.as_array().map(Vec::as_slice).unwrap_or_default();
    let cover = module.cover_url.as_deref().map(|url| (url, translate("Обложка модуля")));
    let frames = gallery.iter().enumerate().filter(|(_, entry)| entry["type"]=="image")
        .filter_map(|(index, entry)| {
            let url = entry["url"].as_str()?;
            let caption = if original_language { entry["alt"].as_str() } else {
                copy[format!("caption:{}", index + 1)].as_str()
            }.filter(|text| !text.trim().is_empty()).unwrap_or_else(|| translate("Скриншот модуля"));
            Some((url, caption))
        });
    let mut seen = std::collections::HashSet::new();
    let frames: Vec<_> = cover.into_iter().chain(frames).filter(|(url, _)| {
        (url.starts_with("/static/products/") || media::image_location(url).is_some()) && seen.insert(*url)
    }).collect();
    let media_ids: Vec<_> = frames.iter().filter_map(|(url, _)| media::image_location(url).map(|(id, _)| id)).collect();
    let mut uploaded = std::collections::HashMap::new();
    if !media_ids.is_empty() {
        let rows: Vec<(Uuid,bool,Vec<i32>)> = sqlx::query_as(
            "SELECT id,poster_ready,coalesce(filmstrip_widths,'{}') FROM media_images WHERE id=ANY($1)"
        ).bind(media_ids).fetch_all(&state.db).await?;
        for (id,poster,widths) in rows {uploaded.insert(id,(poster,widths));}
    }
    let images: Vec<_> = frames.into_iter().map(|(url, caption)| {
        let original = asset_url(url).to_owned();
        let mut stage = original.clone();
        let mut variants = Vec::new();
        let mut stage_srcset = String::new();
        if let Some((id,_)) = media::image_location(url) {
            if let Some((poster,widths)) = uploaded.get(&id) {
                if *poster {stage=media::poster_url(id);}
                variants.extend(widths.iter().map(|w| (*w,media::catalog_preview_url(id,*w as u32))));
            }
        } else if let Some(name) = url.strip_prefix("/static/products/").and_then(|s|s.strip_suffix(".avif")) {
            for w in [216,324] {
                let path = format!("/static/products/filmstrip/{name}-{w}.avif");
                let fingerprint = asset_url(&path);
                if fingerprint != path {variants.push((w,fingerprint.to_owned()));}
            }
            // The product variants preserve the full image and avoid sending the desktop original to small screens.
            let stage_variants: Vec<_> = [480, 832].into_iter().filter_map(|width| {
                let key = format!("/static/products/card/{name}-{width}.avif");
                let versioned = asset_url(&key);
                (versioned != key).then(|| (width, versioned.to_owned()))
            }).collect();
            // The curated original is the largest candidate. Its width is recorded next to the file.
            if let Some(width) = static_stage_width(name)
                && !stage_variants.is_empty()
            {
                stage_srcset = stage_variants.iter().map(|(width, url)| format!("{url} {width}w"))
                    .chain(std::iter::once(format!("{original} {width}w")))
                    .collect::<Vec<_>>().join(", ");
            }
        }
        let thumbnail = variants.first().map_or_else(||stage.clone(),|(_,url)|url.clone());
        let srcset = variants.iter().map(|(w,url)|format!("{url} {w}w")).collect::<Vec<_>>().join(", ");
        ModuleGalleryImage {url:original,stage,stage_srcset,thumbnail,srcset,caption:caption.to_owned()}
    }).collect();
    let (description, localized) = crate::services::video_embed::description(&module.description_html);
    let mut inline = module.description_videos;
    inline.extend(localized);
    let mut videos = gallery_videos(&module.gallery_media,&inline);
    if !videos.is_empty() {
        enrich_videos(&state, videos.iter_mut()).await?;
        if !original_language {
            for video in &mut videos {
                video.title = copy[format!("video:{}", video.original_url)].as_str().unwrap_or_default().into();
            }
        }
    }
    let gallery_videos = videos.iter().filter(|v|v.in_gallery).cloned().collect();
    let canonical = crate::i18n::PAGE.try_with(|page| page.canonical.clone()).unwrap_or_default();
    let canonical = state.config.primary_origin.join(&if canonical.is_empty() { format!("/module/{slug}") } else { canonical }).map_err(anyhow::Error::from)?;
    let image_urls: Vec<_> = images.iter().take(6).filter_map(|image| canonical.join(&image.stage).ok()).collect();
    let social_image = module.cover_url.as_deref().and_then(|path| path.strip_prefix("/static/products/"))
        .and_then(|name| name.strip_suffix(".avif")).and_then(|name| {
            let path = format!("/static/social/{name}.jpg");
            let asset = asset_url(&path);
            (asset != path).then(|| asset.to_owned())
        }).and_then(|path| canonical.join(&path).ok())
        .or_else(|| image_urls.first().cloned()).map(|url| url.to_string()).unwrap_or_default();
    let identity = format!("{}#software-{id}", state.config.primary_origin.as_str());
    let amount = if module.is_free {0} else {module.public_price};
    let money = |value| format!("{}.{:02}",value/100,value%100);
    let offer_price = (!module.is_demo && (module.is_free || amount>0)).then(||money(amount));
    let availability = if checkout_available || module.is_free && !downloads.is_empty() {
        "https://schema.org/InStock"
    } else { "https://schema.org/OutOfStock" };
    let summary = if module.search_description.is_empty() { module.short_summary } else { module.search_description };
    let mut product = serde_json::json!({"@context":"https://schema.org",
        "@type":["Product","SoftwareApplication"], "@id":identity.as_str(),
        "name":module.title,"description":summary,"url":canonical.as_str(),"sku":id.to_string(),
        "author":{"@type":"Organization","name":module.author},
        "softwareVersion":module.current_version,"applicationCategory":"BusinessApplication",
        "applicationSubCategory":module.category,
        "softwareRequirements":module.builds.iter().cloned().chain(module.compatible_php.iter().map(|version| format!("PHP {version}"))).collect::<Vec<_>>(),
        "inLanguage":lang,"dateModified":module.updated_iso,
        "additionalProperty":[{"@type":"PropertyValue","name":"OpenCart / ocStore","value":module.builds.join(", ")},
          {"@type":"PropertyValue","name":"PHP","value":module.compatible_php.join(", ")}]});
    if !image_urls.is_empty() {
        product["image"]=serde_json::json!(image_urls);
    }
    if module.is_free && let [file] = downloads.as_slice() {
        product["fileSize"]=format!("{} B",file.size_bytes).into();
    }
    if let Some(price) = &offer_price {
        let mut offer = serde_json::json!({"@type":"Offer","@id":format!("{identity}-offer"),
            "url":canonical.as_str(),"priceCurrency":"RUB","price":price,"availability":availability});
        if !module.is_free && amount < module.price_kopecks {
            offer["priceSpecification"]=serde_json::json!({
                "@type":"UnitPriceSpecification","price":money(module.price_kopecks),"priceCurrency":"RUB",
                "priceType":"https://schema.org/StrikethroughPrice"
            });
        }
        product["offers"]=offer;
    }
    let (review_count, review_sum) = reviews_rows.iter()
        .filter(|row| row.4 || row.6 || module.is_demo)
        .fold((0_i32, 0_f64), |(count, sum), row| (count.saturating_add(1), sum + f64::from(row.2)));
    let score = if review_count > 0 { review_sum / f64::from(review_count) } else { 0. };
    let rating = (score*100.).round()/100.;
    if !module.is_demo && review_count>0 && super::presentation::CURRENT.try_with(|l|l.block("module","reviews")).unwrap_or_default() {
        product["aggregateRating"]=serde_json::json!({"@type":"AggregateRating","ratingValue":rating,
            "reviewCount":review_count,"bestRating":5,"worstRating":1});
    }
    let product_json = if module.is_demo { String::new() } else { product.to_string().replace('<',"\\u003c") };
    let compatibility = compact_compatibility(&module.build_codes,&module.compatible_php).join(" · ");
    let default_pane = super::presentation::CURRENT.with(|layout| {
        layout.blocks("module").into_iter()
            .find(|block| block.id != "history" || !changelog.is_empty())
            .map_or_else(|| "overview".to_owned(), |block| block.id)
    });
    let clean_description = ammonia::clean(&description);
    let (description_html, toc_items) = crate::services::docs_markup::prepare_headings(&clean_description, "product-");
    let template = HtmlTemplate(ModuleDetailTemplate {
        default_pane,
        relations,
        search_title: if module.search_title.is_empty() { module.title.clone() } else { module.search_title },
        updated_iso: module.updated_iso,
        updated_label: module.updated_label,
        faq,
        toc_items,
        can_review,
        can_reply,
        compatibility_filters: compatibility_filters.builds.iter()
            .map(|(code,label)| (code.clone(), label.clone(), module.build_codes.contains(code)))
            .collect(),
        compatibility_php: compatibility_filters.php.iter()
            .map(|version| (version.clone(), module.compatible_php.contains(version)))
            .collect(),
        product_json,
        social_image,
        software_identity: identity,
        offer_price,
        docs_url: format!("{}{}", state.config.docs_origin.as_str().trim_end_matches('/'), miropencart_templates::locale::path(&lang,&format!("/{slug}/{}",module.chapter.as_deref().unwrap_or_default()))),
        lang,
        has_docs: module.chapter.is_some(),
        id: id.to_string(),
        slug,
        title: module.title,
        summary,
        description_html,
        changelog_html: ammonia::clean(&changelog),
        category: module.category,
        author_name: module.author,
        is_free: module.is_free,
        is_demo: module.is_demo,
        checkout_available,
        primary_category_url: format!("/catalog/{}",module.category_slug),
        base_price: (module.public_price<module.price_kopecks).then_some(Kopecks(module.price_kopecks)),
        price: Kopecks(if module.is_free {0} else {module.public_price}),
        images,
        videos, gallery_videos,
        downloads,
        builds: module.builds,
        compatibility,
        php_versions: module.compatible_php,
        protection: module.protection_type,
        download_source: module.download_source,
        license_type: module.license_type,
        version: module.current_version,
        rating,
        reviews_count: review_count,
        volume_discounts: module.volume_discounts.0
            .into_iter()
            .map(|(min_qty, discount_percent)| VolumeDiscountView {
                min_qty,
                discount_percent,
            })
            .collect(),
        reviews: reviews_rows
            .into_iter()
            .map(|(rid, author, stars, body, verified, reply, free, reviewed_version)| ReviewView {
                id: rid.to_string(),
                author,
                stars,
                body,
                verified,
                free,
                reviewed_version,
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

pub async fn watch_review(
    State(state): State<AppState>,
    Path((slug,anchor)): Path<(String,String)>,
) -> Result<impl IntoResponse, AppError> {
    let (module_title, source, gallery, inline): (String,String,serde_json::Value,Vec<String>) =
        sqlx::query_as("SELECT title,description_html,gallery_media,coalesce(description_videos,ARRAY[]::text[])
                        FROM modules WHERE slug=$1 AND status='published' AND NOT is_demo")
            .bind(&slug).fetch_optional(&state.db).await?.ok_or(AppError::NotFound)?;
    let listed: bool = sqlx::query_scalar("SELECT EXISTS(SELECT FROM public_video_reviews WHERE slug=$1 AND anchor=$2)")
        .bind(&slug).bind(&anchor).fetch_one(&state.db).await?;
    if !listed { return Err(AppError::NotFound); }
    let (_, extracted) = crate::services::video_embed::description(&source);
    let mut all = inline;
    all.extend(extracted);
    let mut video = gallery_videos(&gallery,&all).into_iter().find(|video|video.anchor==anchor)
        .ok_or(AppError::NotFound)?;
    enrich_videos(&state,std::iter::once(&mut video)).await?;
    let date = video.published_on.as_deref().filter(|_|!video.thumbnail.is_empty()).ok_or(AppError::NotFound)?;
    let title = if video.title.trim().is_empty() { format!("Видеообзор · {module_title}") } else {video.title.clone()};
    let description = if video.description.trim().is_empty() { format!("Видеообзор модуля «{module_title}» для OpenCart.") } else {video.description.clone()};
    let structured_data = serde_json::json!({"@context":"https://schema.org","@type":"VideoObject",
        "name":title,"description":description,"thumbnailUrl":video.thumbnail,"uploadDate":date,"embedUrl":video.embed_url
    }).to_string().replace('<',"\\u003c");
    Ok(HtmlTemplate(miropencart_templates::WatchReview {lang:"ru",slug,title,module_title,description,video,structured_data}))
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
        "SELECT u.display_name, CASE WHEN $1='ru' THEN u.bio ELSE coalesce(bio.summary,'') END AS bio,
                COALESCE(array_agg(m.slug ORDER BY coalesce(t.title,m.title),m.slug)
                    FILTER (WHERE m.id IS NOT NULL), '{}') AS slugs,
                COALESCE(array_agg(coalesce(t.title,m.title) ORDER BY coalesce(t.title,m.title),m.slug)
                    FILTER (WHERE m.id IS NOT NULL), '{}') AS titles
         FROM users u
         LEFT JOIN modules m ON m.seller_id = u.id AND m.status = 'published'
         LEFT JOIN public_locale_ready t ON NOT t.on_docs AND t.path='/module/'||m.slug AND t.lang=$1
         LEFT JOIN public_locale_supplement_ready bio ON NOT bio.on_docs AND bio.path='/authors#bio/'||u.id AND bio.lang=$1
         WHERE u.is_seller AND u.seller_status = 'approved' AND NOT u.is_anonymized
         GROUP BY u.id,bio.summary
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
    description_videos: Vec<String>,
    is_demo: bool,
    category: String,
    builds: Vec<String>,
    compatible_php: Vec<String>,
    rating: f64,
    reviews_count: i32,
    sales_count: i32,
    chapter: Option<String>,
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
        "SELECT m.slug, coalesce(l.title,t.title,m.title) AS title, coalesce(l.summary,t.short_summary,m.short_summary) AS short_summary, module_public_unit_price(m.id,m.price_kopecks) AS price_kopecks, m.cover_url, m.gallery_media, coalesce(m.description_videos,ARRAY[]::text[]) AS description_videos, m.is_demo,
                m.compatible_builds AS builds,
                m.compatible_php, coalesce(ct.title,c.name_ru) AS category, m.rating_avg::float8 AS rating,
                m.reviews_count, m.sales_count,
                first_docs_chapter(m.id,m.slug,$4) AS chapter,
                CASE WHEN u.username='alfa_it' THEN 'OpenCarter' ELSE u.display_name END AS author
         FROM modules m JOIN users u ON u.id = m.seller_id
         JOIN categories c ON c.id = m.category_id
         LEFT JOIN module_translations t ON t.module_id=m.id AND t.lang=$4
         LEFT JOIN public_locale_ready l ON NOT l.on_docs AND l.path='/module/'||m.slug AND l.lang=$4
         LEFT JOIN public_locale_ready ct ON NOT ct.on_docs AND ct.path='/catalog/'||c.slug AND ct.lang=$4
         LEFT JOIN catalog_search_matches(coalesce($2::text[],ARRAY[]::text[]),$4,$5,$6,$7,
                 CASE WHEN $9::text IS NULL THEN $3::int+$11::bigint::int ELSE greatest($3::int+$11::bigint::int,96) END) hit ON hit.module_id=m.id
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

    let (previews, video_mode) = super::presentation::CURRENT.try_with(|layout| (layout.card_previews, layout.card_video.as_str())).unwrap_or((true, "click"));
    let ids: Vec<_> = rows.iter().flat_map(|row| {
        card_cover(&row.gallery_media, row.cover_url.as_deref()).into_iter().chain(gallery_images(&row.gallery_media))
    }).filter_map(|url| media::image_location(url).map(|(id, _)| id)).collect();
    let details = if ids.is_empty() { std::collections::HashMap::new() } else {
        sqlx::query_as::<_, (Uuid, i32, bool, i64, Option<i32>,bool,bool)>(
            "SELECT id,frame_count,poster_ready,size_bytes,duration_ms,catalog_preview_480,catalog_preview_832 FROM media_images WHERE id=ANY($1)",
        ).bind(ids).fetch_all(&state.db).await?.into_iter()
            .map(|(id, count, poster, size, duration,small,large)| (id, (count, poster, size, duration,small,large))).collect()
    };

    let mut cards: Vec<_> = rows
        .into_iter()
        .map(|module| {
            let mut images:Vec<miropencart_templates::CardImage> = Vec::new();
            let mut animation = None;
            for url in card_cover(&module.gallery_media, module.cover_url.as_deref()).into_iter().chain(gallery_images(&module.gallery_media)) {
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
                    let crop = module.gallery_media.as_array().into_iter().flatten()
                        .find(|entry| entry["type"] == "image" && entry["url"] == url)
                        .and_then(|entry| entry.get("crop")).filter(|crop| crop.is_array())
                        .map_or_else(String::new, ToString::to_string);
                    images.push(miropencart_templates::CardImage { source:source.to_owned(), srcset, crop });
                }
                if images.len() == 5 { break; }
            }
            let cover_url = if images.is_empty() { None } else { Some(images.remove(0)) };
            let video = gallery_videos(&module.gallery_media,&module.description_videos).into_iter().find(|v|v.in_gallery);
            if !previews { images.clear(); }
            ModuleCardView {
            docs_url: format!("{}{}", state.config.docs_origin.as_str().trim_end_matches('/'), miropencart_templates::locale::path(locale,&format!("/{}/{}",module.slug,module.chapter.as_deref().unwrap_or_default()))),
            slug: module.slug,
            title: module.title,
            summary: module.short_summary,
            author: module.author,
            cover_url,
            preview_images: images,
            video, video_mode,
            preview_animation: animation,
            is_demo: module.is_demo,
            category: module.category,
            builds_label: miropencart_templates::locale::translate(locale, &card_builds(&module.builds)).to_owned(),
            php_label: if module.compatible_php.is_empty() {
                miropencart_templates::locale::translate(locale, "Версии PHP не указаны").into()
            } else {
                format!("PHP {}", compact_php(&module.compatible_php))
            },
            price: Kopecks(module.price_kopecks),
            rating: module.rating,
            reviews_count: module.reviews_count,
            sales_count: module.sales_count,
            has_docs: module.chapter.is_some(),
        }})
        .collect();
    if previews && video_mode!="off" {enrich_videos(state, cards.iter_mut().filter_map(|m|m.video.as_mut())).await?;}
    Ok(cards)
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

pub(super) fn compact_compatibility(builds: &[String], php: &[String]) -> Vec<String> {
    let mut versions = Vec::new();
    if !builds.is_empty() {
        versions.extend(card_builds(builds).split(" · ").map(|line| line.replace("OC ", "OpenCart ")));
    }
    if !php.is_empty() { versions.push(format!("PHP {}",compact_php(php))); }
    versions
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

async fn enrich_videos<'a>(state: &AppState, videos: impl Iterator<Item=&'a mut VideoView>) -> Result<(), AppError> {
    let videos: Vec<_> = videos.collect();
    if videos.is_empty() { return Ok(()); }
    let keys: Vec<_> = videos.iter().map(|v| v.embed_url.as_str()).collect();
    let rows: Vec<(String,Option<String>,Option<String>,Option<f64>,Option<String>,String)> = sqlx::query_as(
        "SELECT DISTINCT ON(embed_url) embed_url,title,thumbnail,aspect_ratio,published_on::text,description FROM module_video_metadata
         WHERE embed_url=ANY($1) ORDER BY embed_url,refresh_at DESC"
    ).bind(keys).fetch_all(&state.db).await?;
    for video in videos {
        if let Some((_,title,thumb,ratio,published_on,description))=rows.iter().find(|row| row.0==video.embed_url) {
            if video.title.is_empty() {video.title=title.clone().unwrap_or_default();}
            video.thumbnail=thumb.clone().unwrap_or_default();
            if let Some(ratio)=ratio {video.aspect_ratio=*ratio;}
            video.published_on=published_on.clone();
            video.description.clone_from(description);
        }
    }
    Ok(())
}

fn gallery_videos(gallery: &serde_json::Value, inline: &[String]) -> Vec<VideoView> {
    use sha2::{Digest, Sha256};
    use base64::Engine as _;
    let entries=gallery.as_array().map(Vec::as_slice).unwrap_or_default();
    let manual=entries.iter().filter(|e|e["type"]=="embed").filter_map(|e|Some((
        e["source_url"].as_str()?,e["title"].as_str().unwrap_or_default(),e["in_gallery"].as_bool().unwrap_or(true)
    )));
    let mut videos: Vec<VideoView> = Vec::new();
    for (url,title,in_gallery) in manual.chain(inline.iter().map(|url|(url.as_str(),"",true))) {
        let Some(video)=parse_video_embed(url) else { continue };
        if let Some(existing)=videos.iter_mut().find(|v|v.embed_url==video.embed_url) {
            existing.in_gallery |= in_gallery;
            continue;
        }
        let digest=base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(video.embed_url.as_bytes()));
        videos.push(VideoView {aspect_ratio:16.0/9.0,anchor:format!("video-{}", &digest[..16]),title:title.into(),
            provider:video.provider.label(),rutube:video.provider==VideoProvider::Rutube,in_gallery,
            original_url:video.original_url,embed_url:video.embed_url,thumbnail:String::new(),
            published_on:None,description:String::new()});
    }
    let featured = entries.iter().find(|e|e["type"]=="featured_video").and_then(|e|e["url"].as_str());
    let first = videos.iter().position(|v|v.in_gallery && Some(v.original_url.as_str())==featured)
        .or_else(|| videos.iter().position(|v|v.in_gallery));
    if let Some(i)=first { videos[..=i].rotate_right(1); }
    videos
}

pub(super) fn card_cover<'a>(gallery: &'a serde_json::Value, cover: Option<&'a str>) -> Option<&'a str> {
    gallery.as_array().into_iter().flatten().find(|item| item["type"] == "card_cover")
        .and_then(|item| item["url"].as_str()).or(match cover {
            Some("/static/products/indexnow.avif") => Some("/static/products/indexnow-catalog.avif"),
            Some("/static/products/easychat-opencart.avif") => Some("/static/products/easychat-opencart-catalog.avif"),
            other => other,
        })
}

pub(super) fn gallery_images(value: &serde_json::Value) -> impl Iterator<Item = &str> {
    value.as_array().into_iter().flatten().filter(|entry| entry["type"] == "image")
        .filter_map(|entry| entry["url"].as_str())
}

#[cfg(test)]
mod gallery_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reviews_keep_order_and_permalinks_across_edits() {
        let first = json!({"type":"embed","source_url":"https://vimeo.com/10203","title":"Setup"});
        let second = json!({"type":"embed","source_url":"https://vimeo.com/40506"});
        let duplicate = json!({"type":"embed","source_url":"https://player.vimeo.com/video/10203"});
        let invalid = json!({"type":"embed","source_url":"https://example.com/film"});
        let original = gallery_videos(&json!([first, invalid, second, duplicate]), &[]);
        assert_eq!(original.len(), 2);
        assert_eq!(original[0].title, "Setup");
        let reordered = gallery_videos(&json!([second, first]), &[]);
        assert_eq!(reordered[1].anchor, original[0].anchor);
        assert_eq!(reordered[0].anchor, original[1].anchor);
    }

    #[test]
    fn custom_catalogue_cover_is_independent_from_gallery_frames() {
        let gallery = json!([{"type":"image","url":"/frame"},{"type":"card_cover","url":"/custom"}]);
        assert_eq!(card_cover(&gallery, Some("/original")), Some("/custom"));
        assert_eq!(gallery_images(&gallery).collect::<Vec<_>>(), ["/frame"]);
        assert_eq!(card_cover(&json!([]), Some("/original")), Some("/original"));
    }
}
