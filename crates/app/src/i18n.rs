use std::fmt::Write;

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

const MARKET_INDEX: &[&str] = &["/", "/catalog", "/blog", "/news", "/authors", "/authors/apply", "/forum"];
const LEGAL: &[&str] = &[
    "/legal/offer",
    "/legal/author-offer",
    "/legal/author-tax-memo",
    "/legal/author-tariffs",
    "/legal/refund-policy",
    "/legal/privacy",
    "/contact-admin",
];
const AUTH: &[&str] = &[
    "/auth/login", "/auth/register", "/auth/forgot", "/auth/email",
    "/auth/email-login", "/auth/social-email", "/auth/email-confirm", "/account",
];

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
        || matches!(path, "/forum" | "/docs-portal" | "/seller/agreements")
        || path.strip_prefix("/forum/").is_some_and(|tail| tail.split('/').all(|part| !part.is_empty() && part.bytes().all(|b|b.is_ascii_alphanumeric() || b==b'-')) )
        || path == "/seller/modules" || path == "/seller/messages" || path == "/seller/modules/new"
        || path.strip_prefix("/seller/modules/").is_some_and(|tail| tail.trim_end_matches("/statistics").parse::<uuid::Uuid>().is_ok())
        || account_order_route(path)
        || ["/module/", "/catalog/", "/blog/", "/news/", "/forum/"].iter()
            .any(|root| path.strip_prefix(root).is_some_and(|tail| !tail.contains(['/', '.'])))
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
    if !matches!(*req.method(), Method::GET | Method::HEAD) && !(req.method()==Method::POST && !on_docs && route.starts_with("/forum/")) { return None; }
    if !localized_route(on_docs, route) && !(!on_docs && route == "/news/rss.xml") {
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
        ..Page::default()
    };
    if !on_docs && let Some((slug, anchor)) = route.strip_prefix("/module/")
        .and_then(|path| path.split_once("/reviews/"))
        && !slug.contains('/') && !anchor.contains('/')
    {
        output.canonical = absolute(&state.config.primary_origin, "ru", route);
        return Ok(output);
    }
    let email_token_page = matches!(route, "/auth/email" | "/auth/email-confirm");
    if !localized_route(on_docs, route) || email_token_page {
        output.noindex = email_token_page;
        return Ok(output);
    }
    let origin = if on_docs { &state.config.docs_origin } else { &state.config.primary_origin };
    let static_index = if on_docs { route == "/" } else { MARKET_INDEX.contains(&route) };
    let (source_lang, visible, has_source) = if static_index {
        ("ru".into(), SUPPORTED_LANGS.iter().map(|(code, _)| (*code).into()).collect::<Vec<_>>(), true)
    } else {
        let row: Option<(String, Vec<String>)> = sqlx::query_as(
            "SELECT s.source_lang, ARRAY(SELECT t.lang FROM public_locale_ready t WHERE t.on_docs=s.on_docs AND t.path=s.path)
             FROM public_locale_sources s WHERE s.on_docs=$1 AND s.path=$2",
        ).bind(on_docs).bind(route).fetch_optional(&state.db).await?;
        row.map(|(source,visible)| (source,visible,true)).unwrap_or_else(|| ("ru".into(), if AUTH.contains(&route) {
            SUPPORTED_LANGS.iter().map(|(code, _)| (*code).into()).collect()
        } else { vec![] }, false))
    };
    let available = |code: &str| code == source_lang || visible.iter().any(|lang| lang == code);
    let links: Vec<_> = SUPPORTED_LANGS.iter().filter(|(code, _)| available(code))
        .map(|&(code, label)| LanguageLink { code, label, url: absolute(origin, code, route) }).collect();

    output.languages = links.clone();
    if LEGAL.contains(&route) {
        output.languages.clear();
    }
    let dynamic_index = !static_index && (route.starts_with("/module/") || route.starts_with("/catalog/")
        || route.starts_with("/forum/") || route.starts_with("/blog/") || route.starts_with("/news/") || (on_docs && route[1..].contains('/')));
    let ready = available(&output.locale);
    if dynamic_index && has_source && !ready || LEGAL.contains(&route) && !ready {
        output.original = absolute(origin, &source_lang, route);
        output.original_language = source_lang.clone();
    }
    let clean_query = query.is_none_or(|value| value.is_empty());
    let catalog_filters = (route == "/catalog" || route.starts_with("/catalog/")) && query.is_some_and(|q|
        url::form_urlencoded::parse(q.as_bytes()).any(|(key,value)| !value.is_empty() && matches!(key.as_ref(),"q"|"preset"|"free_only"|"build"|"php")));
    output.noindex = route.starts_with("/seller/") || (dynamic_index && (!ready || !has_source)) || (AUTH.contains(&route))
        || (route == "/authors/apply" && (signed_in || !clean_query))
        || (query.is_some() && (catalog_filters || (route.starts_with("/forum") && query.is_some_and(|q|url::form_urlencoded::parse(q.as_bytes()).any(|(k,_)| k=="q"))) || on_docs && route == "/"))
        || (!ready && !static_index);
    if static_index || dynamic_index && has_source {
        let canonical_lang = if ready { &output.locale } else { &source_lang };
        output.canonical = absolute(origin, canonical_lang, route);
        if (route == "/catalog" || route.starts_with("/catalog/") || route.starts_with("/forum")) && let Some(value) = query {
            if let Some((_, number)) = url::form_urlencoded::parse(value.as_bytes()).find(|(k, _)| k == "page")
                && number.parse::<u32>().is_ok_and(|page| page > 1)
            {
                write!(output.canonical, "?page={number}").ok();
            }
        }
        if ready && clean_query && !output.noindex {
            output.default_url = absolute(origin, &source_lang, route);
            output.alternates = links;
        }
    }
    Ok(output)
}

