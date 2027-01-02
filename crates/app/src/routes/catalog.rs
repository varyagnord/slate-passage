use axum::{
    extract::{Extension, Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Redirect, Response, Sse, sse::{Event, KeepAlive}},
};
use miropencart_templates::{
    AuthorDetailTemplate, AuthorModuleView, AuthorProfileModule, AuthorView, AuthorsTemplate,
    CatalogResultsBlockTemplate, CatalogSectionResultsBlockTemplate, CatalogSectionTemplate,
    HomeShelfPartialTemplate, HomeTemplate, HubLink, NewestMorePartialTemplate, IntegrationHubTemplate, Kopecks, ModuleCardView, ModuleDetailTemplate,
    ModuleGalleryImage, OssOriginView, ReviewView, VideoView, VolumeDiscountView, asset_url,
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
    #[serde(skip)]
    builds_any: Option<Vec<String>>,
    #[serde(skip)]
    integration_slug: Option<String>,
}

const VIRTUAL_HUBS: &[(&str, &str, &str)] = &[
    (
        "opencart-4",
        "Модули для OpenCart 4",
        "Совместимые модули и расширения для OpenCart 4.0 и 4.1: оплата, доставка, SEO, интеграции и инструкции.",
    ),
    (
        "ocstore-3",
        "Модули для ocStore 3",
        "Проверенные модули и дополнения для ocStore 3.0: платёжные шлюзы, СДЭК, SEO и автоматизация магазина.",
    ),
    (
        "opencart-3",
        "Модули для OpenCart 3",
        "Модули и расширения для OpenCart 3.0 с документацией и проверкой совместимости PHP.",
    ),
    (
        "opencart-2-3",
        "Модули для OpenCart 2.3",
        "Модули для OpenCart 2.3, ocStore 2.3 и OpenCart Pro 2.3 с инструкциями и поддержкой.",
    ),
    (
        "free",
        "Бесплатные модули OpenCart",
        "Бесплатные модули OpenCart и ocStore: готовые установщики OCMOD с документацией.",
    ),
];

fn virtual_hub_links(lang: &str, active: Option<&str>) -> Vec<HubLink> {
    VIRTUAL_HUBS
        .iter()
        .map(|(slug, label, _)| HubLink {
            href: miropencart_templates::locale::path(lang, &format!("/catalog/{slug}")),
            label: miropencart_templates::locale::translate(lang, label).to_owned(),
            active: active == Some(*slug),
        })
        .collect()
}

fn collection_json_ld(
    origin: &str,
    lang: &str,
    route: &str,
    name: &str,
    description: &str,
    items: &[ModuleCardView],
) -> String {
    let base = origin.trim_end_matches('/');
    let url = format!("{base}{}", miropencart_templates::locale::path(lang, route));
    let elements: Vec<_> = items
        .iter()
        .enumerate()
        .map(|(idx, item)| {
            serde_json::json!({
                "@type": "ListItem",
                "position": idx + 1,
                "url": format!("{base}{}", miropencart_templates::locale::path(lang, &format!("/module/{}", item.slug))),
                "name": item.title,
            })
        })
        .collect();
    serde_json::json!({
        "@context": "https://schema.org",
        "@type": "CollectionPage",
        "name": name,
        "description": description,
        "url": url,
        "inLanguage": lang,
        "mainEntity": {
            "@type": "ItemList",
            "numberOfItems": items.len(),
            "itemListElement": elements,
        }
    })
    .to_string()
    .replace('<', "\\u003c")
}

pub(super) fn fallback_search_title(
    title: &str,
    builds: &[String],
    category: &str,
    is_free: bool,
    lang: &str,
) -> String {
    let compat = if builds.is_empty() {
        "OpenCart".to_owned()
    } else {
        card_builds(builds)
    };
    let noun = if is_free {
        miropencart_templates::locale::translate(lang, "бесплатный модуль для")
    } else {
        miropencart_templates::locale::translate(lang, "модуль для")
    };
    let base = format!("{title} — {noun} {compat}");
    let with_cat = if category.is_empty() || base.chars().count() + category.chars().count() + 3 > 92 {
        base
    } else {
        format!("{base} ({category})")
    };
    with_cat.chars().take(120).collect()
}

pub(super) fn fallback_search_description(
    short_summary: &str,
    builds: &[String],
    php: &[String],
    is_free: bool,
    price_kopecks: i64,
    lang: &str,
) -> String {
    let mut parts = vec![short_summary.trim().trim_end_matches('.').to_owned()];
    let compat = compact_compatibility(builds, php).join(", ");
    if !compat.is_empty() {
        parts.push(format!(
            "{}: {compat}",
            miropencart_templates::locale::translate(lang, "Совместимость")
        ));
    }
    if is_free || price_kopecks <= 0 {
        parts.push(miropencart_templates::locale::translate(lang, "Бесплатный установщик с документацией").to_owned());
    } else {
        parts.push(format!(
            "{} ₽",
            price_kopecks / 100
        ));
    }
    let joined = parts.join(". ") + ".";
    joined.chars().take(180).collect()
}

fn storefront_home_etag(state: &AppState, lang: &str) -> String {
    static BOOT: std::sync::LazyLock<Uuid> = std::sync::LazyLock::new(Uuid::now_v7);
    let boot=&*BOOT;
    let minute=std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs()/60;
    format!(
        "W/\"home-{boot}-{minute}-{}-{}-{}-{}-{}-{}\"",
        lang,
        state.cache.catalog_epoch(),
        state.cache.forum_epoch(),
        state.cache.content_epoch(),
        state.cache.locale_epoch(),
        state.cache.layout_epoch(),
    )
}

fn etag_matches(if_none_match: &str, current: &str) -> bool {
    let target = current.strip_prefix("W/").unwrap_or(current).trim();
    if_none_match.split(',').any(|raw| {
        let tag = raw.trim();
        tag == "*" || tag.strip_prefix("W/").unwrap_or(tag).trim() == target
    })
}

pub async fn home(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let is_anonymous = !headers.contains_key(header::COOKIE) && !headers.contains_key(header::AUTHORIZATION)
        && !headers.contains_key("hx-request");
    let etag = storefront_home_etag(&state, &lang);
    if is_anonymous
        && let Some(inm) = headers.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok())
        && etag_matches(inm, &etag)
    {
        return Ok((
            StatusCode::NOT_MODIFIED,
            [
                (header::ETAG, etag),
                (header::VARY, "Accept-Language, HX-Request, Cookie".to_owned()),
            ],
        )
            .into_response());
    }
    let blocks = super::presentation::CURRENT.with(|layout| layout.blocks("home"));
    let show_featured = blocks.iter().any(|block| block.id == "featured");
    let show_newest = blocks.iter().any(|block| block.id == "newest");
    let show_chat = blocks.iter().any(|block| block.id == "chat");
    let cards_key = format!(
        "home:cards:{lang}:{show_featured}:{show_newest}:{}:{}:{}",
        state.cache.catalog_epoch(),
        state.cache.locale_epoch(),
        state.cache.layout_epoch()
    );
    let st_cards = state.clone();
    let lang_cards = lang.clone();
    let forum_key = format!(
        "home:forum:{lang}:{}:{}",
        state.cache.forum_epoch(),
        state.cache.locale_epoch()
    );
    let st_forum = state.clone();
    let lang_forum = lang.clone();
    let editorial_key = format!(
        "home:editorial:{lang}:{}:{}",
        state.cache.content_epoch(),
        state.cache.locale_epoch()
    );
    let st_ed = state.clone();
    let lang_ed = lang.clone();
    let (cards_pair, chat_enabled, forum_topics, editorial_pair) = tokio::try_join!(
        state.cache.get_or_load::<(Vec<ModuleCardView>, Vec<ModuleCardView>), _, _>(
            cards_key,
            |(f, n)| ((f.len() + n.len()) * 1024 + 256) as u32,
            move || async move {
                let (featured_modules, mut newest_modules) = tokio::try_join!(
                    async {
                        if show_featured {
                            load_module_cards(&st_cards, Some(true), None, 6, None, &lang_cards, None).await
                        } else {
                            Ok(vec![])
                        }
                    },
                    async {
                        if show_newest {
                            load_module_cards(&st_cards, None, None, 12, None, &lang_cards, None).await
                        } else {
                            Ok(vec![])
                        }
                    },
                )?;
                newest_modules.retain(|item| !featured_modules.iter().any(|featured| featured.slug == item.slug));
                newest_modules.truncate(6);
                Ok((featured_modules, newest_modules))
            },
        ),
        async {
            Ok(show_chat && chat::home_settings(&state).await?.enabled)
        },
        state.cache.get_or_load::<Vec<miropencart_templates::HomeForumTopic>, _, _>(
            forum_key,
            |items| (items.len() * 256 + 128) as u32,
            move || async move { load_home_forum_topics(&st_forum, &lang_forum).await },
        ),
        state.cache.get_or_load::<(Vec<miropencart_templates::HomeBlogItem>, Vec<miropencart_templates::HomeNewsItem>), _, _>(
            editorial_key,
            |(b, n)| ((b.len() + n.len()) * 256 + 128) as u32,
            move || async move { load_home_editorial(&st_ed, &lang_ed).await },
        ),
    )?;
    let (blog_posts, news_items) = (editorial_pair.0.clone(), editorial_pair.1.clone());
    let (featured_modules, newest_modules) = (cards_pair.0.clone(), cards_pair.1.clone());
    let first_images = blocks.iter().find(|block| match block.id.as_str() {
        "featured" => !featured_modules.is_empty(),
        "newest" => !newest_modules.is_empty(),
        "chat" => chat_enabled,
        _ => false,
    }).map(|block| block.id.clone()).unwrap_or_default();
    let hub_links = virtual_hub_links(&lang, None);
    let html = HtmlTemplate(HomeTemplate {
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
        forum_topics: (*forum_topics).clone(),
        blog_posts,
        news_items,
        hub_links,
        collection_json: String::new(),
        demand_topic_suggestion: String::new(),
    });
    let mut response = html.into_response();
    if is_anonymous && let Ok(val) = etag.parse() {
        response.headers_mut().insert(header::ETAG, val);
    }
    response.headers_mut().append(
        header::VARY,
        header::HeaderValue::from_static("Accept-Language, HX-Request, Cookie"),
    );
    Ok(response)
}

