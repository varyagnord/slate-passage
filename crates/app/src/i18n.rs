use std::{collections::{BTreeMap, HashMap}, fmt::Write};

use axum::{
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, Method, Uri, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use miropencart_templates::locale::{LanguageLink, Page, path};
use url::Url;

use crate::{error::AppError, state::AppState};

pub use miropencart_templates::locale::LANGUAGES as SUPPORTED_LANGS;

#[derive(Clone, Debug)]
pub struct ActiveLang(pub String);

tokio::task_local! { pub static PAGE: Page; }

pub fn is_supported(code: &str) -> bool {
    SUPPORTED_LANGS.iter().any(|(c, _)| *c == code)
}

pub fn detect_from_accept_language(header_value: &str) -> &'static str {
    let mut best = ("ru", 0.0);
    for part in header_value.split(',') {
        let mut segments = part.trim().split(';');
        let tag = segments.next().unwrap_or("").trim();
        let primary = tag.split('-').next().unwrap_or("");
        let weight = segments
            .find_map(|s| s.trim().strip_prefix("q="))
            .map_or(1.0, |q| q.parse::<f32>().unwrap_or_default());
        if weight > best.1 && weight <= 1.0
            && let Some(&(code, _)) = SUPPORTED_LANGS.iter().find(|(code, _)| code.eq_ignore_ascii_case(primary))
        {
            best = (code, weight);
        }
    }
    best.0
}

pub async fn detect_language_middleware(
    State(_): State<AppState>,
    mut req: Request,
    next: Next,
) -> Response {
    let cookie = req.headers().get(header::COOKIE).and_then(|v| v.to_str().ok())
        .and_then(|cookies| cookies.split(';').find_map(|c| c.trim().strip_prefix("lang=")))
        .filter(|lang| is_supported(lang));
    let accept = req.headers().get(header::ACCEPT_LANGUAGE).and_then(|v| v.to_str().ok());
    let resolved = cookie.unwrap_or_else(|| detect_from_accept_language(accept.unwrap_or(""))).to_owned();
    req.extensions_mut().insert(ActiveLang(resolved));
    next.run(req).await
}

const MARKET_INDEX: &[&str] = &["/", "/catalog", "/blog", "/news", "/authors", "/authors/apply", "/forum", "/exchange"];
const VIRTUAL_CATALOG_HUBS: &[&str] = &[
    "/catalog/opencart-4",
    "/catalog/ocstore-3",
    "/catalog/opencart-3",
    "/catalog/opencart-2-3",
    "/catalog/free",
];
const LEGAL: &[&str] = &[
    "/legal/offer",
    "/legal/author-offer",
    "/legal/author-tax-memo",
    "/legal/author-tariffs",
    "/legal/first-authors",
    "/legal/refund-policy",
    "/legal/privacy",
    "/contact-admin",
];
const AUTH: &[&str] = &[
    "/auth/login", "/auth/register", "/auth/forgot", "/auth/email",
    "/auth/email-login", "/auth/social-email", "/auth/email-confirm", "/account", "/favorites", "/cart",
];

pub fn is_private_noindex_route(route: &str) -> bool {
    route.starts_with("/exchange/deals/") || route.starts_with("/exchange/messages/")
        || route == "/cart" || route == "/checkout" || route.starts_with("/checkout/")
        || route == "/messages" || route.starts_with("/messages/")
        || route == "/account" || route.starts_with("/account/")
        || route == "/seller" || route.starts_with("/seller/")
        || route == "/admin" || route.starts_with("/admin/")
        || route == "/auth" || route.starts_with("/auth/")
        || route == "/chat" || route.starts_with("/chat/")
        || route == "/forum/new" || route == "/forum/preview"
}

fn account_order_route(path: &str) -> bool {
    let Some(tail) = path.strip_prefix("/account/orders/") else { return false; };
    let valid_id = |id: &str| id.parse::<uuid::Uuid>().is_ok();
    match tail.split_once('/') {
        None => valid_id(tail),
        Some((order, detail)) => valid_id(order)
            && detail.strip_prefix("documents/").is_some_and(valid_id),
    }
}

fn localized_route(on_docs: bool, path: &str) -> bool {
    if on_docs {
        return path == "/" || path.trim_start_matches('/').split('/').count() <= 2
            && !path.contains(['.', '_', '%']) && !path.starts_with("/api/");
    }
    MARKET_INDEX.contains(&path) || LEGAL.contains(&path) || AUTH.contains(&path)
        || matches!(path, "/forum" | "/docs-portal" | "/seller/agreements" | "/seller/payouts" | "/seller/payouts/npd" | "/seller/finance")
        || path.strip_prefix("/exchange/deals/").is_some_and(|id| id.parse::<uuid::Uuid>().is_ok())
        || path.strip_prefix("/exchange/tasks/").is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
        || path.strip_prefix("/forum/").is_some_and(|tail| tail.split('/').all(|part| !part.is_empty() && part.bytes().all(|b|b.is_ascii_alphanumeric() || b==b'-')) )
        || path == "/seller/modules" || path == "/seller/messages" || path == "/seller/modules/new"
        || path.strip_prefix("/seller/modules/").is_some_and(|tail| tail.trim_end_matches("/statistics").parse::<uuid::Uuid>().is_ok())
        || account_order_route(path)
        || ["/module/", "/catalog/", "/integrations/", "/authors/", "/blog/", "/news/", "/forum/"].iter()
            .any(|root| path.strip_prefix(root).is_some_and(|tail| !tail.is_empty() && !tail.contains(['/', '.'])))
}