pub async fn sitemap(state: AppState, on_docs: bool, headers: HeaderMap) -> Result<Response, AppError> {
    let (_, layout) = crate::routes::presentation::load(&state).await?;
    let origin = if on_docs { &state.config.docs_origin } else { &state.config.primary_origin };
    let rows: Vec<(String, String, Option<String>)> = sqlx::query_as(
        "SELECT path,lang,to_char(lastmod AT TIME ZONE 'UTC','YYYY-MM-DD')
         FROM public_search_pages WHERE on_docs=$1
         UNION ALL SELECT '/module/'||slug||'/reviews/'||anchor,'ru',published_on::text
         FROM public_video_reviews WHERE NOT $1 ORDER BY 1,2",
    ).bind(on_docs).fetch_all(&state.db).await?;
    let mut xml = String::from(r#"<?xml version="1.0" encoding="UTF-8"?><urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">"#);
    let static_paths = if on_docs { &["/"][..] } else { MARKET_INDEX };
    let enabled = |path: &str| layout.page(if on_docs { "docs" } else {
        path.trim_start_matches('/').split('/').next().unwrap_or("")
    });
    let mut add = |lang, route, lastmod: Option<&str>| {
        if enabled(route) && is_supported(lang) {
            let item = absolute(origin, lang, route).replace('&',"&amp;").replace('<',"&lt;").replace('>',"&gt;");
            let _ = write!(xml,"<url><loc>{item}</loc>");
            if let Some(date) = lastmod {
                let _ = write!(xml, "<lastmod>{date}</lastmod>");
            }
            xml.push_str("</url>");
        }
    };
    for &route in static_paths { for &(lang, _) in SUPPORTED_LANGS { add(lang, route, None); } }
    for (route, lang, date) in &rows { add(lang.as_str(), route.as_str(), date.as_deref()); }
    xml.push_str("</urlset>");
    Ok(crate::delivery::public_document(&headers, "application/xml; charset=utf-8", xml))
}

/// The proof lives at the market root so it covers published article paths.
pub async fn indexnow_key(axum::extract::State(state): axum::extract::State<AppState>) -> Result<String, AppError> {
    crate::services::indexnow::key(&state).await?.ok_or(AppError::NotFound)
}

pub fn robots(state: AppState, on_docs: bool) -> impl IntoResponse {
    let origin = if on_docs { &state.config.docs_origin } else { &state.config.primary_origin };
    ([(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        format!("User-agent: *\nDisallow: /admin\nDisallow: /api/\nSitemap: {origin}sitemap.xml\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;

    #[test]
    fn public_locale_prefix_keeps_query_and_excludes_write_routes() {
        let request = |method, uri| Request::builder().method(method).uri(uri).body(Body::empty()).unwrap();
        let mut localized = request(Method::GET, "/de/catalog?q=checkout");
        assert_eq!(dissect(false, &mut localized).as_deref(), Some("de"));
        assert_eq!(localized.uri(), "/catalog?q=checkout");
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
}