async fn load_home_editorial(
    state: &AppState,
    lang: &str,
) -> Result<(Vec<miropencart_templates::HomeBlogItem>, Vec<miropencart_templates::HomeNewsItem>), AppError> {
    let (blog_rows, news_rows): (
        Vec<(String, String, String, String, i32, String)>,
        Vec<(String, String, String)>,
    ) = tokio::try_join!(
        sqlx::query_as(
            "SELECT p.slug,
                    coalesce(t_req.title, t_src.title),
                    coalesce(t_req.summary, t_src.excerpt),
                    to_char(p.published_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY'),
                    greatest(1, (char_length(coalesce(t_req.body_html, t_src.content_html)) + 1199) / 1200)::int, coalesce(p.cover_url, '')
             FROM blog_posts p
             JOIN blog_post_translations t_src ON t_src.post_id = p.id AND t_src.lang = p.source_lang
             LEFT JOIN public_locale_ready t_req ON NOT t_req.on_docs AND t_req.path = '/blog/' || p.slug AND t_req.lang = $1
             WHERE p.is_published AND p.published_at <= now()
               AND ($1 = 'ru' OR p.source_lang = $1 OR t_req.lang IS NOT NULL)
             ORDER BY p.published_at DESC, p.slug
             LIMIT 2",
        )
        .bind(lang)
        .fetch_all(&state.db),
        sqlx::query_as(
            "SELECT n.slug,
                    coalesce(t.title, n.title),
                    to_char(n.published_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY')
             FROM site_news n
             LEFT JOIN public_locale_ready t ON NOT t.on_docs AND t.path = '/news/' || n.slug AND t.lang = $1
             WHERE n.published_at <= now()
               AND ($1 = 'ru' OR t.lang IS NOT NULL)
             ORDER BY n.published_at DESC, n.id DESC
             LIMIT 4",
        )
        .bind(lang)
        .fetch_all(&state.db),
    )?;
    let blogs = blog_rows
        .into_iter()
        .map(|(slug, title, excerpt, date, read_minutes, cover)| miropencart_templates::HomeBlogItem {
            slug,
            title,
            excerpt,
            date,
            read_minutes,
            cover,
        })
        .collect();
    let news = news_rows
        .into_iter()
        .map(|(slug, title, date)| miropencart_templates::HomeNewsItem { slug, title, date })
        .collect();
    Ok((blogs, news))
}

async fn load_home_forum_topics(
    state: &AppState,
    lang: &str,
) -> Result<Vec<miropencart_templates::HomeForumTopic>, AppError> {
    let rows: Vec<(String, String, String, String, i32, bool)> = if lang == "ru" {
        sqlx::query_as(
            "SELECT t.slug, c.slug, c.title, t.title, t.replies_count, t.has_solution
             FROM forum_topics t
             JOIN forum_categories c ON c.id = t.category_id
             WHERE NOT t.hidden
             ORDER BY t.is_pinned DESC, t.last_post_at DESC, t.id DESC
             LIMIT 3",
        )
        .fetch_all(&state.db)
        .await?
    } else {
        sqlx::query_as(
            "SELECT t.slug, c.slug,
                    coalesce(lc.title, c.title),
                    coalesce(lt.title, t.title),
                    t.replies_count, t.has_solution
             FROM forum_topics t
             JOIN forum_categories c ON c.id = t.category_id
             LEFT JOIN public_locale_ready lc
               ON NOT lc.on_docs AND lc.lang = $1 AND lc.path = '/forum/' || c.slug
             LEFT JOIN public_locale_ready lt
               ON NOT lt.on_docs AND lt.lang = $1 AND lt.path = '/forum/' || c.slug || '/' || t.slug
             WHERE NOT t.hidden
             ORDER BY t.is_pinned DESC, t.last_post_at DESC, t.id DESC
             LIMIT 3",
        )
        .bind(lang)
        .fetch_all(&state.db)
        .await?
    };
    Ok(rows
        .into_iter()
        .map(
            |(slug, category_slug, category_title, title, replies_count, has_solution)| {
                miropencart_templates::HomeForumTopic {
                    slug,
                    category_slug,
                    category_title,
                    title,
                    replies_count,
                    has_solution,
                }
            },
        )
        .collect())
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
    if page == 1 && items.is_empty() && active_preset.is_empty()
        && params.build.is_none() && params.php.is_none() && !params.free_only.unwrap_or(false)
        && let Some(query) = needle
    {
        super::ecosystem::record_miss(&state, &headers, query).await;
    }
    if page > 1 && items.is_empty() { return Err(AppError::NotFound); }
    let previous = (page > 1).then(||page_link(page-1));
    let next = (items.len()>24).then(||page_link(page+1));
    items.truncate(24);
    let demand_topic_suggestion = super::ecosystem::normalize_demand_topic(&search_query)
        .unwrap_or_default()
        .to_owned();
    if headers.contains_key("hx-request") {
        let mut response = HtmlTemplate(CatalogResultsBlockTemplate {
            search_query,
            active_preset,
            previous, next, featured_modules: items,
            demand_topic_suggestion,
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
    let hub_links = if search_query.is_empty() && active_preset.is_empty() && page == 1 {
        virtual_hub_links(&lang, None)
    } else {
        vec![]
    };
    let collection_json = if search_query.is_empty() {
        let cat_title = miropencart_templates::locale::translate(&lang, "Каталог модулей");
        let cat_desc = miropencart_templates::locale::translate(
            &lang,
            "Выберите модули для OpenCart и ocStore по задаче и совместимости. В каталоге есть бесплатные установщики, цены и инструкции.",
        );
        let page_route = if page > 1 {
            format!("/catalog?page={page}")
        } else {
            "/catalog".to_owned()
        };
        collection_json_ld(
            state.config.primary_origin.as_str(),
            &lang,
            &page_route,
            cat_title,
            cat_desc,
            &items,
        )
    } else {
        String::new()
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
        forum_topics: Vec::new(),
        blog_posts: Vec::new(),
        news_items: Vec::new(),
        hub_links,
        collection_json,
        demand_topic_suggestion,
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
    #[derive(Clone)]
    enum SectionMeta {
        Category(Uuid, String, String),
        Redirect(String),
        Missing,
    }
    let meta_key = format!(
        "cat:section:{slug}:{lang}:{}:{}",
        state.cache.catalog_epoch(),
        state.cache.locale_epoch()
    );
    let db_meta = state.db.clone();
    let slug_meta = slug.clone();
    let lang_meta = lang.clone();
    let section_meta = state
        .cache
        .get_or_load::<SectionMeta, _, _>(
            meta_key,
            |_| 256,
            move || async move {
                let details: Option<(Uuid, String, String)> = sqlx::query_as(
                    "SELECT c.id,coalesce(t.title,c.translations->>$2,c.name_ru),coalesce(t.summary,c.description)
                     FROM categories c LEFT JOIN public_locale_ready t ON NOT t.on_docs AND t.path='/catalog/'||c.slug AND t.lang=$2
                     WHERE c.slug=$1 AND c.published",
                )
                .bind(&slug_meta)
                .bind(&lang_meta)
                .fetch_optional(&db_meta)
                .await?;
                if let Some((id, name, description)) = details {
                    return Ok(SectionMeta::Category(id, name, description));
                }
                if let Some(target) = sqlx::query_scalar::<_, String>(
                    "SELECT c.slug FROM category_slug_redirects r JOIN categories c ON c.id=r.category_id
                     WHERE r.slug=$1 AND c.published",
                )
                .bind(&slug_meta)
                .fetch_optional(&db_meta)
                .await?
                {
                    return Ok(SectionMeta::Redirect(target));
                }
                Ok(SectionMeta::Missing)
            },
        )
        .await?;
    let mut filters = CatalogQuery::default();
    let (name, description) = match (*section_meta).clone() {
        SectionMeta::Category(id, name, description) => {
            filters.category = Some(id);
            (name, description)
        }
        SectionMeta::Redirect(target) => {
            return Ok(Redirect::permanent(&miropencart_templates::locale::path(
                &lang,
                &format!("/catalog/{target}"),
            ))
            .into_response());
        }
        SectionMeta::Missing => {
            if let Some((_, raw_name, raw_desc)) =
                VIRTUAL_HUBS.iter().find(|(hub, _, _)| *hub == slug)
            {
                match slug.as_str() {
                    "opencart-4" => filters.builds_any = Some(vec!["oc40".into(), "oc41".into()]),
                    "ocstore-3" => filters.builds_any = Some(vec!["ocstore30".into()]),
                    "opencart-3" => filters.builds_any = Some(vec!["oc30".into()]),
                    "opencart-2-3" => {
                        filters.builds_any =
                            Some(vec!["oc23".into(), "ocstore23".into(), "ocpro23".into()])
                    }
                    "free" => filters.free_only = Some(true),
                    _ => return Err(AppError::NotFound),
                }
                (
                    miropencart_templates::locale::translate(&lang, raw_name).to_owned(),
                    miropencart_templates::locale::translate(&lang, raw_desc).to_owned(),
                )
            } else {
                return Err(AppError::NotFound);
            }
        }
    };
    let page = input.page.unwrap_or(1);
    if !(1..=10_000).contains(&page) {return Err(AppError::NotFound);}
    let path = miropencart_templates::locale::path(&lang,&format!("/catalog/{slug}"));
    if input.page == Some(1) {return Ok(Redirect::permanent(&path).into_response());}
    let page_path = |page| if page==1 {path.clone()} else {format!("{path}?page={page}")};
    filters.offset = i64::from(page - 1) * 24;
    let content_lang = crate::i18n::PAGE.try_with(|page| page.original_language.clone()).unwrap_or_default();
    let content_lang = if content_lang.is_empty() { &lang } else { &content_lang };
    let mut items = load_module_cards(&state,None,None,25,Some(&filters),content_lang,None).await?;
    if items.is_empty() && (page != 1 || slug != "themes") {return Err(AppError::NotFound);}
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
    let collection_route = if page > 1 {
        format!("/catalog/{slug}?page={page}")
    } else {
        format!("/catalog/{slug}")
    };
    let collection_json = collection_json_ld(
        state.config.primary_origin.as_str(),
        &lang,
        &collection_route,
        &name,
        &description,
        &items,
    );
    let mut response = HtmlTemplate(CatalogSectionTemplate {
        lang,
        name,
        description,
        items,
        previous,
        next,
        collection_json,
    })
    .into_response();
    crate::delivery::vary_hx_request(&mut response);
    Ok(response)
}

pub async fn integration_hub(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path(slug): Path<String>,
    Query(input): Query<SectionPage>,
) -> Result<Response, AppError> {
    let page = input.page.unwrap_or(1);
    if !(1..=10_000).contains(&page) {
        return Err(AppError::NotFound);
    }
    let path = miropencart_templates::locale::path(&lang, &format!("/integrations/{slug}"));
    if input.page == Some(1) {
        return Ok(Redirect::permanent(&path).into_response());
    }
    let profile_key = format!("cat:int:profile:{slug}:{}", state.cache.catalog_epoch());
    let db_prof = state.db.clone();
    let slug_prof = slug.clone();
    let profile_arc = state
        .cache
        .get_or_load::<Option<(String, String)>, _, _>(
            profile_key,
            |_| 160,
            move || async move {
                let row: Option<(String, String)> = sqlx::query_as(
                    "SELECT p.integration, p.task
                     FROM module_match_profiles p
                     JOIN modules m ON m.id=p.module_id
                     WHERE m.status='published' AND NOT m.is_demo
                       AND (seo_transliterate_slug(p.integration, p.task)=$1 OR p.task=$1)
                     ORDER BY m.sales_count DESC
                     LIMIT 1",
                )
                .bind(&slug_prof)
                .fetch_optional(&db_prof)
                .await?;
                Ok(row)
            },
        )
        .await?;
    let Some((integration_label, task_label)) = (*profile_arc).clone() else {
        return Err(AppError::NotFound);
    };
    let label = if integration_label.trim().is_empty() {
        task_label.trim().to_owned()
    } else {
        integration_label.trim().to_owned()
    };
    let filters = CatalogQuery {
        offset: i64::from(page - 1) * 24,
        integration_slug: Some(slug.clone()),
        ..Default::default()
    };
    let hubs_key = format!("cat:int:hubs:{}", state.cache.catalog_epoch());
    let db_hubs = state.db.clone();
    let (mut items, other_integrations_arc) = tokio::try_join!(
        load_module_cards(&state, None, None, 25, Some(&filters), &lang, None),
        state.cache.get_or_load::<Vec<(String, String)>, _, _>(
            hubs_key,
            |v| (v.len() * 96 + 64) as u32,
            move || async move {
                let rows = sqlx::query_as(
                    "SELECT seo_transliterate_slug(p.integration, p.task) AS s,
                            max(coalesce(nullif(p.integration,''), p.task)) AS label
                     FROM module_match_profiles p
                     JOIN modules m ON m.id=p.module_id AND m.status='published' AND NOT m.is_demo
                     GROUP BY 1
                     ORDER BY count(*) DESC, 1
                     LIMIT 16",
                )
                .fetch_all(&db_hubs)
                .await?;
                Ok(rows)
            },
        ),
    )?;
    if items.is_empty() {
        return Err(AppError::NotFound);
    }
    let page_path = |p| if p == 1 { path.clone() } else { format!("{path}?page={p}") };
    let next = (items.len() > 24).then(|| page_path(page + 1));
    items.truncate(24);
    let previous = (page > 1).then(|| page_path(page - 1));
    let hub_links = (*other_integrations_arc)
        .iter()
        .map(|(s, hub_label)| HubLink {
            href: miropencart_templates::locale::path(&lang, &format!("/integrations/{s}")),
            label: hub_label.clone(),
            active: s == &slug,
        })
        .collect();

    let title = format!(
        "{} {label} OpenCart",
        miropencart_templates::locale::translate(&lang, "Интеграция")
    );
    let description = if task_label.trim().is_empty() {
        format!(
            "{}: {label} — {}.",
            miropencart_templates::locale::translate(&lang, "Модули для интеграции с"),
            miropencart_templates::locale::translate(&lang, "совместимость, цены и документация")
        )
    } else {
        format!(
            "{}: {label} ({task_label}) — {}.",
            miropencart_templates::locale::translate(&lang, "Модули для интеграции с"),
            miropencart_templates::locale::translate(&lang, "совместимость, цены и документация")
        )
    };
    let collection_route = if page > 1 {
        format!("/integrations/{slug}?page={page}")
    } else {
        format!("/integrations/{slug}")
    };
    let collection_json = collection_json_ld(
        state.config.primary_origin.as_str(),
        &lang,
        &collection_route,
        &title,
        &description,
        &items,
    );
    Ok(HtmlTemplate(IntegrationHubTemplate {
        lang,
        slug,
        title,
        description,
        hub_links,
        items,
        previous,
        next,
        collection_json,
    })
    .into_response())
}

#[derive(Clone, sqlx::FromRow)]
struct ModuleDetailRow {
    has_origin:bool,
    listing:sqlx::types::Json<(String,String,String,String,String)>,
    specs:sqlx::types::Json<Vec<(String,String)>>,
    pub photo:String,
    archived: bool,
    id: Uuid,
    chapter: Option<String>,
    volume_discounts: sqlx::types::Json<Vec<(i32, i16)>>,
    title: String,
    short_summary: String,
    description_html: String,
    blocked_links: Vec<Vec<u8>>,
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
    activation_sku: Option<String>,
    test_copy: bool,
    protection_type: String,
    download_source: String,
    current_version: String,
    license_type: String,
    author: String,
    author_slug: String,
    cover_social_ready: bool,
    localized_social: Option<String>,
    category_slug: String,
    seller_id: Uuid,
    search_title: String,
    search_description: String,
    faq: sqlx::types::Json<Vec<(String, String)>>,
    updated_iso: String,
    updated_label: String,
}

#[derive(Deserialize)]
pub struct ArchiveFilter { build: Option<String>, #[serde(rename = "ref", default)] author_ref: Option<String> }

fn static_stage_width(name: &str) -> Option<u32> {
    match name {
        "tbank-cover" => Some(1200),
        "easychat-opencart-catalog" | "indexnow-catalog" => Some(832),
        _ => None,
    }
}

pub async fn module_detail(
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path(slug): Path<String>,
    Query(filter): Query<ArchiveFilter>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, AppError> {
    let mod_cache_key = format!(
        "mod:row:{slug}:{lang}:{}:{}",
        state.cache.catalog_epoch(),
        state.cache.locale_epoch()
    );
    let db_mod = state.db.clone();
    let slug_q = slug.clone();
    let lang_q = lang.clone();
    let module_arc = state.cache.get_or_load::<Option<ModuleDetailRow>, _, _>(
        mod_cache_key,
        |row| row.as_ref().map_or(128, |m| (m.description_html.len() + m.changelog_md.len() + 2048).min(u32::MAX as usize) as u32),
        move || async move {
            let mut row: Option<ModuleDetailRow> = sqlx::query_as(
                "SELECT EXISTS(SELECT FROM module_oss_origins WHERE module_id=m.id) AS has_origin,jsonb_build_array(m.listing_kind,coalesce(m.demo_storefront_url,''),coalesce(m.demo_admin_url,''),coalesce(m.pagespeed_mobile::text,''),coalesce(m.pagespeed_desktop::text,'')) AS listing,m.status='archived' AS archived,m.id, coalesce(t.title,m.title) AS title, coalesce(t.summary,m.short_summary) AS short_summary,
                        coalesce(t.body_html,m.description_html) AS description_html, m.changelog_md,
                        coalesce(lp.blocked,ARRAY[]::bytea[]) AS blocked_links,
                        coalesce(copy.body_html,'') AS translated_history, coalesce(copy.fields,'{}') AS translated_copy,m.source_lang,
                        coalesce(ct.title,c.name_ru) AS category, coalesce(localized_art(m.id,$2,'wide'),m.cover_url) AS cover_url, m.is_free, m.is_demo, m.price_kopecks,
                        module_public_unit_price(m.id,m.price_kopecks) AS public_price,m.gallery_media,coalesce(m.description_videos,ARRAY[]::text[]) AS description_videos,
                        ARRAY(
                            SELECT coalesce(cms.label, build.code)
                            FROM unnest(m.compatible_builds) WITH ORDINALITY AS build(code, position)
                            LEFT JOIN cms_builds cms ON cms.code = build.code
                            ORDER BY build.position
                        ) AS builds,m.compatible_builds AS build_codes,
                        coalesce((SELECT jsonb_agg(jsonb_build_array(label,vals) ORDER BY id) FROM
 (SELECT g.id,g.label,string_agg(o.label,', ' ORDER BY o.id) vals FROM module_specs a
 JOIN spec_options o ON o.id=a.option_id JOIN spec_groups g ON g.id=o.group_id
 WHERE a.module_id=m.id GROUP BY g.id) specs),'[]') specs,
                        m.compatible_php, m.activation_sku, m.test_copy, m.protection_type, m.download_source, m.current_version,
                        m.license_type,m.seller_id,
                        coalesce(nullif(e.search_title,''),copy.fields->>'search-title','') AS search_title,
                        coalesce(nullif(e.search_description,''),copy.fields->>'search-description','') AS search_description,
                        coalesce(source_copy.faq,'[]'::jsonb) AS faq,
                        to_char(greatest(m.updated_at,source_copy.updated_at,e.updated_at) AT TIME ZONE 'Europe/Moscow','YYYY-MM-DD') AS updated_iso,
                        to_char(greatest(m.updated_at,source_copy.updated_at,e.updated_at) AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY') AS updated_label,
                        coalesce(u.photo_id::text,'') AS photo, CASE WHEN u.username='alfa_it' THEN 'OpenCarter' ELSE u.display_name END AS author,
                        CASE WHEN u.is_seller AND u.seller_status='approved' AND NOT u.is_anonymized THEN coalesce(u.author_slug,'') ELSE '' END AS author_slug,
                        localized_art(m.id,$2,'social') AS localized_social, coalesce(mi.social_preview_ready,false) AS cover_social_ready,
                        c.slug AS category_slug,
                        first_docs_chapter(m.id,m.slug,$2) AS chapter,
                        coalesce((
                            SELECT jsonb_agg(jsonb_build_array(d.min_qty, d.discount_percent) ORDER BY d.min_qty)
                            FROM module_volume_discounts d WHERE d.module_id = m.id
                        ), '[]'::jsonb) AS volume_discounts
                 FROM modules m JOIN users u ON u.id = m.seller_id
                 LEFT JOIN listing_policy lp ON lp.module_id=m.id
                 JOIN categories c ON c.id = m.category_id
                 LEFT JOIN media_images mi ON m.cover_url='/media/images/'||mi.id::text||'.'||mi.extension
                 LEFT JOIN public_locale_ready t ON m.source_lang<>$2 AND NOT t.on_docs AND t.path='/module/'||m.slug AND t.lang=$2
                 LEFT JOIN public_locale_ready ct ON $2<>'ru' AND NOT ct.on_docs AND ct.path='/catalog/'||c.slug AND ct.lang=$2
                 LEFT JOIN public_locale_supplement_ready copy ON m.source_lang<>$2 AND NOT copy.on_docs AND copy.path='/module/'||m.slug||'#copy' AND copy.lang=$2
                 LEFT JOIN module_editorial e ON e.module_id=m.id AND e.lang=$2
                 LEFT JOIN module_editorial source_copy ON source_copy.module_id=m.id AND source_copy.lang=m.source_lang
                 WHERE m.slug = $1 AND (m.status='published' OR (m.status='archived' AND m.public_archive AND NOT m.is_demo)) ",
            )
            .bind(&slug_q)
            .bind(&lang_q)
            .fetch_optional(&db_mod)
            .await?;
            // Parse the source once per locale/catalog epoch, outside DB connections.
            if let Some(item) = row.as_mut() {
                let (description, localized) = crate::services::video_embed::description(&item.description_html);
                item.description_videos.extend(localized);
                item.description_html = if item.blocked_links.is_empty() {
                    crate::services::link_policy::sanitize_html_outbound_links(&description)
                } else {
                    crate::services::link_policy::render_with_policy(&description, &item.blocked_links)
                };
                item.blocked_links = Vec::new();
            }
            Ok(row)
        },
    ).await?;
    let module = (*module_arc).clone();
    let Some(module) = module else {return crate::recovery::historical(&state,false,&format!("/module/{slug}"),&lang).await;};
    if module.archived {
        let successor: Option<String> = sqlx::query_scalar(
            "SELECT t.slug FROM module_alternatives a JOIN modules t ON t.id=a.target_id
             WHERE a.source_id=$1 AND a.decision='successor' AND t.status='published' AND NOT t.is_demo
             LIMIT 1",
        )
        .bind(module.id)
        .fetch_optional(&state.db)
        .await?;
        if let Some(target_slug) = successor {
            return Ok(Redirect::permanent(&miropencart_templates::locale::path(
                &lang,
                &format!("/module/{target_slug}"),
            ))
            .into_response());
        }
        let entitlement_fut = async {
            let buyer = super::customer::current(&state, &headers)
                .await?
                .map(|a| a.id);
            let item = super::downloads::entitled(&state, module.id, buyer).await?;
            let order: Option<Uuid> = if let Some(item) = item {
                sqlx::query_scalar("SELECT order_id FROM order_items WHERE id=$1")
                    .bind(item)
                    .fetch_optional(&state.db)
                    .await?
            } else {
                None
            };
            let downloads = if order.is_some() {
                super::downloads::available(&state, module.id, false, buyer).await?
            } else {
                vec![]
            };
            Ok::<_, AppError>((buyer, order, downloads))
        };
        let ((buyer, order, downloads), alternatives) = tokio::try_join!(
            entitlement_fut,
            super::alternatives::matches(
                &state,
                module.id,
                &lang,
                filter.build.as_deref().filter(|v| !v.is_empty()),
            ),
        )?;
        let docs=module.chapter.map(|c| format!("{}{}",state.config.docs_origin.as_str().trim_end_matches('/'),miropencart_templates::locale::path(&lang,&format!("/{slug}/{c}"))));
        let archive_tpl = HtmlTemplate(miropencart_templates::recovery::Archive {
            lang,title:module.title,summary:module.short_summary,version:module.current_version,builds:module.builds,docs,order:order.map(|id|format!("/account/orders/{id}")),guest:buyer.is_none(),alternatives,downloads
        });
        return if buyer.is_some() {
            Ok(super::visitor::no_store(archive_tpl))
        } else {
            Ok(archive_tpl.into_response())
        };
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
    let (reviews_rows, (terms,access), mut downloads, checkout_available, relations, can_review, compatibility_filters, related_posts, related_topics) = tokio::try_join!(
        super::reviews::load_module_reviews_cached(&state, id,&lang),
        super::downloads::purchase_window(&state,id,buyer,!module.is_free && !module.is_demo,lang==module.source_lang),
        super::downloads::available(&state, id, module.is_free, buyer),
        checkout,
        async {
            let rel_key = format!(
                "mod:rel:{id}:{lang}:{}:{}",
                state.cache.catalog_epoch(),
                state.cache.locale_epoch()
            );
            let db_rel = state.db.clone();
            let lang_rel = lang.clone();
            let cached = state.cache.get_or_load::<Vec<(String, String, String, String)>, _, _>(
                rel_key,
                |rows| (rows.len() * 256 + 128) as u32,
                move || async move {
                    let rows = sqlx::query_as("WITH explicit AS MATERIALIZED (SELECT slug,title,kind,note FROM catalog_relations($1,$2)),
                        suggestions AS (
                            SELECT g.slug,coalesce(t.title,g.title) AS title,g.hop_depth,g.shared_topics_count,g.active_watchers
                            FROM demand_ecosystem_graph_for_module($1,8) g
                            LEFT JOIN module_translations t ON t.module_id=g.module_id AND t.lang=$2
                            WHERE NOT EXISTS (SELECT FROM explicit x WHERE x.slug=g.slug)
                            ORDER BY g.hop_depth,g.shared_topics_count DESC,g.active_watchers DESC,g.slug LIMIT 4
                        )
                        SELECT slug,title,kind,note FROM explicit
                        UNION ALL SELECT slug,title,'suggested','' FROM suggestions")
                        .bind(id)
                        .bind(&lang_rel)
                        .fetch_all(&db_rel)
                        .await?;
                    Ok(rows)
                },
            ).await?;
            Ok((*cached).clone())
        },
        super::reviews::can_review(&state, &slug, buyer),
        super::presentation::advisor_filters(&state),
        async {
            let posts_key = format!(
                "cat:mod:posts:{id}:{lang}:{}:{}",
                state.cache.content_epoch(),
                state.cache.locale_epoch()
            );
            let db_posts = state.db.clone();
            let lang_posts = lang.clone();
            let cached = state
                .cache
                .get_or_load::<Vec<(String, String)>, _, _>(
                    posts_key,
                    |v| (v.len() * 128 + 64) as u32,
                    move || async move {
                        let rows = sqlx::query_as(
                            "SELECT p.slug, coalesce(pt.title, pts.title)
                             FROM blog_post_modules bpm
                             JOIN blog_posts p ON p.id=bpm.post_id
                             JOIN blog_post_translations pts ON pts.post_id=p.id AND pts.lang=p.source_lang
                             LEFT JOIN public_locale_ready pt ON $2<>'ru' AND NOT pt.on_docs AND pt.path='/blog/'||p.slug AND pt.lang=$2
                             WHERE bpm.module_id=$1 AND p.is_published AND p.published_at<=now()
                               AND ($2='ru' OR p.source_lang=$2 OR pt.lang IS NOT NULL)
                             ORDER BY bpm.sort_order, p.published_at DESC
                             LIMIT 6",
                        )
                        .bind(id)
                        .bind(&lang_posts)
                        .fetch_all(&db_posts)
                        .await?;
                        Ok(rows)
                    },
                )
                .await?;
            Ok::<_, AppError>((*cached).clone())
        },
        async {
            let topics_key = format!(
                "cat:mod:topics:{id}:{lang}:{}:{}",
                state.cache.forum_epoch(),
                state.cache.locale_epoch()
            );
            let db_topics = state.db.clone();
            let lang_topics = lang.clone();
            let cached = state
                .cache
                .get_or_load::<Vec<(String, String, i32)>, _, _>(
                    topics_key,
                    |v| (v.len() * 160 + 64) as u32,
                    move || async move {
                        let rows = sqlx::query_as(
                            "SELECT '/forum/'||c.slug||'/'||t.slug, coalesce(l.title, t.title), t.replies_count
                             FROM forum_topics t
                             JOIN forum_categories c ON c.id=t.category_id
                             LEFT JOIN public_locale_texts l ON $2<>'ru' AND NOT l.on_docs AND l.path='/forum/'||c.slug||'/'||t.slug AND l.lang=$2
                               AND l.revision=md5(jsonb_build_object('title',t.title,'html',t.body_html)::text)
                             WHERE t.module_id=$1 AND NOT t.hidden
                             ORDER BY t.has_solution DESC, t.replies_count DESC, t.last_post_at DESC
                             LIMIT 5",
                        )
                        .bind(id)
                        .bind(&lang_topics)
                        .fetch_all(&db_topics)
                        .await?;
                        Ok(rows)
                    },
                )
                .await?;
            Ok::<_, AppError>((*cached).clone())
        },
    )?;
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
            if file.href.contains("?package=") || file.label=="Полный комплект" { continue; }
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
    let cover_alt_owned = crate::services::import_enrichment::seo_image_alt(
        &module.title,
        &module.category,
        &module.builds,
        "cover",
        1,
    );
    let cover = module.cover_url.as_deref().map(|url| {
        let caption = if original_language {
            cover_alt_owned.clone()
        } else {
            translate("Обложка модуля").to_owned()
        };
        (url, caption)
    });
    let frames = gallery.iter().enumerate().filter(|(_, entry)| entry["type"]=="image")
        .filter_map(|(index, entry)| {
            let url = entry["url"].as_str()?;
            let fallback_alt = if original_language {
                crate::services::import_enrichment::seo_image_alt(
                    &module.title,
                    &module.category,
                    &module.builds,
                    "screen",
                    index + 1,
                )
            } else {
                translate("Скриншот модуля").to_owned()
            };
            let caption = if original_language { entry["alt"].as_str() } else {
                copy[format!("caption:{}", index + 1)].as_str()
            }.filter(|text| !text.trim().is_empty()).map(ToOwned::to_owned).unwrap_or(fallback_alt);
            Some((url, caption))
        });
    let mut seen = std::collections::HashSet::new();
    let frames: Vec<_> = cover.into_iter().chain(frames).filter(|(url, _)| {
        (url.starts_with("/static/products/") || media::image_location(url).is_some()) && seen.insert(*url)
    }).collect();
    let media_ids: Vec<_> = frames.iter().filter_map(|(url, _)| media::image_location(url).map(|(id, _)| id)).collect();
    let inline = module.description_videos;
    let mut videos = gallery_videos(&module.gallery_media, &inline);

    let need_admin_check = !module.is_demo && !reviews_rows.is_empty() && buyer != Some(module.seller_id);
    let admin_reply_fut = async {
        if need_admin_check {
            Ok::<bool, AppError>(
                super::auth::admin_session(&state, &headers)
                    .await?
                    .is_some_and(|admin| admin.user_id == module.seller_id),
            )
        } else {
            Ok(false)
        }
    };
    let media_fut = async {
        if media_ids.is_empty() {
            return Ok::<Vec<(Uuid, bool, Vec<i32>, bool, bool, i32)>, AppError>(Vec::new());
        }
        let media_key = format!("mod:media:{id}:{}", state.cache.catalog_epoch());
        let db_media = state.db.clone();
        let ids_owned = media_ids.clone();
        let cached = state
            .cache
            .get_or_load::<Vec<(Uuid, bool, Vec<i32>, bool, bool, i32)>, _, _>(
                media_key,
                |rows| (rows.len() * 64 + 64) as u32,
                move || async move {
                    let rows: Vec<(Uuid, bool, Vec<i32>, bool, bool, i32)> = sqlx::query_as(
                        "SELECT id,poster_ready,coalesce(filmstrip_widths,'{}'),catalog_preview_480,catalog_preview_832,width::int FROM media_images WHERE id=ANY($1)",
                    )
                    .bind(ids_owned)
                    .fetch_all(&db_media)
                    .await?;
                    Ok(rows)
                },
            )
            .await?;
        Ok((*cached).clone())
    };
    let videos_fut = async {
        if !videos.is_empty() {
            enrich_videos(&state, videos.iter_mut()).await?;
        }
        Ok::<(), AppError>(())
    };
    let ctr_fut = async {
        Ok::<_, AppError>(
            crate::services::ai_growth::active_ctr_override(&state, id, &lang)
                .await
                .ok()
                .flatten(),
        )
    };
    let (admin_can_reply, media_rows, (), ctr_override) =
        tokio::try_join!(admin_reply_fut, media_fut, videos_fut, ctr_fut)?;

    let can_reply = !module.is_demo
        && !reviews_rows.is_empty()
        && (buyer == Some(module.seller_id) || admin_can_reply);
    let mut uploaded = std::collections::HashMap::with_capacity(media_rows.len());
    for (mid, poster, widths, small, large, original_width) in media_rows {
        uploaded.insert(mid, (poster, widths, small, large, original_width));
    }
    let images: Vec<_> = frames.into_iter().map(|(url, caption)| {
        let original = asset_url(url).to_owned();
        let mut stage = original.clone();
        let mut variants = Vec::new();
        let mut stage_srcset = String::new();
        if let Some((id,_)) = media::image_location(url) {
            if let Some((poster,widths,small,large,original_width)) = uploaded.get(&id) {
                if *poster {stage=media::poster_url(id);}
                else if *small || *large {
                    let mut choices=Vec::new();
                    for (size, present) in [(480,*small),(832,*large)] {
                        if present && size < *original_width {
                            choices.push(format!("{} {size}w", media::catalog_preview_url(id,size as u32)));
                        }
                    }
                    if !choices.is_empty() {
                        choices.push(format!("{original} {original_width}w"));
                        stage_srcset=choices.join(", ");
                    }
                }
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
    if uri.path().ends_with("/live.json") {
        let versioned = |value: &str| crate::asset_links::html(format!(" {value}"))[1..].to_owned();
        let gallery: Vec<_> = images.iter().map(|frame| serde_json::json!({
            "url":versioned(&frame.url), "stage":versioned(&frame.stage),
            "srcset":versioned(&frame.stage_srcset), "thumbnail":versioned(&frame.thumbnail),
            "thumbset":versioned(&frame.srcset), "caption":frame.caption
        })).collect();
        return Ok(super::visitor::no_store(axum::Json(serde_json::json!({
            "slug":slug, "gallery":gallery, "version":module.current_version,
            "price":Kopecks(if module.is_free {0} else {module.public_price}).to_string(),
            "base":(module.public_price<module.price_kopecks).then(||Kopecks(module.price_kopecks).to_string())
        }))));
    }
    if !videos.is_empty() && !original_language {
        for video in &mut videos {
            video.title = copy[format!("video:{}", video.original_url)].as_str().unwrap_or_default().into();
        }
    }
    for video in &mut videos {
        video.thumbnail = video_poster(&state, images.first().map(|f| f.stage.as_str()));
    }
    let gallery_videos = videos.iter().filter(|v|v.in_gallery).cloned().collect();
    let canonical = crate::i18n::PAGE.try_with(|page| page.canonical.clone()).unwrap_or_default();
    let canonical = state.config.primary_origin.join(&if canonical.is_empty() { format!("/module/{slug}") } else { canonical }).map_err(anyhow::Error::from)?;
    let image_urls: Vec<_> = images.iter().take(6).filter_map(|image| canonical.join(&image.stage).ok()).collect();
    let social_image = module.localized_social.clone().or_else(||social_cover(module.cover_url.as_deref(),module.cover_social_ready)).and_then(|path| canonical.join(&path).ok())
    .or_else(|| image_urls.first().cloned()).map(|url| url.to_string()).unwrap_or_default();
    let origin_base = state.config.primary_origin.as_str().trim_end_matches('/');
    let identity = format!("{}#software-{id}", state.config.primary_origin.as_str());
    let amount = if module.is_free {0} else {module.public_price};
    let money = |value| format!("{}.{:02}",value/100,value%100);
    let offer_price = (!module.is_demo && (module.is_free || amount>0)).then(||money(amount));
    let availability = if checkout_available || module.is_free && !downloads.is_empty() {
        "https://schema.org/InStock"
    } else { "https://schema.org/OutOfStock" };
    let meta_summary = if let Some(ov) = ctr_override.as_ref().filter(|ov| !ov.description.is_empty()) {
        ov.description.clone()
    } else if module.search_description.is_empty() {
        fallback_search_description(
            &module.short_summary,
            &module.build_codes,
            &module.compatible_php,
            module.is_free,
            amount,
            &lang,
        )
    } else {
        module.search_description.clone()
    };
    let mut author_schema = serde_json::json!({"@type":"Organization","name":module.author});
    if !module.author_slug.is_empty() {
        author_schema["url"] = serde_json::Value::String(format!(
            "{origin_base}{}",
            miropencart_templates::locale::path(&lang, &format!("/authors/{}", module.author_slug))
        ));
    }
    let mut product = serde_json::json!({"@context":"https://schema.org",
        "@type":["Product","SoftwareApplication"], "@id":identity.as_str(),
        "name":module.title,"description":meta_summary,"url":canonical.as_str(),"sku":id.to_string(),
        "author":author_schema,
        "softwareVersion":module.current_version,"applicationCategory":"BusinessApplication",
        "applicationSubCategory":module.category,
        "operatingSystem":"OpenCart, ocStore, PHP",
        "softwareRequirements":module.builds.iter().cloned().chain(module.compatible_php.iter().map(|version| format!("PHP {version}"))).collect::<Vec<_>>(),
        "inLanguage":lang,"dateModified":module.updated_iso,
        "additionalProperty":[{"@type":"PropertyValue","name":"OpenCart / ocStore","value":module.builds.join(", ")},
          {"@type":"PropertyValue","name":"PHP","value":module.compatible_php.join(", ")}]});
    if !image_urls.is_empty() {
        product["image"]=serde_json::json!(image_urls);
        product["screenshot"]=serde_json::json!(image_urls);
    }
    if module.is_free && let [file] = downloads.as_slice() {
        product["fileSize"]=format!("{} B",file.size_bytes).into();
    }
    if let Some(price) = &offer_price {
        let mut offer = serde_json::json!({"@type":"Offer","@id":format!("{identity}-offer"),
            "url":canonical.as_str(),"priceCurrency":"RUB","price":price,"availability":availability,
            "priceValidUntil":"2027-12-31",
            "hasMerchantReturnPolicy":{
                "@type":"MerchantReturnPolicy",
                "applicableCountry":"RU",
                "returnPolicyCategory":"https://schema.org/MerchantReturnNotPermitted"
            }});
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
        let review_items: Vec<_> = reviews_rows
            .iter()
            .filter(|row| row.4 || row.6)
            .take(10)
            .map(|row| serde_json::json!({
                "@type": "Review",
                "author": { "@type": "Person", "name": row.1 },
                "reviewRating": { "@type": "Rating", "ratingValue": row.2, "bestRating": 5, "worstRating": 1 },
                "reviewBody": row.3,
            }))
            .collect();
        if !review_items.is_empty() {
            product["review"] = serde_json::Value::Array(review_items);
        }
    }
    let product_json = if module.is_demo { String::new() } else { product.to_string().replace('<',"\\u003c") };
    let faq_json = if module.is_demo || faq.is_empty() {
        String::new()
    } else {
        let entities: Vec<_> = faq
            .iter()
            .map(|(q, a)| serde_json::json!({
                "@type": "Question",
                "name": q,
                "acceptedAnswer": { "@type": "Answer", "text": a }
            }))
            .collect();
        serde_json::json!({
            "@context": "https://schema.org",
            "@type": "FAQPage",
            "mainEntity": entities
        })
        .to_string()
        .replace('<', "\\u003c")
    };
    let search_title = if let Some(ov) = ctr_override.as_ref().filter(|ov| !ov.title.is_empty()) {
        ov.title.clone()
    } else if module.search_title.is_empty() {
        fallback_search_title(&module.title, &module.build_codes, &module.category, module.is_free, &lang)
    } else {
        module.search_title.clone()
    };
    let compatibility = compact_compatibility(&module.build_codes,&module.compatible_php).join(" · ");
    let default_pane = super::presentation::CURRENT.with(|layout| {
        layout.blocks("module").into_iter()
            .find(|block| block.id != "history" || !changelog.is_empty())
            .map_or_else(|| "overview".to_owned(), |block| block.id)
    });
    let (description_html, toc_items) = crate::services::docs_markup::prepare_headings(&module.description_html, "product-");
    let subscription_plans: Vec<miropencart_templates::ModuleSubscriptionPlanView> = {
        use crate::services::subscription_billing as sb;
        let sub_policy = sb::load_policy(&state.db).await;
        if !sub_policy.storefront_enabled() {
            Vec::new()
        } else {
        let rows: Vec<(Uuid, String, String, String, String, i64, i64, String, String, i16, i16, bool, Option<String>)> =
            sqlx::query_as(
                "SELECT id, code, title, billing_model, interval_unit, price_kopecks,
                        coalesce(support_kopecks, 0), coalesce(service_scope, ''),
                        description, trial_days, grace_days, recommended,service_code
                 FROM module_subscription_plans
                 WHERE module_id = $1 AND enabled = TRUE AND trial_days=0 AND seller_id=$2
                 ORDER BY recommended DESC, billing_model, price_kopecks ASC
                 ",
            )
            .bind(id).bind(module.seller_id)
            .fetch_all(&state.db)
            .await?;
        // Only compare equivalent durations of the exact same service.
        let monthly_base: std::collections::HashMap<String, i64> = rows
            .iter()
            .filter(|r| r.4 == "monthly")
            .filter_map(|r| Some((r.12.clone()?, r.5)))
            .collect();
        rows.into_iter()
            .map(|(pid, code, title, model, unit, price_k, support_k, scope, desc, trial_d, grace_d, rec,service)| {
                let months = sb::interval_months(&unit) as i64;
                let monthly_eq = if months > 0 { price_k / months } else { price_k };
                let savings_pct = service.as_ref().and_then(|code|monthly_base.get(code))
                    .filter(|&&m1| m1 > 0 && months > 1 && m1 * months > price_k)
                    .map(|&m1| ((m1 * months - price_k) * 100) / (m1 * months))
                    .unwrap_or(0);
                miropencart_templates::ModuleSubscriptionPlanView {
                    id: pid.to_string(),
                    code,
                    title,
                    model_label: if model=="updates_support" && support_k==0 {"Только обновления"} else {sb::model_label_ru(&model)},
                    billing_model: model,
                    interval_label: sb::interval_label_ru(&unit),
                    interval_short: months.to_string(),
                    price: Kopecks(price_k),
                    monthly_price: Kopecks(monthly_eq),
                    support_kopecks: support_k,
                    rights_price: Kopecks((price_k - support_k).max(0)),
                    support_price: Kopecks(support_k),
                    service_scope: scope,
                    description: desc,
                    trial_days: trial_d,
                    grace_days: grace_d,
                    recommended: rec,
                    savings_pct,
                }
            })
            .collect()
        }
    };
    let seller_response_label = if module.is_demo {
        String::new()
    } else {
        let sla_key = format!("seller:sla:{}:{}", module.seller_id, state.cache.ops_epoch());
        let db_sla = state.db.clone();
        let sid = module.seller_id;
        let mins = state
            .cache
            .get_or_load::<Option<i32>, _, _>(sla_key, |_| 64, move || async move {
                Ok(
                    sqlx::query_scalar::<_, Option<i32>>("SELECT seller_avg_response_minutes($1)")
                        .bind(sid)
                        .fetch_one(&db_sla)
                        .await
                        .ok()
                        .flatten(),
                )
            })
            .await
            .ok()
            .and_then(|arc| *arc);
        match mins {
            Some(m) if m > 0 && m < 60 => format!("~{m} мин"),
            Some(m) if m >= 60 && m < 1440 => format!("~{} ч", (m + 30) / 60),
            Some(m) if m >= 1440 => format!("~{} дн", (m + 720) / 1440),
            _ => String::new(),
        }
    };
    let lab_rows: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT cms_version, php_version, evidence_tier
         FROM current_lab_evidence
         WHERE module_id = $1
           AND network_isolation = 'loopback_only'
         ORDER BY tested_at DESC, cms_version, php_version
         LIMIT 6",
    )
    .bind(id)
    .fetch_all(&state.db)
    .await
    .unwrap_or_default();
    let lab_badge_tier = if lab_rows.iter().any(|(_, _, t)| t == "verified_deep") {
        "verified_deep".to_owned()
    } else if !lab_rows.is_empty() {
        "generic_smoke".to_owned()
    } else {
        String::new()
    };
    let lab_badge_label = match lab_badge_tier.as_str() {
        "verified_deep" => "Проверено в офлайн-лаборатории RED · глубокий прогон".to_owned(),
        "generic_smoke" => "Проверено в офлайн-лаборатории RED · базовая проверка".to_owned(),
        _ => String::new(),
    };
    let lab_verified_matrix: Vec<String> = lab_rows
        .into_iter()
        .map(|(cms, php, _)| format!("OpenCart {cms} · PHP {php}"))
        .collect();
    let oss_origin: Option<OssOriginView> = if module.is_free && module.has_origin {
        sqlx::query_as::<_, (String, String, String, String, String, String, bool, i16,bool,bool)>(
            "SELECT m.origin_kind, o.spdx_license, o.upstream_provider, o.upstream_repo_url,
                    o.upstream_author, o.upstream_commit_sha, o.license_file_present,
                    o.red_lab_screenshots_count,
                    EXISTS(SELECT FROM oss_follow WHERE module_id=m.id AND user_id=$2),
                    EXISTS(SELECT FROM users WHERE id=$2 AND email_verified_at IS NOT NULL)
                    AND EXISTS(SELECT FROM oss_active_watch WHERE module_id=m.id)
             FROM module_oss_origins o
             JOIN modules m ON m.id = o.module_id
             JOIN release_candidates rc ON rc.id=o.tested_candidate AND rc.version=m.current_version AND rc.state='published' WHERE o.module_id = $1 AND EXISTS(SELECT FROM current_lab_evidence WHERE module_id=m.id)",
        )
        .bind(id).bind(buyer)
        .fetch_optional(&state.db)
        .await
        .ok()
        .flatten()
        .map(
            |(
                origin_kind,
                spdx_license,
                upstream_provider,
                upstream_repo_url,
                upstream_author,
                upstream_commit_sha,
                license_file_present,
                red_lab_screenshots_count,
                following,
                can_follow,
            )| {
                let upstream_repo_display = upstream_repo_url
                    .trim_start_matches("https://")
                    .to_owned();
                OssOriginView {
                    origin_kind,
                    spdx_license,
                    upstream_provider,
                    upstream_repo_url,
                    upstream_repo_display,
                    upstream_author,
                    upstream_commit_sha,
                    license_file_present,
                    red_lab_screenshots_count,
                    following,
                    can_follow,
                }
            },
        )
    } else {
        None
    };
    let template = HtmlTemplate(ModuleDetailTemplate {
        seller_response_label,
        has_update_plan:subscription_plans.iter().any(|p|p.billing_model=="updates_support"),
        subscription_plans,
        specs:module.specs.0.clone(),
        default_pane,
        relations,
        search_title,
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
        faq_json,
        social_image,
        software_identity: identity,
        offer_price,
        docs_url: format!("{}{}", state.config.docs_origin.as_str().trim_end_matches('/'), miropencart_templates::locale::path(&lang,&format!("/{slug}/{}",module.chapter.as_deref().unwrap_or_default()))),
        lang,
        has_docs: module.chapter.is_some(),
        id: id.to_string(),
        slug,
        title: module.title,
        summary: meta_summary,
        description_html,
        changelog_html: ammonia::clean(&changelog),
        category: module.category,
        photo:module.photo,author_name: module.author,
        author_slug: module.author_slug,
        is_free: module.is_free,
        is_demo: module.is_demo,
        checkout_available,
        includes_test: module.test_copy && module.activation_sku.as_ref().and_then(|sku| state.config.activation_issuers.get(sku)).is_some_and(|issuer|issuer.test_domains),
        primary_category_url: format!("/catalog/{}",module.category_slug),
        base_price: (module.public_price<module.price_kopecks).then_some(Kopecks(module.price_kopecks)),
        price: Kopecks(if module.is_free {0} else {module.public_price}),
        images,
        videos, gallery_videos,
        terms, access, downloads:super::downloads::group_versions(downloads),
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
            .collect(),
        related_posts,
        related_topics,
        lab_badge_tier,
        lab_badge_label,
        lab_verified_matrix,
        oss_origin, listing:module.listing.0,
    });
    let mut response = if buyer.is_some() { super::visitor::no_store(template) } else { template.into_response() };
    let speculative = ["sec-purpose", "purpose"].iter().any(|key| {
        headers.get(*key).and_then(|v| v.to_str().ok()).is_some_and(|v| v.contains("prefetch"))
    });
    if !speculative && let Some(raw_ref) = filter.author_ref.as_deref()
        && let Some(author_code) = raw_ref.strip_prefix("author-")
        && (2..=64).contains(&author_code.len())
        && author_code.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        && let Some(key) = sqlx::query_scalar::<_, Vec<u8>>(
            "SELECT referral_cookie_key FROM author_fee_policy WHERE singleton
             AND EXISTS (SELECT FROM users WHERE id=$1 AND lower(username)=lower($2))"
        ).bind(module.seller_id).bind(author_code).fetch_optional(&state.db).await?
        && let Some(signed) = super::cloud_checkout::sign_author_cookie(
            &key, module.seller_id, author_code, time::OffsetDateTime::now_utc().unix_timestamp())
    {
        let secure = if state.config.primary_origin.scheme() == "https" {
            "; Secure"
        } else {
            ""
        };
        let cookie = format!(
            "miro_author_ref={signed}; Path=/; Max-Age=2592000; HttpOnly; SameSite=Lax{secure}"
        );
        if let Ok(val) = axum::http::HeaderValue::from_str(&cookie) {
            response.headers_mut().append(axum::http::header::SET_COOKIE, val);
            response.headers_mut().insert(axum::http::header::CACHE_CONTROL, axum::http::HeaderValue::from_static("private, no-store"));
        }
    }
    Ok(response)
}

// Third-party embed posters may silently change format. Use the local AVIF cover.
fn video_poster(state: &AppState, cover: Option<&str>) -> String {
    let path = cover.filter(|p| p.ends_with(".avif") && (p.starts_with("/static/") || p.starts_with("/media/images/")))
        .unwrap_or("/static/social/market.avif");
    state.config.primary_origin.join(asset_url(path)).map(|url|url.to_string()).unwrap_or_default()
}

pub async fn watch_review(
    State(state): State<AppState>,
    Path((slug,anchor)): Path<(String,String)>,
) -> Result<impl IntoResponse, AppError> {
    let (module_opt, listed) = tokio::try_join!(
        sqlx::query_as::<_, (String, String, serde_json::Value, Vec<String>, Option<String>)>(
            "SELECT title,description_html,gallery_media,coalesce(description_videos,ARRAY[]::text[]),cover_url
             FROM modules WHERE slug=$1 AND status='published' AND NOT is_demo",
        )
        .bind(&slug)
        .fetch_optional(&state.db),
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM public_video_reviews WHERE slug=$1 AND anchor=$2)",
        )
        .bind(&slug)
        .bind(&anchor)
        .fetch_one(&state.db),
    )?;
    let (module_title, source, gallery, inline, cover) = module_opt.ok_or(AppError::NotFound)?;
    if !listed { return Err(AppError::NotFound); }
    let (_, extracted) = crate::services::video_embed::description(&source);
    let mut all = inline;
    all.extend(extracted);
    let mut video = gallery_videos(&gallery,&all).into_iter().find(|video|video.anchor==anchor)
        .ok_or(AppError::NotFound)?;
    enrich_videos(&state,std::iter::once(&mut video)).await?;
    video.thumbnail = video_poster(&state, cover.as_deref());
    let date = video.published_on.as_deref().filter(|_|!video.thumbnail.is_empty()).ok_or(AppError::NotFound)?;
    let title = if video.title.trim().is_empty() { format!("Видеообзор · {module_title}") } else {video.title.clone()};
    let description = if video.description.trim().is_empty() { format!("Видеообзор модуля «{module_title}» для OpenCart.") } else {video.description.clone()};
    let structured_data = serde_json::json!({"@context":"https://schema.org","@type":"VideoObject",
        "name":title,"description":description,"thumbnailUrl":video.thumbnail,"uploadDate":date,"embedUrl":video.embed_url
    }).to_string().replace('<',"\\u003c");
    Ok(HtmlTemplate(miropencart_templates::WatchReview {lang:"ru",slug,title,module_title,description,video,structured_data}))
}

#[derive(Clone, sqlx::FromRow)]
struct AuthorRow {
    pub photo:String,
    author_slug: String,
    display_name: String,
    bio: String,
    slugs: Vec<String>,
    titles: Vec<String>,
}

pub async fn authors_wall(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
) -> Result<impl IntoResponse, AppError> {
    let cache_key = format!(
        "authors:wall:{lang}:{}:{}",
        state.cache.catalog_epoch(),
        state.cache.locale_epoch()
    );
    let db = state.db.clone();
    let lang_q = lang.clone();
    let cached_rows = state.cache.get_or_load::<Vec<AuthorRow>, _, _>(
        cache_key,
        |rows| (rows.len() * 512 + 256) as u32,
        move || async move {
            let rows: Vec<AuthorRow> = sqlx::query_as(
                "SELECT coalesce(u.author_slug,'') AS author_slug,
                        coalesce(u.photo_id::text,'') AS photo, CASE WHEN u.username='alfa_it' THEN 'OpenCarter' ELSE u.display_name END AS display_name,
                        CASE WHEN $1='ru' THEN u.bio ELSE coalesce(bio.summary,'') END AS bio,
                        COALESCE(array_agg(m.slug ORDER BY coalesce(t.title,m.title),m.slug)
                            FILTER (WHERE m.id IS NOT NULL), '{}') AS slugs,
                        COALESCE(array_agg(coalesce(t.title,m.title) ORDER BY coalesce(t.title,m.title),m.slug)
                            FILTER (WHERE m.id IS NOT NULL), '{}') AS titles
                 FROM users u
                 JOIN modules m ON m.seller_id = u.id AND m.status = 'published' AND NOT m.is_demo
                 LEFT JOIN public_locale_ready t ON $1<>'ru' AND NOT t.on_docs AND t.path='/module/'||m.slug AND t.lang=$1
                 LEFT JOIN public_locale_supplement_ready bio ON $1<>'ru' AND NOT bio.on_docs AND bio.path='/authors#bio/'||u.id AND bio.lang=$1
                 WHERE u.is_seller AND u.seller_status = 'approved' AND NOT u.is_anonymized
                 GROUP BY u.id,bio.summary
                 ORDER BY COUNT(m.id) DESC, u.display_name, u.id",
            )
            .bind(&lang_q)
            .fetch_all(&db)
            .await?;
            Ok(rows)
        },
    ).await?;
    let rows = (*cached_rows).clone();

    Ok(HtmlTemplate(AuthorsTemplate {
        lang,
        authors: rows
            .into_iter()
            .map(|row| AuthorView {
                photo:row.photo,slug: row.author_slug,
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

#[derive(Clone, sqlx::FromRow)]
struct AuthorProfileRow {
    pub photo:String,
    id: Uuid,
    name: String,
    bio: String,
    legal_type: String,
}

#[derive(Clone, sqlx::FromRow)]
struct AuthorModuleProfileRow {
    slug: String,
    title: String,
    summary: String,
    category: String,
    builds: Vec<String>,
    price_kopecks: i64,
    is_free: bool,
    rating: f64,
    reviews_count: i32,
    sales_count: i32,
}

pub async fn author_profile(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path(slug): Path<String>,
) -> Result<impl IntoResponse, AppError> {
    let profile_key = format!(
        "author:profile:{slug}:{lang}:{}:{}",
        state.cache.catalog_epoch(),
        state.cache.locale_epoch()
    );
    let db_prof = state.db.clone();
    let slug_q = slug.clone();
    let lang_q = lang.clone();
    let cached_profile = state
        .cache
        .get_or_load::<Option<(AuthorProfileRow, Vec<AuthorModuleProfileRow>)>, _, _>(
            profile_key,
            |opt| opt.as_ref().map_or(64, |(a, m)| (a.bio.len() + m.len() * 256 + 128) as u32),
            move || async move {
                let author: Option<AuthorProfileRow> = sqlx::query_as(
                    "SELECT u.id,
                            coalesce(u.photo_id::text,'') AS photo, CASE WHEN u.username='alfa_it' THEN 'OpenCarter' ELSE u.display_name END AS name,
                            CASE WHEN $2='ru' THEN u.bio ELSE coalesce(bio.summary,'') END AS bio,
                            coalesce(u.seller_legal_type,'') AS legal_type
                     FROM users u
                     LEFT JOIN public_locale_supplement_ready bio
                       ON $2<>'ru' AND NOT bio.on_docs AND bio.path='/authors#bio/'||u.id AND bio.lang=$2
                     WHERE u.author_slug=$1 AND u.is_seller AND u.seller_status='approved' AND NOT u.is_anonymized",
                )
                .bind(&slug_q)
                .bind(&lang_q)
                .fetch_optional(&db_prof)
                .await?;
                let Some(author) = author else {
                    return Ok(None);
                };
                let rows: Vec<AuthorModuleProfileRow> = sqlx::query_as(
                    "SELECT m.slug,
                            coalesce(lt.title, m.title) AS title,
                            coalesce(lt.summary, m.short_summary) AS summary,
                            coalesce(ct.title, c.name_ru) AS category,
                            m.compatible_builds AS builds,
                            CASE WHEN m.is_free THEN 0 ELSE module_public_unit_price(m.id, m.price_kopecks) END AS price_kopecks,
                            m.is_free,
                            m.rating_avg::float8 AS rating,
                            m.reviews_count,
                            m.sales_count
                     FROM modules m
                     JOIN categories c ON c.id=m.category_id
                     LEFT JOIN public_locale_ready lt ON $2<>'ru' AND NOT lt.on_docs AND lt.path='/module/'||m.slug AND lt.lang=$2
                     LEFT JOIN public_locale_ready ct ON $2<>'ru' AND NOT ct.on_docs AND ct.path='/catalog/'||c.slug AND ct.lang=$2
                     WHERE m.seller_id=$1 AND m.status='published' AND NOT m.is_demo AND ($2='ru' OR lt.lang IS NOT NULL)
                     ORDER BY m.sales_count DESC, m.rating_avg DESC, m.title",
                )
                .bind(author.id)
                .bind(&lang_q)
                .fetch_all(&db_prof)
                .await?;
                Ok(Some((author, rows)))
            },
        )
        .await?;
    let Some((author, rows)) = (*cached_profile).clone() else {
        return Err(AppError::NotFound);
    };

    let mut total_sales = 0_i32;
    let modules: Vec<AuthorProfileModule> = rows
        .into_iter()
        .map(|row| {
            total_sales = total_sales.saturating_add(row.sales_count);
            AuthorProfileModule {
                slug: row.slug,
                title: row.title,
                summary: row.summary,
                category: row.category,
                builds_label: miropencart_templates::locale::translate(&lang, &card_builds(&row.builds)).to_owned(),
                price: Kopecks(if row.is_free { 0 } else { row.price_kopecks }),
                rating: row.rating,
                reviews_count: row.reviews_count,
                sales_count: row.sales_count,
            }
        })
        .collect();
    let modules_count = modules.len();
    let is_company = author.legal_type == "ooo";
    let origin = state.config.primary_origin.as_str().trim_end_matches('/');
    let url = format!("{origin}{}", miropencart_templates::locale::path(&lang, &format!("/authors/{slug}")));
    let profile_json = serde_json::json!({
        "@context": "https://schema.org",
        "@type": "ProfilePage",
        "url": url,
        "inLanguage": lang,
        "mainEntity": {
            "@type": if is_company { "Organization" } else { "Person" },
            "name": author.name,
            "description": author.bio,
            "url": url,
            "knowsAbout": ["OpenCart", "ocStore", "PHP"],
        }
    })
    .to_string()
    .replace('<', "\\u003c");

    Ok(HtmlTemplate(AuthorDetailTemplate {
        lang,
        slug,
        photo:author.photo,name: author.name,
        bio: author.bio,
        is_company,
        modules_count,
        total_sales,
        modules,
        profile_json,
    }))
}

pub async fn switch_language(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(code): Path<String>,
) -> Result<impl IntoResponse, AppError> {
    super::auth::require_same_origin(&state, &headers)?;
    let safe_lang = if is_supported(&code) {
        code
    } else {
        "ru".to_string()
    };
    let mut resp_headers = HeaderMap::new();
    let secure = if state.config.primary_origin.scheme() == "https" { "; Secure" } else { "" };
    let cookie = format!("lang={safe_lang}; Path=/; Max-Age=31536000; SameSite=Lax{secure}");
    if let Ok(val) = cookie.parse() {
        resp_headers.insert(header::SET_COOKIE, val);
    }
    Ok((StatusCode::OK, resp_headers, "OK"))
}

#[derive(sqlx::FromRow)]
struct ModuleCardRow {
    pub photo:String,
    slug: String,
    title: String,
    short_summary: String,
    price_kopecks: i64,
    cover_url: Option<String>,
    localized_cover: Option<String>,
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
    let offset = filters.map_or(0, |q| q.offset);
    let build = filters.and_then(|q| q.build.as_deref()).map(str::trim).filter(|v| !v.is_empty());
    let php = filters.and_then(|q| q.php.as_deref()).map(str::trim).filter(|v| !v.is_empty());
    let free_only = filters.and_then(|q| q.free_only).unwrap_or(false);
    let preset_val = filters.and_then(|q| super::search::preset(&q.preset));
    let category = filters.and_then(|q| q.category);

    let builds_any = filters.and_then(|q| q.builds_any.as_deref());
    let integration_slug = filters.and_then(|q| q.integration_slug.as_deref());

    // L1 cache for catalog, category, virtual SEO hub, preset, and integration browsing pages (first 3 pages, no ad-hoc search).
    let cacheable_browse = query.is_none() && semantic.is_none() && offset <= 48;
    if cacheable_browse {
        let (previews, video_mode) = super::presentation::CURRENT
            .try_with(|layout| (layout.card_previews, layout.card_video.as_str()))
            .unwrap_or((true, "click"));
        let builds_any_key = builds_any.map(|v| v.join(",")).unwrap_or_default();
        let key = format!(
            "cards:browse:{locale}:{featured:?}:{category:?}:{limit}:{offset}:{previews}:{video_mode}:{build:?}:{php:?}:{free_only}:{preset_val:?}:{builds_any_key}:{integration_slug:?}:{}:{}:{}",
            state.cache.catalog_epoch(),
            state.cache.locale_epoch(),
            state.cache.layout_epoch()
        );
        let st = state.clone();
        let loc = locale.to_owned();
        let owned_build = build.map(str::to_owned);
        let owned_php = php.map(str::to_owned);
        let owned_preset = preset_val.map(str::to_owned);
        let owned_builds_any = builds_any.map(|v| v.to_vec());
        let owned_integration = integration_slug.map(str::to_owned);
        let cached = state
            .cache
            .get_or_load::<Vec<ModuleCardView>, _, _>(
                key,
                |items| (items.len() * 1024 + 256) as u32,
                move || async move {
                    let local_filters = CatalogQuery {
                        build: owned_build,
                        php: owned_php,
                        free_only: free_only.then_some(true),
                        preset: owned_preset,
                        category,
                        offset,
                        builds_any: owned_builds_any,
                        integration_slug: owned_integration,
                        ..Default::default()
                    };
                    load_module_cards_uncached(
                        &st,
                        featured,
                        None,
                        limit,
                        Some(&local_filters),
                        &loc,
                        None,
                        previews,
                        video_mode,
                    )
                    .await
                },
            )
            .await?;
        return Ok((*cached).clone());
    }
    let (previews, video_mode) = super::presentation::CURRENT
        .try_with(|layout| (layout.card_previews, layout.card_video.as_str()))
        .unwrap_or((true, "click"));
    load_module_cards_uncached(
        state, featured, query, limit, filters, locale, semantic, previews, video_mode,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn load_module_cards_uncached(
    state: &AppState,
    featured: Option<bool>,
    query: Option<&str>,
    limit: i64,
    filters: Option<&CatalogQuery>,
    locale: &str,
    semantic: Option<&[Uuid]>,
    previews: bool,
    video_mode: &'static str,
) -> Result<Vec<ModuleCardView>, AppError> {
    let terms = query.map(super::search::variants);
    let build = filters.and_then(|q| q.build.as_deref()).map(str::trim).filter(|v| !v.is_empty());
    let php = filters.and_then(|q| q.php.as_deref()).map(str::trim).filter(|v| !v.is_empty());
    let free_only = filters.and_then(|q| q.free_only).unwrap_or(false);
    let preset_val = filters.and_then(|q| super::search::preset(&q.preset));
    let category = filters.and_then(|q| q.category);
    let offset = filters.map_or(0, |q| q.offset);
    let builds_any = filters.and_then(|q| q.builds_any.as_deref());
    let integration_slug = filters.and_then(|q| q.integration_slug.as_deref());

    // Fast path: RU listing without search query avoids public_locale_ready VIEWs and catalog_search_matches() entirely.
    let rows: Vec<ModuleCardRow> = if locale == "ru" && terms.is_none() {
        sqlx::query_as(
            "WITH page AS MATERIALIZED (
                 SELECT m.id, array_position($6,m.id) AS position, coalesce((SELECT weight FROM listing_policy lp WHERE lp.module_id=m.id),100) AS weight
                 FROM modules m
                 WHERE m.status = 'published' AND ($1::bool IS NULL OR m.is_featured = $1)
               AND ($3::text IS NULL OR $3=ANY(m.compatible_builds))
               AND ($4::text IS NULL OR $4=ANY(m.compatible_php))
               AND (NOT $5::boolean OR m.is_free)
               AND ($6::uuid[] IS NULL OR m.id=ANY($6))
               AND catalog_search_preset(m.compatible_builds,m.is_free,$7)
               AND ($8::uuid IS NULL OR m.category_id=$8 OR EXISTS(
                 SELECT 1 FROM module_extra_categories a WHERE a.module_id=m.id AND a.category_id=$8))
               AND ($10::text[] IS NULL OR m.compatible_builds && $10)
               AND ($11::text IS NULL OR EXISTS(
                 SELECT 1 FROM module_match_profiles p
                 WHERE p.module_id=m.id AND (p.match_slug=$11 OR p.task=$11)))
             ORDER BY position NULLS LAST, weight DESC, m.created_at DESC, m.slug LIMIT $2 OFFSET $9
             )
             SELECT m.slug, m.title, m.short_summary,
                    coalesce(LEAST(m.price_kopecks, COALESCE(td.fixed_unit_kopecks, m.price_kopecks - trunc(m.price_kopecks::numeric * td.discount_percent / 100)::bigint)), m.price_kopecks) AS price_kopecks,
                    m.cover_url, localized_art(m.id,'ru','wide') AS localized_cover, m.gallery_media, coalesce(m.description_videos,ARRAY[]::text[]) AS description_videos, m.is_demo,
                    m.compatible_builds AS builds,
                    m.compatible_php, c.name_ru AS category, m.rating_avg::float8 AS rating,
                    m.reviews_count, m.sales_count,
                    fd.slug AS chapter,
                    coalesce(u.photo_id::text,'') AS photo, CASE WHEN u.username='alfa_it' THEN 'OpenCarter' ELSE u.display_name END AS author
             FROM page JOIN modules m ON m.id=page.id JOIN users u ON u.id = m.seller_id
             JOIN categories c ON c.id = m.category_id
             LEFT JOIN LATERAL (
                 SELECT d.fixed_unit_kopecks, d.discount_percent
                 FROM module_timed_discounts d
                 WHERE d.module_id = m.id AND d.enabled AND d.active_period @> now()
                 LIMIT 1
             ) td ON true
             LEFT JOIN LATERAL (
                 SELECT d.slug
                 FROM module_docs_pages d
                 WHERE d.module_id = m.id AND d.is_published
                 ORDER BY d.sort_order, d.slug
                 LIMIT 1
             ) fd ON true
             ORDER BY page.position NULLS LAST, page.weight DESC, m.created_at DESC, m.slug",
        )
        .bind(featured)
        .bind(limit as i32)
        .bind(build)
        .bind(php)
        .bind(free_only)
        .bind(semantic)
        .bind(preset_val)
        .bind(category)
        .bind(offset)
        .bind(builds_any)
        .bind(integration_slug)
        .fetch_all(&state.db)
        .await?
    } else if terms.is_none() {
        // Non-RU listing without search query avoids catalog_search_matches().
        sqlx::query_as(
            "SELECT m.slug, coalesce(l.title,t.title,m.title) AS title, coalesce(l.summary,t.short_summary,m.short_summary) AS short_summary,
                    coalesce(LEAST(m.price_kopecks, COALESCE(td.fixed_unit_kopecks, m.price_kopecks - trunc(m.price_kopecks::numeric * td.discount_percent / 100)::bigint)), m.price_kopecks) AS price_kopecks,
                    m.cover_url, localized_art(m.id,$3,'wide') AS localized_cover, m.gallery_media, coalesce(m.description_videos,ARRAY[]::text[]) AS description_videos, m.is_demo,
                    m.compatible_builds AS builds,
                    m.compatible_php, coalesce(ct.title,c.name_ru) AS category, m.rating_avg::float8 AS rating,
                    m.reviews_count, m.sales_count,
                    fd.slug AS chapter,
                    coalesce(u.photo_id::text,'') AS photo, CASE WHEN u.username='alfa_it' THEN 'OpenCarter' ELSE u.display_name END AS author
             FROM modules m JOIN users u ON u.id = m.seller_id
             LEFT JOIN listing_policy lp ON lp.module_id=m.id
             JOIN categories c ON c.id = m.category_id
             LEFT JOIN module_translations t ON t.module_id=m.id AND t.lang=$3
             LEFT JOIN public_locale_ready l ON NOT l.on_docs AND l.path='/module/'||m.slug AND l.lang=$3
             LEFT JOIN public_locale_ready ct ON NOT ct.on_docs AND ct.path='/catalog/'||c.slug AND ct.lang=$3
             LEFT JOIN LATERAL (
                 SELECT d.fixed_unit_kopecks, d.discount_percent
                 FROM module_timed_discounts d
                 WHERE d.module_id = m.id AND d.enabled AND d.active_period @> now()
                 LIMIT 1
             ) td ON true
             LEFT JOIN LATERAL (
                 SELECT d.slug
                 FROM module_docs_pages d
                 WHERE d.module_id = m.id AND d.is_published
                 ORDER BY ($3 <> 'ru' AND EXISTS (
                     SELECT 1 FROM public_locale_ready r
                     WHERE r.on_docs AND r.path = '/' || m.slug || '/' || d.slug AND r.lang = $3
                 )) DESC, d.sort_order, d.slug
                 LIMIT 1
             ) fd ON true
             WHERE m.status = 'published' AND l.lang IS NOT NULL AND ($1::bool IS NULL OR m.is_featured = $1)
               AND ($4::text IS NULL OR $4=ANY(m.compatible_builds))
               AND ($5::text IS NULL OR $5=ANY(m.compatible_php))
               AND (NOT $6::boolean OR m.is_free)
               AND ($7::uuid[] IS NULL OR m.id=ANY($7))
               AND catalog_search_preset(m.compatible_builds,m.is_free,$8)
               AND ($9::uuid IS NULL OR m.category_id=$9 OR EXISTS(
                 SELECT 1 FROM module_extra_categories a WHERE a.module_id=m.id AND a.category_id=$9))
               AND ($11::text[] IS NULL OR m.compatible_builds && $11)
               AND ($12::text IS NULL OR EXISTS(
                 SELECT 1 FROM module_match_profiles p
                 WHERE p.module_id=m.id AND (p.match_slug=$12 OR p.task=$12)))
             ORDER BY array_position($7,m.id) NULLS LAST, coalesce(lp.weight,100) DESC, m.created_at DESC, m.slug LIMIT $2 OFFSET $10",
        )
        .bind(featured)
        .bind(limit as i32)
        .bind(locale)
        .bind(build)
        .bind(php)
        .bind(free_only)
        .bind(semantic)
        .bind(preset_val)
        .bind(category)
        .bind(offset)
        .bind(builds_any)
        .bind(integration_slug)
        .fetch_all(&state.db)
        .await?
    } else {
        sqlx::query_as(
            "SELECT m.slug, coalesce(l.title,t.title,m.title) AS title, coalesce(l.summary,t.short_summary,m.short_summary) AS short_summary,
                    coalesce(LEAST(m.price_kopecks, COALESCE(td.fixed_unit_kopecks, m.price_kopecks - trunc(m.price_kopecks::numeric * td.discount_percent / 100)::bigint)), m.price_kopecks) AS price_kopecks,
                    m.cover_url, localized_art(m.id,$4,'wide') AS localized_cover, m.gallery_media, coalesce(m.description_videos,ARRAY[]::text[]) AS description_videos, m.is_demo,
                    m.compatible_builds AS builds,
                    m.compatible_php, coalesce(ct.title,c.name_ru) AS category, m.rating_avg::float8 AS rating,
                    m.reviews_count, m.sales_count,
                    fd.slug AS chapter,
                    coalesce(u.photo_id::text,'') AS photo, CASE WHEN u.username='alfa_it' THEN 'OpenCarter' ELSE u.display_name END AS author
             FROM modules m JOIN users u ON u.id = m.seller_id
             LEFT JOIN listing_policy lp ON lp.module_id=m.id
             JOIN categories c ON c.id = m.category_id
             LEFT JOIN module_translations t ON $4<>'ru' AND t.module_id=m.id AND t.lang=$4
             LEFT JOIN public_locale_ready l ON $4<>'ru' AND NOT l.on_docs AND l.path='/module/'||m.slug AND l.lang=$4
             LEFT JOIN public_locale_ready ct ON $4<>'ru' AND NOT ct.on_docs AND ct.path='/catalog/'||c.slug AND ct.lang=$4
             LEFT JOIN LATERAL (
                 SELECT d.fixed_unit_kopecks, d.discount_percent
                 FROM module_timed_discounts d
                 WHERE d.module_id = m.id AND d.enabled AND d.active_period @> now()
                 LIMIT 1
             ) td ON true
             LEFT JOIN LATERAL (
                 SELECT d.slug
                 FROM module_docs_pages d
                 WHERE d.module_id = m.id AND d.is_published
                 ORDER BY ($4 <> 'ru' AND EXISTS (
                     SELECT 1 FROM public_locale_ready r
                     WHERE r.on_docs AND r.path = '/' || m.slug || '/' || d.slug AND r.lang = $4
                 )) DESC, d.sort_order, d.slug
                 LIMIT 1
             ) fd ON true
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
               AND ($12::text[] IS NULL OR m.compatible_builds && $12)
               AND ($13::text IS NULL OR EXISTS(
                 SELECT 1 FROM module_match_profiles p
                 WHERE p.module_id=m.id AND (p.match_slug=$13 OR p.task=$13)))
             ORDER BY hit.rank * coalesce(lp.weight,100) / 100.0 DESC NULLS LAST, array_position($8,m.id) NULLS LAST,
                coalesce(lp.weight,100) DESC, m.created_at DESC, m.slug LIMIT $3 OFFSET $11",
        )
        .bind(featured)
        .bind(terms)
        .bind(limit as i32)
        .bind(locale)
        .bind(build)
        .bind(php)
        .bind(free_only)
        .bind(semantic)
        .bind(preset_val)
        .bind(category)
        .bind(offset)
        .bind(builds_any)
        .bind(integration_slug)
        .fetch_all(&state.db)
        .await?
    };

    let ids: Vec<_> = rows.iter().flat_map(|row| {
        row.localized_cover.as_deref().or_else(|| card_cover(&row.gallery_media, row.cover_url.as_deref())).into_iter().chain(gallery_images(&row.gallery_media))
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
            for url in module.localized_cover.as_deref().or_else(|| card_cover(&module.gallery_media, module.cover_url.as_deref())).into_iter().chain(gallery_images(&module.gallery_media)) {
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
                            if previews && size <= 800_000 && (1..=15_000).contains(&duration) && animation.is_none() {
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
                if images.len()<5 && !images.iter().any(|image|image.source==source) {
                    let crop = module.gallery_media.as_array().into_iter().flatten()
                        .find(|entry| entry["type"] == "image" && entry["url"] == url)
                        .and_then(|entry| entry.get("crop")).filter(|crop| crop.is_array())
                        .map_or_else(String::new, ToString::to_string);
                    images.push(miropencart_templates::CardImage { source:source.to_owned(), srcset, crop });
                }
                if images.len() == 5 && (!previews || animation.is_some()) { break; }
            }
            let cover_url = if images.is_empty() { None } else { Some(images.remove(0)) };
            let video = gallery_videos(&module.gallery_media,&module.description_videos).into_iter().find(|v|v.in_gallery);
            if !previews { images.clear(); }
            ModuleCardView {
            docs_url: format!("{}{}", state.config.docs_origin.as_str().trim_end_matches('/'), miropencart_templates::locale::path(locale,&format!("/{}/{}",module.slug,module.chapter.as_deref().unwrap_or_default()))),
            slug: module.slug,
            title: module.title,
            summary: module.short_summary,
            photo:module.photo,author: module.author,
            cover_url,
            preview_images: images,
            video, video_mode,
            preview_animation: animation,
            is_demo: module.is_demo,
            category: module.category,
            builds_label: miropencart_templates::locale::translate(locale, &card_builds(&module.builds)).to_owned(),
            php_label: if module.compatible_php.is_empty() {
                String::new()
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
    for card in &mut cards {
        if let Some(video) = &mut card.video {
            video.thumbnail = video_poster(state, card.cover_url.as_ref().map(|f| f.source.as_str()));
        }
    }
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
    use sha2::{Digest, Sha256};
    let videos: Vec<_> = videos.collect();
    if videos.is_empty() { return Ok(()); }
    let mut keys: Vec<String> = videos.iter().map(|v| v.embed_url.clone()).collect();
    keys.sort();
    keys.dedup();
    let mut hasher = Sha256::new();
    for k in &keys {
        hasher.update(k.as_bytes());
        hasher.update(b"\0");
    }
    let digest = hasher.finalize();
    let mut hash_hex = String::with_capacity(16);
    for b in &digest[..8] {
        use std::fmt::Write as _;
        let _ = write!(&mut hash_hex, "{b:02x}");
    }
    let cache_key = format!(
        "mod:vmeta:{hash_hex}:{}:{}",
        state.cache.catalog_epoch(),
        state.cache.video_gateway_epoch()
    );
    let db = state.db.clone();
    let rows = state
        .cache
        .get_or_load::<Vec<(String, Option<String>, Option<String>, Option<f64>, Option<String>, String)>, _, _>(
            cache_key,
            |rows| (rows.len() * 320 + 64) as u32,
            move || async move {
                let rows = sqlx::query_as(
                    "SELECT DISTINCT ON(embed_url) embed_url,title,thumbnail,aspect_ratio,published_on::text,description
                     FROM module_video_metadata
                     WHERE embed_url=ANY($1) ORDER BY embed_url,refresh_at DESC",
                )
                .bind(keys)
                .fetch_all(&db)
                .await?;
                Ok(rows)
            },
        )
        .await?;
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
        .and_then(|item| item["url"].as_str()).or_else(|| cover.map(default_card_cover))
}

pub(super) fn default_card_cover(path: &str) -> &str {
    match path {
        "/static/products/indexnow.avif" => "/static/products/indexnow-catalog.avif",
        "/static/products/easychat-opencart.avif" => "/static/products/easychat-opencart-catalog.avif",
        other => other,
    }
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

    #[test]
    fn fallback_seo_helpers_compose_descriptive_titles_and_descriptions() {
        let title = fallback_search_title(
            "ЮKassa Pro",
            &["oc30".into(), "ocstore30".into()],
            "Оплата",
            false,
            "ru",
        );
        assert!(title.contains("ЮKassa Pro"));
        assert!(title.contains("модуль для"));
        assert!(title.contains("Оплата"));

        let free_title = fallback_search_title(
            "IndexNow",
            &["oc40".into(), "oc41".into()],
            "SEO",
            true,
            "ru",
        );
        assert!(free_title.contains("бесплатный модуль для"));

        let desc = fallback_search_description(
            "Приём онлайн-оплаты с чеками 54-ФЗ",
            &["oc30".into(), "ocstore30".into()],
            &["8.1".into(), "8.2".into()],
            false,
            199000,
            "ru",
        );
        assert!(desc.contains("Приём онлайн-оплаты"));
        assert!(desc.contains("1990 ₽"));
        assert!(desc.chars().count() <= 180);
    }
}

pub(super) fn social_cover(cover:Option<&str>,ready:bool)->Option<String>{
cover.and_then(|path| {
        if ready && let Some((media_id, _)) = media::image_location(path) {
            return Some(media::social_preview_url(media_id));
        }
        path.strip_prefix("/static/products/")
            .and_then(|name| name.strip_suffix(".avif"))
            .and_then(|name| {
                let social_path = format!("/static/social/{name}.avif");
                let asset = asset_url(&social_path);
                (!name.contains('/') && !name.is_empty()).then(|| asset.to_owned())
            })
    })
}


#[derive(Deserialize, Default)]
pub struct HomeShelfQuery {
    pub hub: Option<String>,
}

pub async fn home_shelf_partial(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Query(input): Query<HomeShelfQuery>,
) -> Result<Response, AppError> {
    let hub = input.hub.as_deref().unwrap_or("all").trim();
    let mut filters = CatalogQuery::default();
    let (featured_flag, active_hub) = match hub {
        "opencart-4" => {
            filters.builds_any = Some(vec!["oc40".into(), "oc41".into()]);
            (None, "opencart-4")
        }
        "ocstore-3" => {
            filters.builds_any = Some(vec!["ocstore30".into()]);
            (None, "ocstore-3")
        }
        "opencart-3" => {
            filters.builds_any = Some(vec!["oc30".into()]);
            (None, "opencart-3")
        }
        "opencart-2-3" => {
            filters.builds_any = Some(vec!["oc23".into(), "ocstore23".into(), "ocpro23".into()]);
            (None, "opencart-2-3")
        }
        "free" => {
            filters.free_only = Some(true);
            (None, "free")
        }
        _ => (Some(true), "all"),
    };
    let modules = load_module_cards(
        &state,
        featured_flag,
        None,
        6,
        if active_hub == "all" { None } else { Some(&filters) },
        &lang,
        None,
    )
    .await?;
    let mut response = HtmlTemplate(HomeShelfPartialTemplate {
        lang,
        active_hub: active_hub.to_owned(),
        modules,
    })
    .into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("public, max-age=15, stale-while-revalidate=60"),
    );
    response.headers_mut().append(
        header::VARY,
        header::HeaderValue::from_static("Accept-Language, HX-Request, Cookie"),
    );
    Ok(response)
}

#[derive(Deserialize, Default)]
pub struct HomeNewestQuery {
    pub limit: Option<i64>,
}

pub async fn home_newest_partial(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Query(input): Query<HomeNewestQuery>,
) -> Result<Response, AppError> {
    let limit = input.limit.unwrap_or(6).clamp(6, 18);
    let (featured_modules, mut newest_modules) = tokio::try_join!(
        load_module_cards(&state, Some(true), None, 6, None, &lang, None),
        load_module_cards(&state, None, None, limit + 7, None, &lang, None),
    )?;
    newest_modules.retain(|item| !featured_modules.iter().any(|f| f.slug == item.slug));
    let has_more = (newest_modules.len() as i64) > limit && limit < 18;
    newest_modules.truncate(limit as usize);
    let mut response = HtmlTemplate(NewestMorePartialTemplate {
        lang,
        modules: newest_modules,
        has_more,
        next_limit: (limit + 6).min(18),
    })
    .into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("public, max-age=15, stale-while-revalidate=60"),
    );
    response.headers_mut().append(
        header::VARY,
        header::HeaderValue::from_static("Accept-Language, HX-Request, Cookie"),
    );
    Ok(response)
}

pub async fn storefront_sse(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Response {
    let Some(permit) = state.chat_hub.acquire_slot() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let rx = state.chat_hub.subscribe_storefront();
    let current_seq = state.chat_hub.current_storefront_seq();
    let client_last_id = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok());
    let catchup = if client_last_id.is_some_and(|last| last > 0 && last < current_seq) {
        let payload = serde_json::json!({
            "type": "catalog_updated",
            "epoch": state.cache.catalog_epoch(),
        })
        .to_string();
        Some((current_seq, payload))
    } else {
        None
    };

    let stream = futures_util::stream::unfold(
        (rx, permit, catchup),
        |(mut rx, permit, mut catchup)| async move {
            if let Some((seq, payload)) = catchup.take() {
                let sse_ev = Event::default()
                    .id(seq.to_string())
                    .event("catalog_update")
                    .retry(std::time::Duration::from_secs(3))
                    .data(payload);
                return Some((
                    Ok::<Event, std::convert::Infallible>(sse_ev),
                    (rx, permit, None),
                ));
            }
            loop {
                match rx.recv().await {
                    Ok(item) => {
                        let sse_ev = Event::default()
                            .id(item.seq.to_string())
                            .event("catalog_update")
                            .retry(std::time::Duration::from_secs(3))
                            .data(item.payload.as_ref());
                        return Some((
                            Ok::<Event, std::convert::Infallible>(sse_ev),
                            (rx, permit, None),
                        ));
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
                }
            }
        },
    );
    let mut response = Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(std::time::Duration::from_secs(25)))
        .into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-cache, no-store"),
    );
    response.headers_mut().insert(
        header::HeaderName::from_static("x-accel-buffering"),
        header::HeaderValue::from_static("no"),
    );
    response
}