pub fn dissect(on_docs: bool, req: &mut Request) -> Option<String> {
    let uri = req.uri();
    let request_path = uri.path();
    let segment = request_path.trim_start_matches('/').split('/').next()?;
    if segment == "ru" || !is_supported(segment) {
        return None;
    }
    let suffix = &request_path[1 + segment.len()..];
    let route = if suffix.is_empty() { "/" } else { suffix };
    let exchange_post=req.method()==Method::POST && !on_docs && (route=="/exchange/tasks"
        || route.starts_with("/exchange/deals/")
        || ["/bids", "/accept"].iter().any(|suffix| route.strip_suffix(suffix)
            .is_some_and(|p|p.starts_with("/exchange/tasks/") && localized_route(false,p))));
    let oss_post = req.method() == Method::POST && !on_docs
        && ["/oss-follow/on", "/oss-follow/off", "/oss-claim"].iter().any(|ending| {
            route.strip_suffix(ending).is_some_and(|base| {
                base.starts_with("/module/") && localized_route(false, base)
            })
        });
    if !exchange_post && !oss_post && !matches!(*req.method(), Method::GET | Method::HEAD) && !(req.method()==Method::POST && !on_docs && route.starts_with("/forum/")) { return None; }
    if !exchange_post && !oss_post && !localized_route(on_docs, route) && !(!on_docs && route == "/news/rss.xml") {
        return None;
    }
    let lang = segment.to_string();
    let target: Uri = match uri.query() {
        Some(query) => format!("{route}?{query}").parse().ok()?,
        None => route.parse().ok()?,
    };
    *req.uri_mut() = target;
    Some(lang)
}

