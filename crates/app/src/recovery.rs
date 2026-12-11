use crate::{error::AppError, i18n, state::AppState};
use askama::Template;
use axum::{
    body::Body,
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header, uri::Authority},
    middleware::Next,
    response::{Html, IntoResponse, Redirect, Response},
};
use miropencart_templates::{
    locale::{path, translate},
    recovery::{Link, Recovery},
};

#[derive(Clone, Default)]
pub struct Nearby(pub Vec<Link>);

#[derive(Clone)]
pub struct RecoveryForm;

/// Resolve a recorded public move against today's visibility. A moderation
/// decision must never become a redirect revealing a private module.
pub async fn historical(
    state: &AppState,
    docs: bool,
    old: &str,
    lang: &str,
) -> Result<Response, AppError> {
    let editorial = !docs && (old.starts_with("/news/") || old.starts_with("/blog/"));
    let hit: Option<(bool, Option<String>)> = if editorial {
        sqlx::query_as(
            "SELECT h.blog_id IS NULL AND h.news_id IS NULL, CASE
            WHEN b.is_published AND b.published_at<=now() THEN '/blog/'||b.slug
            WHEN n.published_at<=now() THEN '/news/'||n.slug END
            FROM editorial_route_history h LEFT JOIN blog_posts b ON b.id=h.blog_id
            LEFT JOIN site_news n ON n.id=h.news_id WHERE h.path=$1",
        )
        .bind(old)
        .fetch_optional(&state.db)
        .await?
    } else {
        sqlx::query_as(
        "SELECT h.module_id IS NULL OR (h.on_docs AND strpos(substr(h.path,2),'/')>0 AND h.chapter_id IS NULL),
           CASE WHEN (m.status='published' OR (m.status='archived' AND m.public_archive)) AND NOT m.is_demo
             THEN CASE WHEN NOT h.on_docs THEN '/module/'||m.slug WHEN d.is_published THEN '/'||m.slug||'/'||d.slug
                 WHEN strpos(substr(h.path,2),'/')=0 THEN '/'||m.slug END END
         FROM catalog_route_history h LEFT JOIN modules m ON m.id=h.module_id
         LEFT JOIN module_docs_pages d ON d.id=h.chapter_id WHERE h.on_docs=$1 AND h.path=$2"
    ).bind(docs).bind(old).fetch_optional(&state.db).await?
    };
    match hit {
        Some((true, _)) => Ok(StatusCode::GONE.into_response()),
        Some((_, Some(target)))
            if old != target
                && !target.starts_with("//")
                && !target.contains(['\\', '#', '?', '%']) =>
        {
            Ok(Redirect::permanent(&path(lang, &target)).into_response())
        }
        _ => Err(AppError::NotFound),
    }
}

fn navigation(method: &Method, route: &str, headers: &HeaderMap) -> bool {
    let financial_form = *method == Method::POST
        && (route.starts_with("/checkout/") || route.starts_with("/account/orders/"))
        && headers.get(header::CONTENT_TYPE).is_some_and(|v| {
            v.to_str()
                .is_ok_and(|v| v.starts_with("application/x-www-form-urlencoded"))
        });
    if !financial_form && !matches!(*method, Method::GET | Method::HEAD) {
        return false;
    }
    if route.split('/').any(|p| {
        matches!(
            p,
            "api"
                | "webhooks"
                | "static"
                | "media"
                | "readyz"
                | "download"
                | "documents"
                | "callback"
                | "events"
                | "ws"
                | "stream"
                | "chat"
                | "_assistant"
        ) || p.starts_with('.')
            || p.rsplit_once('.').is_some_and(|(_, ext)| {
                matches!(
                    ext,
                    "xml"
                        | "json"
                        | "js"
                        | "css"
                        | "txt"
                        | "png"
                        | "ico"
                        | "jpg"
                        | "avif"
                        | "svg"
                        | "webp"
                        | "zip"
                )
            })
    }) {
        return false;
    }
    if let Some(dest) = headers.get("sec-fetch-dest")
        && dest != "document"
        && dest != "iframe"
        && !headers.contains_key("hx-request")
    {
        return false;
    }
    headers.get(header::ACCEPT).is_none_or(|v| {
        v.to_str().is_ok_and(|v| {
            v.split(',')
                .filter_map(|s| s.split(';').next())
                .any(|s| matches!(s.trim(), "text/html" | "application/xhtml+xml" | "*/*"))
        })
    })
}