pub fn set_preference(response: &mut Response, lang: &str, secure: bool) {
    let secure = if secure { "; Secure" } else { "" };
    if let Ok(value) = HeaderValue::from_str(&format!("lang={lang}; Path=/; Max-Age=31536000; SameSite=Lax{secure}")) {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
}

fn absolute(origin: &Url, lang: &str, route: &str) -> String {
    format!("{}{}", origin.as_str().trim_end_matches('/'), path(lang, route))
}

fn xml_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

pub async fn page(
    state: &AppState,
    on_docs: bool,
    route: &str,
    query: Option<&str>,
    lang: String,
    signed_in: bool,
) -> Result<Page, AppError> {
    let mut output = Page {
        locale: lang,
        on_docs,
        route: route.to_owned(),
        active_section: miropencart_templates::locale::section_for_route(on_docs, route).into(),
        signed_in,
        market_origin: state.config.primary_origin.as_str().trim_end_matches('/').into(),
        docs_origin: state.config.docs_origin.as_str().trim_end_matches('/').into(),
        page_number: 1,
        ..Page::default()
    };
    let private_route = !on_docs && is_private_noindex_route(route);
    if !on_docs && let Some((slug, anchor)) = route.strip_prefix("/module/")
        .and_then(|path| path.split_once("/reviews/"))
        && !slug.contains('/') && !anchor.contains('/')
    {
        output.canonical = absolute(&state.config.primary_origin, "ru", route);
        return Ok(output);
    }
    let email_token_page = matches!(route, "/auth/email" | "/auth/email-confirm");
    if !localized_route(on_docs, route) || email_token_page || private_route {
        output.noindex = email_token_page || private_route || !localized_route(on_docs, route) && is_private_noindex_route(route);
        return Ok(output);
    }
    let origin = if on_docs { &state.config.docs_origin } else { &state.config.primary_origin };
    let static_index = if on_docs { route == "/" } else { MARKET_INDEX.contains(&route) };
    let is_virtual_hub = !on_docs && VIRTUAL_CATALOG_HUBS.contains(&route);
    let is_integration_hub = !on_docs && route.starts_with("/integrations/");
    let (mut source_lang, mut visible, mut has_source) = if static_index {
        ("ru".into(), SUPPORTED_LANGS.iter().map(|(code, _)| (*code).into()).collect::<Vec<_>>(), true)
    } else {
        let cache_key = format!(
            "i18n:page:{on_docs}:{route}:{}:{}:{}",
            state.cache.locale_epoch(),
            state.cache.catalog_epoch(),
            state.cache.content_epoch()
        );
        let db = state.db.clone();
        let route_owned = route.to_owned();
        let cached = state.cache.get_or_load::<(String, Vec<String>, bool), _, _>(
            cache_key,
            |(_, langs, _)| (96 + langs.len() * 12) as u32,
            move || async move {
                let row: Option<(String, Vec<String>)> = sqlx::query_as(
                    "SELECT s.source_lang, ARRAY(SELECT t.lang FROM public_locale_ready t WHERE t.on_docs=s.on_docs AND t.path=s.path)
                     FROM public_locale_sources s WHERE s.on_docs=$1 AND s.path=$2",
                ).bind(on_docs).bind(&route_owned).fetch_optional(&db).await?;
                Ok(row.map(|(source, visible)| (source, visible, true)).unwrap_or_else(|| (
                    "ru".into(),
                    if AUTH.contains(&route_owned.as_str()) {
                        SUPPORTED_LANGS.iter().map(|(code, _)| (*code).into()).collect()
                    } else {
                        vec![]
                    },
                    false,
                )))
            },
        ).await?;
        (cached.0.clone(), cached.1.clone(), cached.2)
    };
    if !has_source && is_virtual_hub {
        source_lang = "ru".into();
        visible = SUPPORTED_LANGS.iter().map(|(code, _)| (*code).into()).collect();
        has_source = true;
    } else if !has_source && is_integration_hub {
        source_lang = "ru".into();
        visible = vec![];
        has_source = true;
    }

    let available = |code: &str| code == source_lang || visible.iter().any(|lang| lang == code);
    let paginated_route = !on_docs
        && (route == "/catalog"
            || route.starts_with("/catalog/")
            || route.starts_with("/integrations/")
            || route.starts_with("/forum"));
    let parsed_query: Vec<(String, String)> = query
        .map(|q| {
            url::form_urlencoded::parse(q.as_bytes())
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect()
        })
        .unwrap_or_default();
    let page_num = if paginated_route {
        parsed_query
            .iter()
            .find(|(k, _)| k == "page")
            .and_then(|(_, v)| v.parse::<u32>().ok())
            .filter(|&p| (1..=1000).contains(&p))
            .unwrap_or(1)
    } else {
        1
    };
    output.page_number = page_num;
    let has_non_page_query = parsed_query
        .iter()
        .any(|(k, v)| k != "page" && !v.is_empty());
    let clean_paginated = query.is_none_or(|value| value.is_empty()) || (paginated_route && !has_non_page_query);
    let page_suffix = if paginated_route && page_num > 1 && !has_non_page_query {
        format!("?page={page_num}")
    } else {
        String::new()
    };

    let links: Vec<_> = SUPPORTED_LANGS.iter().filter(|(code, _)| available(code))
        .map(|&(code, label)| LanguageLink {
            code,
            label,
            url: format!("{}{}", absolute(origin, code, route), page_suffix),
        })
        .collect();

    output.languages = links.clone();
    if LEGAL.contains(&route) {
        output.languages.clear();
    }
    let dynamic_index = !static_index
        && (route.starts_with("/module/")
            || route.starts_with("/catalog/")
            || route.starts_with("/integrations/")
            || route.starts_with("/authors/")
            || route.starts_with("/forum/")
            || route.starts_with("/exchange/tasks/")
            || route.starts_with("/blog/")
            || route.starts_with("/news/")
            || (on_docs && route[1..].contains('/')));
    let ready = available(&output.locale);
    if dynamic_index && has_source && !ready || LEGAL.contains(&route) && !ready {
        output.original = absolute(origin, &source_lang, route);
        output.original_language = source_lang.clone();
    }
    let clean_query = query.is_none_or(|value| value.is_empty());
    let catalog_filters = (route == "/catalog" || route.starts_with("/catalog/") || route.starts_with("/integrations/"))
        && parsed_query.iter().any(|(key, value)| {
            !value.is_empty() && matches!(key.as_str(), "q" | "preset" | "free_only" | "build" | "php")
        });
    output.noindex = route.starts_with("/seller/")
        || private_route
        || (dynamic_index && (!ready || !has_source))
        || AUTH.contains(&route)
        || (route == "/authors/apply" && (signed_in || !clean_query))
        || (query.is_some()
            && (catalog_filters
                || (route.starts_with("/forum") && parsed_query.iter().any(|(k, _)| k == "q"))
                || on_docs && route == "/"))
        || (!ready && !static_index);

    if static_index || (dynamic_index && has_source) || (LEGAL.contains(&route) && ready && !output.noindex) {
        let canonical_lang = if ready { &output.locale } else { &source_lang };
        let base_canonical = absolute(origin, canonical_lang, route);
        output.canonical = if !page_suffix.is_empty() {
            format!("{base_canonical}{page_suffix}")
        } else {
            base_canonical.clone()
        };
        if !output.noindex && paginated_route && !has_non_page_query && page_num > 1 {
            output.prev_url = if page_num == 2 {
                base_canonical
            } else {
                format!("{base_canonical}?page={}", page_num - 1)
            };
        }
        if ready && clean_paginated && !output.noindex && !LEGAL.contains(&route) {
            output.default_url = format!("{}{}", absolute(origin, &source_lang, route), page_suffix);
            output.alternates = links;
        }
    }
    Ok(output)
}

#[derive(Default)]
struct RouteEntries {
    lastmod: Option<String>,
    langs: Vec<(String, Option<String>)>,
}

fn build_hreflang_urlset(
    origin: &Url,
    grouped: BTreeMap<String, RouteEntries>,
    image_meta: &HashMap<String, (String, String)>,
    video_meta: &HashMap<String, Vec<(String, String, String, String)>>,
    include_extensions: bool,
) -> String {
    let mut xml = if include_extensions {
        String::from(
            r#"<?xml version="1.0" encoding="UTF-8"?><urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9" xmlns:xhtml="http://www.w3.org/1999/xhtml" xmlns:image="http://www.google.com/schemas/sitemap-image/1.1" xmlns:video="http://www.google.com/schemas/sitemap-video/1.1">"#,
        )
    } else {
        String::from(
            r#"<?xml version="1.0" encoding="UTF-8"?><urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9" xmlns:xhtml="http://www.w3.org/1999/xhtml">"#,
        )
    };
    let origin_base = origin.as_str().trim_end_matches('/');
    for (route, entries) in grouped {
        if entries.langs.is_empty() {
            continue;
        }
        let default_lang = if entries.langs.iter().any(|(l, _)| l == "ru") {
            "ru"
        } else {
            entries.langs[0].0.as_str()
        };
        let default_loc = xml_escape(&absolute(origin, default_lang, &route));
        let emit_alternates = entries.langs.len() > 1;
        for (lang, item_lastmod) in &entries.langs {
            let loc = xml_escape(&absolute(origin, lang, &route));
            let _ = write!(xml, "<url><loc>{loc}</loc>");
            if let Some(date) = item_lastmod.as_deref().or(entries.lastmod.as_deref()) {
                let _ = write!(xml, "<lastmod>{}</lastmod>", xml_escape(date));
            }
            if emit_alternates {
                for (alt_lang, _) in &entries.langs {
                    let alt_loc = xml_escape(&absolute(origin, alt_lang, &route));
                    let _ = write!(
                        xml,
                        r#"<xhtml:link rel="alternate" hreflang="{}" href="{alt_loc}"/>"#,
                        xml_escape(alt_lang)
                    );
                }
                let _ = write!(
                    xml,
                    r#"<xhtml:link rel="alternate" hreflang="x-default" href="{default_loc}"/>"#
                );
            }
            if include_extensions && route.starts_with("/module/") && !route.contains("/reviews/") {
                if let Some((cover_path, title)) = image_meta.get(&route)
                    && !cover_path.is_empty()
                {
                    let img_loc = if cover_path.starts_with("http") {
                        xml_escape(cover_path)
                    } else {
                        xml_escape(&format!("{origin_base}{cover_path}"))
                    };
                    let _ = write!(
                        xml,
                        "<image:image><image:loc>{img_loc}</image:loc><image:title>{}</image:title></image:image>",
                        xml_escape(title)
                    );
                }
                if lang == "ru"
                    && let Some(videos) = video_meta.get(&route)
                {
                    for (thumb, title, desc, embed) in videos {
                        let thumb_loc = if thumb.starts_with("http") {
                            xml_escape(thumb)
                        } else {
                            xml_escape(&format!("{origin_base}{thumb}"))
                        };
                        let _ = write!(
                            xml,
                            "<video:video><video:thumbnail_loc>{thumb_loc}</video:thumbnail_loc><video:title>{}</video:title><video:description>{}</video:description><video:player_loc>{}</video:player_loc></video:video>",
                            xml_escape(title),
                            xml_escape(if desc.trim().is_empty() { title } else { desc }),
                            xml_escape(embed)
                        );
                    }
                }
            }
            xml.push_str("</url>");
        }
    }
    xml.push_str("</urlset>");
    xml
}

pub async fn sitemap(state: AppState, on_docs: bool, headers: HeaderMap) -> Result<Response, AppError> {
    let cache_key = format!(
        "i18n:sitemap:index:{on_docs}:{}:{}:{}:{}",
        state.cache.catalog_epoch(),
        state.cache.locale_epoch(),
        state.cache.content_epoch(),
        state.cache.layout_epoch()
    );
    let st = state.clone();
    let xml = state.cache.get_or_load::<String, _, _>(
        cache_key,
        |doc| doc.len().min(u32::MAX as usize) as u32,
        move || async move {
            let (_, layout) = crate::routes::presentation::load(&st).await?;
            let origin = if on_docs { &st.config.docs_origin } else { &st.config.primary_origin };
            let base = origin.as_str().trim_end_matches('/');
            let lastmods: Option<(Option<String>, Option<String>, Option<String>, Option<String>)> = if on_docs {
                let docs_date: Option<String> = sqlx::query_scalar(
                    "SELECT to_char(max(lastmod) AT TIME ZONE 'UTC','YYYY-MM-DD') FROM public_search_pages WHERE on_docs",
                )
                .fetch_optional(&st.db)
                .await?
                .flatten();
                Some((docs_date, None, None, None))
            } else {
                let row: (Option<String>, Option<String>, Option<String>, Option<String>) = sqlx::query_as(
                    "SELECT
                        max(CASE WHEN path LIKE '/module/%' THEN to_char(lastmod AT TIME ZONE 'UTC','YYYY-MM-DD') END),
                        max(CASE WHEN path LIKE '/catalog/%' OR path LIKE '/authors/%' THEN to_char(lastmod AT TIME ZONE 'UTC','YYYY-MM-DD') END),
                        max(CASE WHEN path LIKE '/forum/%' OR path LIKE '/exchange/tasks/%' THEN to_char(lastmod AT TIME ZONE 'UTC','YYYY-MM-DD') END),
                        max(CASE WHEN path LIKE '/blog/%' OR path LIKE '/news/%' THEN to_char(lastmod AT TIME ZONE 'UTC','YYYY-MM-DD') END)
                     FROM public_search_pages WHERE NOT on_docs",
                )
                .fetch_one(&st.db)
                .await?;
                Some(row)
            };

            let mut xml = String::from(
                r#"<?xml version="1.0" encoding="UTF-8"?><sitemapindex xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">"#,
            );
            let mut push_sitemap = |slug: &str, lastmod: Option<&str>| {
                let loc = xml_escape(&format!("{base}/sitemaps/{slug}"));
                let _ = write!(xml, "<sitemap><loc>{loc}</loc>");
                if let Some(date) = lastmod {
                    let _ = write!(xml, "<lastmod>{}</lastmod>", xml_escape(date));
                }
                xml.push_str("</sitemap>");
            };
            if on_docs {
                let docs_date = lastmods.as_ref().and_then(|r| r.0.as_deref());
                push_sitemap("docs-index.xml", docs_date);
                push_sitemap("docs-pages.xml", docs_date);
            } else {
                let (mod_d, hub_d, forum_d, ed_d) = lastmods.unwrap_or_default();
                push_sitemap("static.xml", None);
                if layout.page("module") {
                    push_sitemap("modules.xml", mod_d.as_deref());
                }
                if layout.page("authors") || layout.page("catalog") {
                    push_sitemap("authors-hubs.xml", hub_d.as_deref());
                }
                if layout.page("forum") || layout.page("exchange") {
                    push_sitemap("forum.xml", forum_d.as_deref());
                }
                if layout.page("blog") || layout.page("news") {
                    push_sitemap("editorial.xml", ed_d.as_deref());
                }
            }
            xml.push_str("</sitemapindex>");
            Ok(xml)
        },
    ).await?;
    Ok(crate::delivery::public_document(&headers, "application/xml; charset=utf-8", (*xml).clone()))
}

pub async fn sitemap_section(
    state: AppState,
    on_docs: bool,
    section: String,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let valid = if on_docs {
        matches!(section.as_str(), "docs-index.xml" | "docs-pages.xml")
    } else {
        matches!(
            section.as_str(),
            "static.xml" | "modules.xml" | "authors-hubs.xml" | "forum.xml" | "editorial.xml"
        )
    };
    if !valid {
        return Err(AppError::NotFound);
    }
    let cache_key = format!(
        "i18n:sitemap:part:{on_docs}:{section}:{}:{}:{}:{}",
        state.cache.catalog_epoch(),
        state.cache.locale_epoch(),
        state.cache.content_epoch(),
        state.cache.layout_epoch()
    );
    let st = state.clone();
    let sec = section.clone();
    let xml = state.cache.get_or_load::<String, _, _>(
        cache_key,
        |doc| doc.len().min(u32::MAX as usize) as u32,
        move || async move {
            let (_, layout) = crate::routes::presentation::load(&st).await?;
            let origin = if on_docs { &st.config.docs_origin } else { &st.config.primary_origin };
            let enabled = |route: &str| {
                layout.page(if on_docs {
                    "docs"
                } else {
                    match route.trim_start_matches('/').split('/').next().unwrap_or("") {
                        "integrations" => "catalog",
                        "contact-admin" => "",
                        other => other,
                    }
                })
            };
            let mut grouped: BTreeMap<String, RouteEntries> = BTreeMap::new();
            let mut image_meta: HashMap<String, (String, String)> = HashMap::new();
            let mut video_meta: HashMap<String, Vec<(String, String, String, String)>> = HashMap::new();
            let mut add = |route: String, lang: String, lastmod: Option<String>| {
                if !enabled(&route) || !is_supported(&lang) {
                    return;
                }
                let entry = grouped.entry(route).or_default();
                if entry.lastmod.is_none() {
                    entry.lastmod = lastmod.clone();
                }
                if !entry.langs.iter().any(|(l, _)| l == &lang) {
                    entry.langs.push((lang, lastmod));
                }
            };

            match (on_docs, sec.as_str()) {
                (true, "docs-index.xml") => {
                    for &(lang, _) in SUPPORTED_LANGS {
                        add("/".into(), lang.into(), None);
                    }
                }
                (true, "docs-pages.xml") => {
                    let rows: Vec<(String, String, Option<String>)> = sqlx::query_as(
                        "SELECT path, lang, to_char(lastmod AT TIME ZONE 'UTC','YYYY-MM-DD')
                         FROM public_search_pages WHERE on_docs ORDER BY path, lang",
                    )
                    .fetch_all(&st.db)
                    .await?;
                    for (route, lang, lastmod) in rows {
                        add(route, lang, lastmod);
                    }
                }
                (false, "static.xml") => {
                    for &route in MARKET_INDEX {
                        for &(lang, _) in SUPPORTED_LANGS {
                            add(route.into(), lang.into(), None);
                        }
                    }
                    add("/contact-admin".into(), "ru".into(), None);
                }
                (false, "modules.xml") => {
                    let rows: Vec<(String, String, Option<String>)> = sqlx::query_as(
                        "SELECT path, lang, to_char(lastmod AT TIME ZONE 'UTC','YYYY-MM-DD')
                         FROM public_search_pages WHERE NOT on_docs AND path LIKE '/module/%'
                         UNION ALL
                         SELECT '/module/'||slug||'/reviews/'||anchor, 'ru', published_on::text
                         FROM public_video_reviews
                         ORDER BY 1, 2",
                    )
                    .fetch_all(&st.db)
                    .await?;
                    for (route, lang, lastmod) in rows {
                        add(route, lang, lastmod);
                    }
                    let covers: Vec<(String, String, String)> = sqlx::query_as(
                        "SELECT '/module/'||m.slug,
                                COALESCE(
                                    CASE WHEN mi.social_preview_ready
                                         THEN '/media/images/'||mi.id::text||'-social.avif' END,
                                    m.cover_url
                                ),
                                m.title
                         FROM modules m
                         LEFT JOIN media_images mi
                           ON m.cover_url='/media/images/'||mi.id::text||'.'||mi.extension
                         WHERE NOT m.is_demo AND (m.status='published' OR (m.status='archived' AND m.public_archive))",
                    )
                    .fetch_all(&st.db)
                    .await?;
                    for (route, cover, title) in covers {
                        image_meta.insert(route, (cover, title));
                    }
                    let videos: Vec<(String, String, String, String, String)> = sqlx::query_as(
                        "SELECT '/module/'||slug, thumbnail, title, description, embed_url
                         FROM public_video_reviews ORDER BY slug, published_on DESC",
                    )
                    .fetch_all(&st.db)
                    .await?;
                    for (route, thumb, title, desc, embed) in videos {
                        video_meta.entry(route).or_default().push((thumb, title, desc, embed));
                    }
                }
                (false, "authors-hubs.xml") => {
                    let rows: Vec<(String, String, Option<String>)> = sqlx::query_as(
                        "SELECT path, lang, to_char(lastmod AT TIME ZONE 'UTC','YYYY-MM-DD')
                         FROM public_search_pages
                         WHERE NOT on_docs AND (path LIKE '/catalog/%' OR path LIKE '/authors/%')
                         ORDER BY path, lang",
                    )
                    .fetch_all(&st.db)
                    .await?;
                    for (route, lang, lastmod) in rows {
                        add(route, lang, lastmod);
                    }
                    let active_hubs: Vec<(String, Option<String>)> = sqlx::query_as(
                        "SELECT hub.path, to_char(max(greatest(m.updated_at, m.created_at)) AT TIME ZONE 'UTC','YYYY-MM-DD')
                         FROM (VALUES
                           ('/catalog/opencart-4', 'opencart4'),
                           ('/catalog/ocstore-3', 'ocstore3'),
                           ('/catalog/opencart-3', 'opencart3'),
                           ('/catalog/opencart-2-3', 'opencart23'),
                           ('/catalog/free', 'free')
                         ) AS hub(path, key)
                         JOIN modules m ON m.status='published' AND NOT m.is_demo AND (
                           (hub.key='free' AND m.is_free)
                           OR (hub.key='opencart4' AND m.compatible_builds && ARRAY['oc40','oc41'])
                           OR (hub.key='ocstore3' AND 'ocstore30' = ANY(m.compatible_builds))
                           OR (hub.key='opencart3' AND 'oc30' = ANY(m.compatible_builds))
                           OR (hub.key='opencart23' AND m.compatible_builds && ARRAY['oc23','ocstore23','ocpro23'])
                         )
                         WHERE NOT EXISTS (SELECT 1 FROM categories c WHERE c.published AND '/catalog/'||c.slug = hub.path)
                         GROUP BY hub.path",
                    )
                    .fetch_all(&st.db)
                    .await?;
                    for (hub_path, lastmod) in active_hubs {
                        for &(lang, _) in SUPPORTED_LANGS {
                            add(hub_path.clone(), lang.into(), lastmod.clone());
                        }
                    }
                    let integrations: Vec<(String, Option<String>)> = sqlx::query_as(
                        "SELECT '/integrations/'||seo_transliterate_slug(p.integration, p.task),
                                to_char(max(greatest(m.updated_at, m.created_at)) AT TIME ZONE 'UTC','YYYY-MM-DD')
                         FROM module_match_profiles p
                         JOIN modules m ON m.id=p.module_id AND m.status='published' AND NOT m.is_demo
                         GROUP BY 1
                         ORDER BY 1",
                    )
                    .fetch_all(&st.db)
                    .await?;
                    for (int_path, lastmod) in integrations {
                        add(int_path, "ru".into(), lastmod);
                    }
                }
                (false, "forum.xml") => {
                    let rows: Vec<(String, String, Option<String>)> = sqlx::query_as(
                        "SELECT path, lang, to_char(lastmod AT TIME ZONE 'UTC','YYYY-MM-DD')
                         FROM public_search_pages WHERE NOT on_docs AND (path LIKE '/forum/%' OR path LIKE '/exchange/tasks/%')
                         ORDER BY path, lang",
                    )
                    .fetch_all(&st.db)
                    .await?;
                    for (route, lang, lastmod) in rows {
                        add(route, lang, lastmod);
                    }
                }
                (false, "editorial.xml") => {
                    let rows: Vec<(String, String, Option<String>)> = sqlx::query_as(
                        "SELECT path, lang, to_char(lastmod AT TIME ZONE 'UTC','YYYY-MM-DD')
                         FROM public_search_pages
                         WHERE NOT on_docs AND (path LIKE '/blog/%' OR path LIKE '/news/%')
                         ORDER BY path, lang",
                    )
                    .fetch_all(&st.db)
                    .await?;
                    for (route, lang, lastmod) in rows {
                        add(route, lang, lastmod);
                    }
                }
                _ => {}
            }

            Ok(build_hreflang_urlset(
                origin,
                grouped,
                &image_meta,
                &video_meta,
                !on_docs && sec == "modules.xml",
            ))
        },
    )
    .await?;
    Ok(crate::delivery::public_document(
        &headers,
        "application/xml; charset=utf-8",
        (*xml).clone(),
    ))
}

pub async fn llms_txt(state: AppState, on_docs: bool, headers: HeaderMap) -> Result<Response, AppError> {
    let cache_key = format!(
        "i18n:llms:{on_docs}:{}:{}:{}",
        state.cache.catalog_epoch(),
        state.cache.content_epoch(),
        state.cache.layout_epoch()
    );
    let st = state.clone();
    let doc = state
        .cache
        .get_or_load::<String, _, _>(
            cache_key,
            |text| text.len().min(u32::MAX as usize) as u32,
            move || async move {
                let primary = st.config.primary_origin.as_str().trim_end_matches('/');
                let docs = st.config.docs_origin.as_str().trim_end_matches('/');
                let mut out = String::new();
                if on_docs {
                    let _ = writeln!(out, "# Документация Мир OpenCart");
                    let _ = writeln!(
                        out,
                        "\n> Официальные руководства по установке, настройке и интеграции расширений OpenCart и ocStore.\n"
                    );
                    let _ = writeln!(out, "- Маркетплейс: {primary}/");
                    let _ = writeln!(out, "- Карта документации: {docs}/sitemap.xml\n");
                    let _ = writeln!(out, "## Документированные модули\n");
                    let docs_rows: Vec<(String, String, String)> = sqlx::query_as(
                        "SELECT m.slug, m.title, first_docs_chapter(m.id, m.slug, 'ru')
                         FROM modules m
                         WHERE NOT m.is_demo AND (m.status='published' OR (m.status='archived' AND m.public_archive))
                           AND EXISTS (SELECT 1 FROM module_docs_pages d WHERE d.module_id=m.id AND d.is_published)
                         ORDER BY m.sales_count DESC, m.title
                         LIMIT 50",
                    )
                    .fetch_all(&st.db)
                    .await?;
                    for (slug, title, chapter) in docs_rows {
                        let _ = writeln!(out, "- [{title}]({docs}/{slug}/{chapter})");
                    }
                } else {
                    let _ = writeln!(out, "# Мир OpenCart");
                    let _ = writeln!(
                        out,
                        "\n> Российский маркетплейс модулей, платёжных и логистических интеграций и шаблонов для OpenCart 2.3 / 3.x / 4.x и ocStore 3.x.\n"
                    );
                    let _ = writeln!(out, "## Основные разделы\n");
                    let _ = writeln!(out, "- [Каталог модулей]({primary}/catalog)");
                    let _ = writeln!(out, "- [Модули для OpenCart 4]({primary}/catalog/opencart-4)");
                    let _ = writeln!(out, "- [Модули для ocStore 3]({primary}/catalog/ocstore-3)");
                    let _ = writeln!(out, "- [Модули для OpenCart 3]({primary}/catalog/opencart-3)");
                    let _ = writeln!(out, "- [Модули для OpenCart 2.3]({primary}/catalog/opencart-2-3)");
                    let _ = writeln!(out, "- [Бесплатные модули OpenCart]({primary}/catalog/free)");
                    let _ = writeln!(out, "- [Авторы и студии]({primary}/authors)");
                    let _ = writeln!(out, "- [Блог и гайды]({primary}/blog)");
                    let _ = writeln!(out, "- [Форум сообщества]({primary}/forum)");
                    let _ = writeln!(out, "- [Документация]({docs}/)");
                    let _ = writeln!(out, "- [Sitemap]({primary}/sitemap.xml)\n");

                    let categories: Vec<(String, String, String)> = sqlx::query_as(
                        "SELECT c.slug, c.name_ru, c.description
                         FROM categories c
                         WHERE c.published
                         ORDER BY c.sort_order, c.id",
                    )
                    .fetch_all(&st.db)
                    .await?;
                    if !categories.is_empty() {
                        let _ = writeln!(out, "## Категории каталога\n");
                        for (slug, name, desc) in categories {
                            if desc.trim().is_empty() {
                                let _ = writeln!(out, "- [{name}]({primary}/catalog/{slug})");
                            } else {
                                let _ = writeln!(out, "- [{name}]({primary}/catalog/{slug}): {desc}");
                            }
                        }
                        out.push('\n');
                    }

                    let modules: Vec<(String, String, String, bool, i64)> = sqlx::query_as(
                        "SELECT m.slug, m.title, m.short_summary, m.is_free, module_public_unit_price(m.id, m.price_kopecks)
                         FROM modules m
                         WHERE m.status='published' AND NOT m.is_demo
                         ORDER BY m.is_featured DESC, m.sales_count DESC, m.rating_avg DESC
                         LIMIT 30",
                    )
                    .fetch_all(&st.db)
                    .await?;
                    if !modules.is_empty() {
                        let _ = writeln!(out, "## Популярные модули\n");
                        for (slug, title, summary, is_free, price_kopecks) in modules {
                            let price = if is_free || price_kopecks <= 0 {
                                "бесплатно".to_owned()
                            } else {
                                format!("{} ₽", price_kopecks / 100)
                            };
                            let _ = writeln!(out, "- [{title}]({primary}/module/{slug}) ({price}) — {summary}");
                        }
                        out.push('\n');
                    }

                    let posts: Vec<(String, String)> = sqlx::query_as(
                        "SELECT p.slug, t.title
                         FROM blog_posts p
                         JOIN blog_post_translations t ON t.post_id=p.id AND t.lang=p.source_lang
                         WHERE p.is_published AND p.published_at<=now()
                         ORDER BY p.published_at DESC
                         LIMIT 12",
                    )
                    .fetch_all(&st.db)
                    .await?;
                    if !posts.is_empty() {
                        let _ = writeln!(out, "## Статьи блога\n");
                        for (slug, title) in posts {
                            let _ = writeln!(out, "- [{title}]({primary}/blog/{slug})");
                        }
                    }
                }
                Ok(out)
            },
        )
        .await?;
    Ok(crate::delivery::public_document(
        &headers,
        "text/plain; charset=utf-8",
        (*doc).clone(),
    ))
}

/// The proof lives at the market root so it covers published article paths.
pub async fn indexnow_key(axum::extract::State(state): axum::extract::State<AppState>) -> Result<String, AppError> {
    crate::services::indexnow::key(&state).await?.ok_or(AppError::NotFound)
}

pub fn robots(state: AppState, on_docs: bool) -> impl IntoResponse {
    let origin = if on_docs { &state.config.docs_origin } else { &state.config.primary_origin };
    let base = origin.as_str().trim_end_matches('/');
    let body = if on_docs {
        format!(
            "User-agent: *\n\
             Disallow: /api/\n\
             Disallow: /*?q=\n\
             Disallow: /*/_assistant/\n\n\
             User-agent: Yandex\n\
             Disallow: /api/\n\
             Disallow: /*/_assistant/\n\
             Clean-param: utm_source&utm_medium&utm_campaign&utm_content&utm_term&yclid&erid&ref&from&build&preset /\n\n\
             Sitemap: {base}/sitemap.xml\n"
        )
    } else {
        format!(
            "User-agent: *\n\
             Disallow: /admin\n\
             Disallow: /api/\n\
             Disallow: /auth/\n\
             Disallow: /account\n\
             Disallow: /seller\n\
             Disallow: /checkout\n\
             Disallow: /messages\n\
             Disallow: /chat/\n\
             Disallow: /forum/new\n\
             Disallow: /forum/preview\n\
             Disallow: /*?q=\n\
             Disallow: /*?*&q=\n\n\
             User-agent: Yandex\n\
             Disallow: /admin\n\
             Disallow: /api/\n\
             Disallow: /auth/\n\
             Disallow: /account\n\
             Disallow: /seller\n\
             Disallow: /checkout\n\
             Disallow: /messages\n\
             Disallow: /chat/\n\
             Disallow: /forum/new\n\
             Disallow: /forum/preview\n\
             Clean-param: utm_source&utm_medium&utm_campaign&utm_content&utm_term&yclid&erid&ref&from&fbclid&gclid&_openstat /\n\
             Clean-param: build&php&preset&free_only /catalog\n\n\
             Sitemap: {base}/sitemap.xml\n"
        )
    };
    ([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;

    #[test]
    fn only_public_oss_actions_accept_localized_posts() {
        for lang in ["az","be","de","en","es","fr","hy","ka","kk","uk","uz","ro","sr"] {
            for suffix in ["oss-claim","oss-follow/on","oss-follow/off","oss-follow/delete","admin","other/oss-claim"] {
                let uri = format!("/{lang}/module/test/{suffix}");
                let mut req=Request::builder().method(Method::POST).uri(&uri).body(Body::empty()).unwrap();
                assert!(dissect(true,&mut req).is_none());
                if matches!(suffix,"oss-claim"|"oss-follow/on"|"oss-follow/off") {
                    assert_eq!(dissect(false,&mut req).as_deref(),Some(lang));
                    assert_eq!(req.uri().path(),format!("/module/test/{suffix}"));
                } else {
                    assert!(dissect(false,&mut req).is_none());
                }
            }
        }
    }

    #[test]
    fn public_locale_prefix_keeps_query_and_excludes_write_routes() {
        let request = |method, uri| Request::builder().method(method).uri(uri).body(Body::empty()).unwrap();
        let mut localized = request(Method::GET, "/de/catalog?q=checkout");
        assert_eq!(dissect(false, &mut localized).as_deref(), Some("de"));
        assert_eq!(localized.uri(), "/catalog?q=checkout");
        let mut author = request(Method::GET, "/en/authors/opencarter");
        assert_eq!(dissect(false, &mut author).as_deref(), Some("en"));
        assert_eq!(author.uri(), "/authors/opencarter");
        let mut integration = request(Method::GET, "/en/integrations/yookassa");
        assert_eq!(dissect(false, &mut integration).as_deref(), Some("en"));
        assert_eq!(integration.uri(), "/integrations/yookassa");
        for (on_docs, method, uri) in [
            (false, Method::GET, "/de/admin/payments"),
            (false, Method::GET, "/en/static/file.js"),
            (false, Method::POST, "/fr/auth/login"),
            (true, Method::POST, "/en/test/_assistant/ask"),
            (true, Method::GET, "/en/robots.txt"),
        ] {
            let mut request = request(method, uri);
            assert!(dissect(on_docs, &mut request).is_none());
            assert_eq!(request.uri(), uri);
        }
        assert_eq!(detect_from_accept_language("en;q=0, uk;q=0.8, ka;q=0.7"), "uk");
    }

    #[test]
    fn private_noindex_routes_match_expected_paths() {
        for p in [
            "/checkout/mod-1",
            "/messages/module/123",
            "/account",
            "/account/orders/abc",
            "/seller/modules",
            "/admin",
            "/auth/login",
            "/chat/window",
            "/forum/new",
            "/forum/preview",
        ] {
            assert!(is_private_noindex_route(p), "{p}");
        }
        for p in ["/", "/catalog", "/module/mod-1", "/contact-admin", "/authors/opencarter"] {
            assert!(!is_private_noindex_route(p), "{p}");
        }
    }
}