pub async fn browser(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let raw = req.uri().path();
    if !navigation(req.method(), raw, req.headers()) {
        return next.run(req).await;
    }
    let lang = raw
        .split('/')
        .nth(1)
        .filter(|l| i18n::is_supported(l))
        .unwrap_or("ru")
        .to_owned();
    let route = if lang != "ru" {
        raw.get(lang.len() + 1..).unwrap_or(raw)
    } else {
        raw
    };
    let section = route.split('/').nth(1).unwrap_or("").to_owned();
    let docs = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<Authority>().ok())
        .is_some_and(|host| {
            state
                .config
                .docs_origin
                .host_str()
                .is_some_and(|d| d.eq_ignore_ascii_case(host.host()))
        });
    let hx = req.headers().get("hx-request").is_some_and(|v| v == "true");
    let request_id=req.extensions().get::<crate::monitor::RequestId>().map(|r|r.0);
    let head = req.method() == Method::HEAD;
    let write = req.method() == Method::POST;
    let mut res = next.run(req).await;
    let status = res.status();
    if res.extensions().get::<RecoveryForm>().is_some() || write && !status.is_server_error() {
        return res;
    }
    if !(matches!(status.as_u16(), 401 | 403 | 404 | 410 | 429) || status.is_server_error()) {
        return res;
    }
    if res.headers().get(header::CONTENT_TYPE).is_some_and(|v| {
        v.to_str()
            .is_ok_and(|v| !v.starts_with("text/html") && !v.starts_with("text/plain"))
    }) {
        return res;
    }
    let finance = matches!(section.as_str(), "checkout" | "account") && status.is_server_error();
    let tr = |s: &'static str| translate(&lang, s);
    let (title, mut message) = match status.as_u16() {
        401 | 403 => ("Доступ ограничен", "Проверьте, в тот ли аккаунт вы вошли."),
        410 => (
            "Страница снята с публикации навсегда",
            "Сова проверила архив. По этому адресу страницы больше не будет.",
        ),
        429 => (
            "Нужна небольшая пауза",
            "Попробуйте открыть страницу чуть позже.",
        ),
        404 => (
            "Страница потерялась",
            "Планетка сверила адрес. Здесь пусто. Попробуем поискать по названию?",
        ),
        _ => (
            "Страница временно недоступна",
            "Попробуйте открыть страницу чуть позже.",
        ),
    };
    let (home, label) = if finance {
        message = "Если вы уже оплатили заказ, проверьте его статус перед новой оплатой.";
        ("/account", "Проверить заказ в кабинете")
    } else if status == StatusCode::UNAUTHORIZED && !docs && section != "admin" {
        ("/auth/login", "Войти")
    } else if docs {
        ("/", "Документация")
    } else if section == "forum" {
        ("/forum", "Форум")
    } else {
        ("/catalog", "Каталог")
    };
    let mut links = res
        .extensions_mut()
        .remove::<Nearby>()
        .unwrap_or_default()
        .0;
    let primary = if links.is_empty() {
        Link {
            url: path(&lang, home),
            label: tr(label).into(),
        }
    } else {
        links.remove(0)
    };
    let search = if matches!(status.as_u16(), 404 | 410) {
        path(&lang, home)
    } else {
        String::new()
    };
    let art = if status.is_server_error() {
        "/static/brand/release.avif"
    } else {
        "/static/brand/lost-found.avif"
    };
    let view = Recovery {
        support_label:tr("Код обращения"),
        code:request_id.filter(|_|status.is_server_error()).map_or_else(String::new,|id|id.simple().to_string()[..12].into()),
        lang: &lang,
        fragment: hx,
        status: status.as_u16(),
        bureau: tr("Бюро находок"),
        title: tr(title),
        message: tr(message),
        primary,
        links,
        search,
        context:if docs{"docs"}else if section=="forum"{"forum"}else{"catalog"},
        market:state.config.primary_origin.as_str(),prefix:path(&lang,"/").trim_end_matches('/').into(),
        docs_index:format!("{}{}",state.config.docs_origin.as_str().trim_end_matches('/'),path(&lang,"/")),
        search_label: tr("Искать"),
        art,
    };
    let Ok(body) = view.render() else {
        return res;
    };
    let headers = res.headers_mut();
    for h in [
        header::CONTENT_LENGTH,
        header::CONTENT_ENCODING,
        header::ETAG,
        header::LAST_MODIFIED,
    ] {
        headers.remove(h);
    }
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    headers.insert("x-robots-tag", HeaderValue::from_static("noindex"));
    headers.insert(
        header::CONTENT_LANGUAGE,
        HeaderValue::from_str(&lang).expect("supported language"),
    );
    headers.append(
        header::VARY,
        HeaderValue::from_static("Accept, Sec-Fetch-Dest"),
    );
    crate::delivery::vary_hx_request(&mut res);
    *res.body_mut() = if head {
        Body::empty()
    } else {
        Html(body).into_response().into_body()
    };
    res
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn navigation_keeps_server_contracts() {
        let mut h = HeaderMap::new();
        h.insert(header::ACCEPT, HeaderValue::from_static("text/html"));
        assert!(navigation(&Method::HEAD, "/old-guide.html", &h));
        for route in [
            "/readyz",
            "/de/api/missing",
            "/news/rss.xml",
            "/module/m/download/123",
            "/auth/vk/callback",
            "/static/file",
        ] {
            assert!(!navigation(&Method::GET, route, &h));
        }
        h.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/x-www-form-urlencoded"),
        );
        assert!(navigation(&Method::POST, "/checkout/example", &h));
        assert!(!navigation(
            &Method::POST,
            "/webhooks/cloudpayments/pay",
            &h
        ));
        h.insert(header::ACCEPT, HeaderValue::from_static("application/json"));
        assert!(!navigation(&Method::GET, "/not-here", &h));
    }
}
