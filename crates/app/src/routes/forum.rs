pub mod admin;
fn id_slug(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 96
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}
pub(super) fn return_path(v: &str) -> Option<String> {
    let parts: Vec<_> = v.split('.').collect();
    match parts.as_slice() {
        ["new"] => Some("/forum/new".into()),
        ["new", cat] if id_slug(cat) => Some(format!("/forum/new?category={cat}")),
        ["reply", cat, slug] if id_slug(cat) && id_slug(slug) => {
            Some(format!("/forum/{cat}/{slug}#answer"))
        }
        _ => None,
    }
}

fn locale_prefix(lang:&str)->String { miropencart_templates::locale::path(lang,"") }
fn tr(text:&str,lang:&str)->String {miropencart_templates::locale::translate(lang,text).to_owned()}
async fn localized(state:&AppState,on_docs:bool,lang:&str,paths:&[String])->Result<std::collections::HashMap<String,std::collections::HashMap<String,String>>,AppError>{
    if paths.is_empty() {return Ok(Default::default())}
    let rows: Vec<(String,String,String,String)>=sqlx::query_as("SELECT path,coalesce(title,''),coalesce(summary,''),coalesce(body_html,'') FROM public_locale_ready WHERE on_docs=$1 AND lang=$2 AND path=ANY($3)")
        .bind(on_docs).bind(lang).bind(paths).fetch_all(&state.db).await?;
    Ok(rows.into_iter().map(|(key,title,summary,body)|(key,[("title".to_owned(),title),("summary".to_owned(),summary),("html".to_owned(),ammonia::clean(&body))].into_iter().filter(|(_,v)|!v.is_empty()).collect())).collect())
}


use crate::{
    error::AppError,
    i18n::ActiveLang,
    routes::{
        auth::require_same_origin,
        customer,

    },
    services::{
        chat_hub::{ForumTopicEvent, UserLiveEvent, WS_PING_INTERVAL, WS_PONG_TIMEOUT},
        dm_bridge, indexnow,
    },
    state::AppState,
};
use crate::error::HtmlTemplate;
use axum::{
    Extension, Form,
    extract::{
        Path, Query, State,
        ws::{Message as WsMessage, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, HeaderValue, StatusCode},
    response::{Html, IntoResponse, Redirect, Response},
};
use bytes::Bytes;
use serde::Deserialize;
use serde_json::json;
use std::collections::HashSet;
use tokio::sync::{OwnedSemaphorePermit, broadcast};
use uuid::Uuid;

use miropencart_templates::forum as view;

fn is_htmx(headers: &HeaderMap) -> bool {
    headers
        .get("hx-request")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v == "true")
}

fn hx_toast_response(mut resp: Response, message: &str, tone: &str) -> Response {
    crate::delivery::vary_hx_request(&mut resp);
    if let Ok(val) = HeaderValue::from_str(
        &json!({ "miro:toast": { "message": message, "tone": tone } }).to_string(),
    ) {
        resp.headers_mut().insert("hx-trigger", val);
    }
    resp
}

const PER_PAGE: i64 = 20;
const REPLIES_PER_PAGE: i64 = 25;
const EDIT_WINDOW_MINUTES: i64 = 30;
const MAX_QUOTED_CHARS: usize = 320;

#[derive(Deserialize, Default)]
pub struct Browse {
    pub q: Option<String>,
    pub page: Option<i64>,
    pub category: Option<String>,
    pub filter: Option<String>,
    pub build: Option<String>,
}

#[derive(Deserialize, Default)]
pub struct ComposeQuery {
    pub category: Option<String>,
    pub module: Option<String>,
}

#[derive(Deserialize, Default)]
pub struct SuggestQuery {
    pub q: Option<String>,
    pub module: Option<String>,
}

fn clean_filter(raw: Option<&str>) -> &'static str {
    match raw.map(str::trim).unwrap_or("all") {
        "active" => "active",
        "unanswered" => "unanswered",
        "solved" => "solved",
        "popular" => "popular",
        _ => "all",
    }
}

fn clean_build(raw: Option<&str>) -> String {
    match raw.map(str::trim).unwrap_or("") {
        "OpenCart 4.1" => "OpenCart 4.1".into(),
        "OpenCart 4.0" => "OpenCart 4.0".into(),
        "ocStore 3.0.3.7" => "ocStore 3.0.3.7".into(),
        "OpenCart 3.0" => "OpenCart 3.0".into(),
        "ocStore 2.3" => "ocStore 2.3".into(),
        _ => String::new(),
    }
}

fn clean_php(raw: Option<&str>) -> String {
    match raw.map(str::trim).unwrap_or("") {
        "PHP 8.4" | "8.4" => "PHP 8.4".into(),
        "PHP 8.3" | "8.3" => "PHP 8.3".into(),
        "PHP 8.2" | "8.2" => "PHP 8.2".into(),
        "PHP 8.1" | "8.1" => "PHP 8.1".into(),
        "PHP 7.4" | "7.4" => "PHP 7.4".into(),
        _ => String::new(),
    }
}

fn author_initial(name: &str) -> String {
    name.trim()
        .chars()
        .next()
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "?".to_owned())
}

fn strip_html_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn checked_excerpt(html:&str,requested:Option<&str>)->Result<String,AppError>{
    let normalize=|s:&str|s.split_whitespace().collect::<Vec<_>>().join(" ");
    let doc=dom_query::Document::from(html);
    let source=normalize(&doc.select("body").text());
    let q=requested.map(normalize).filter(|s|!s.is_empty()).unwrap_or_else(||source.chars().take(180).collect());
    if q.is_empty() || q.chars().count()>MAX_QUOTED_CHARS || !source.contains(&q){
        return Err(AppError::BadRequest("Выделите фрагмент исходного сообщения заново.".into()))
    }
    Ok(q)
}

#[test]
fn validate_forum_quote(){
    let body="<p>Код <b>PHP</b> &amp; SQL</p>";
    assert!(checked_excerpt(body,Some("Код PHP & SQL")).is_ok());
    assert!(checked_excerpt(body,Some("Подмена")).is_err());
    assert!(checked_excerpt(body,Some("amp;")).is_err());
}

fn make_snippet(html: &str, max_chars: usize) -> String {
    let plain = strip_html_text(html);
    let mut s: String = plain.chars().take(max_chars).collect();
    if plain.chars().count() > max_chars {
        s.push('…');
    }
    s
}

/// Извлекает уникальные @username из текста сообщения (до 8 адресатов, без email).
fn extract_mentions(text: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for word in text.split_whitespace() {
        let trimmed = word.trim_matches(|c: char| !c.is_alphanumeric() && c != '_' && c != '-' && c != '@');
        if let Some(rest) = trimmed.strip_prefix('@') {
            if !rest.is_empty()
                && rest.len() <= 32
                && !rest.contains('@')
                && rest.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            {
                let lower = rest.to_ascii_lowercase();
                if seen.insert(lower.clone()) {
                    result.push(lower);
                    if result.len() >= 8 {
                        break;
                    }
                }
            }
        }
    }
    result
}

/// Кэшируемый список категорий с количеством тем (Moka L1, ключ по `forum_epoch`).
async fn categories_cached(state: &AppState, lang: &str) -> Result<Vec<view::Category>, AppError> {
    let key = format!("forum:cats:{}:{}:{}", state.cache.forum_epoch(), state.cache.locale_epoch(), lang);
    let state_clone = state.clone();
    let lang_owned = lang.to_owned();
    let cached = state
        .cache
        .get_or_load(key, |v: &Vec<view::Category>| (v.len() * 192) as u32, move || async move {
            let rows: Vec<(String, String, String, i64, i64, i64)> = sqlx::query_as(
                "SELECT c.slug,c.title,c.description,count(t.id),
                        count(t.id) FILTER (WHERE t.has_solution),
                        count(t.id) FILTER (WHERE t.replies_count=0)
                 FROM forum_categories c
                 LEFT JOIN forum_topics t ON t.category_id=c.id AND NOT t.hidden
                 GROUP BY c.id ORDER BY c.sort_order,c.title",
            )
            .fetch_all(&state_clone.db)
            .await?;
            let paths: Vec<_> = rows.iter().map(|r| format!("/forum/{}", r.0)).collect();
            let trs = localized(&state_clone, false, &lang_owned, &paths).await?;
            Ok(rows
                .into_iter()
                .map(|(slug, title, description, count, solved, unanswered)| {
                    let t = trs.get(&format!("/forum/{slug}"));
                    view::Category {
                        title: t.and_then(|x| x.get("title")).cloned().unwrap_or(title),
                        description: t.and_then(|x| x.get("summary")).cloned().unwrap_or(description),
                        slug,
                        count, solved, unanswered,
                    }
                })
                .collect())
        })
        .await?;
    Ok((*cached).clone())
}

/// Топ помощников за последние 30 дней (Moka L1 кэш).
async fn leaderboard_cached(state: &AppState) -> Result<Vec<view::LeaderboardHelper>, AppError> {
    let key = format!("forum:leaderboard:{}", state.cache.forum_epoch());
    let db = state.db.clone();
    let cached = state
        .cache
        .get_or_load(
            key,
            |v: &Vec<view::LeaderboardHelper>| (v.len() * 160) as u32,
            move || async move {
                let rows: Vec<(String, i64, i64, bool, bool,String)> = sqlx::query_as(
                    "SELECT u.display_name,
                            COUNT(*) FILTER (WHERE p.is_solution)::bigint AS solutions,
                            COALESCE(SUM(p.votes_count), 0)::bigint AS helpful_votes,
                            u.role_code IN ('admin','superadmin'),
                            u.is_seller,coalesce(u.photo_id::text,'')
                     FROM forum_posts p
                     JOIN users u ON u.id = p.author_id
                     WHERE NOT p.hidden
                       AND NOT p.is_ai_helper
                       AND p.created_at >= now() - interval '30 days'
                     GROUP BY u.id, u.display_name, u.role_code IN ('admin','superadmin'), u.is_seller
                     ORDER BY solutions DESC, helpful_votes DESC, COUNT(*) DESC
                     LIMIT 6",
                )
                .fetch_all(&db)
                .await
                .unwrap_or_default();

                Ok(rows
                    .into_iter()
                    .map(|(name, solutions, helpful_votes, is_admin, is_seller,photo)| {
                        let role = if is_admin {
                            "Команда"
                        } else if is_seller {
                            "Автор модулей"
                        } else if solutions >= 3 {
                            "Эксперт"
                        } else {
                            "Участник"
                        };
                        view::LeaderboardHelper {
                            photo,initial: author_initial(&name),
                            name,
                            solutions,
                            helpful_votes,
                            role: role.to_owned(),
                        }
                    })
                    .collect())
            },
        )
        .await?;
    Ok((*cached).clone())
}

/// Топ-5 тем без ответа для правого сайдбара (Moka L1 кэш).
async fn unanswered_sidebar_cached(state: &AppState) -> Result<Vec<view::SidebarTopic>, AppError> {
    let key = format!("forum:unanswered_sidebar:{}", state.cache.forum_epoch());
    let db = state.db.clone();
    let cached = state
        .cache
        .get_or_load(
            key,
            |v: &Vec<view::SidebarTopic>| (v.len() * 160) as u32,
            move || async move {
                let rows: Vec<(String, String, String, String, String)> = sqlx::query_as(
                    "SELECT c.slug, t.slug, t.title, to_char(t.created_at, 'DD.MM'), t.oc_build
                     FROM forum_topics t
                     JOIN forum_categories c ON c.id = t.category_id
                     WHERE NOT t.hidden AND t.replies_count = 0
                     ORDER BY t.created_at DESC, t.id DESC
                     LIMIT 5",
                )
                .fetch_all(&db)
                .await
                .unwrap_or_default();

                Ok(rows
                    .into_iter()
                    .map(|(cat, slug, title, date, oc_build)| view::SidebarTopic {
                        path: format!("/forum/{cat}/{slug}"),
                        title,
                        date,
                        oc_build,
                    })
                    .collect())
            },
        )
        .await?;
    Ok((*cached).clone())
}

/// Счётчики ленты (всего, решённых, без ответа) в Moka L1 кэше.
/// Похожие и решённые темы из графа `forum_topic_relations` (глубина до 2 переходов + Moka L1 кэш).
async fn related_topics_cached(state: &AppState, topic_id: Uuid) -> Result<Vec<view::RelatedTopic>, AppError> {
    let key = format!("forum:related2:{}:{}", state.cache.forum_epoch(), topic_id);
    let db = state.db.clone();
    let cached = state
        .cache
        .get_or_load(
            key,
            |v: &Vec<view::RelatedTopic>| (v.len() * 192) as u32,
            move || async move {
                let rows: Vec<(String, String, String, bool, i32, i32, String)> = sqlx::query_as(
                    "SELECT category_slug, topic_slug, title, has_solution, replies_count, votes_count, oc_build
                     FROM forum_related_topics_2hop($1, 4)",
                )
                .bind(topic_id)
                .fetch_all(&db)
                .await
                .unwrap_or_default();

                Ok(rows
                    .into_iter()
                    .map(|(cat, slug, title, solved, replies, votes, oc_build)| view::RelatedTopic {
                        path: format!("/forum/{cat}/{slug}"),
                        title,
                        solved,
                        replies,
                        votes,
                        oc_build,
                    })
                    .collect())
            },
        )
        .await?;
    Ok((*cached).clone())
}

pub async fn index(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
    Query(browse): Query<Browse>,
) -> Result<Response, AppError> {

    if let Some(slug) = browse.category.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(Redirect::permanent(&format!("{}/forum/{slug}", locale_prefix(&lang))).into_response());
    }
    list(&state, &lang, None, browse, &headers).await
}

pub async fn category(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    Query(browse): Query<Browse>,
) -> Result<Response, AppError> {

    list(&state, &lang, Some(slug), browse, &headers).await
}

#[derive(sqlx::FromRow)]
struct TopicFeedRow {
    category_slug: String,
    slug: String,
    title: String,
    snippet: String,
    category_title: String,
    photo: String,
    author_name: String,
    author_is_admin: bool,
    author_is_seller: bool,
    author_is_module_owner: bool,
    author_is_buyer: bool,
    last_author: String,
    date_label: String,
    replies_count: i32,
    votes_count: i32,
    views_count: i32,
    has_solution: bool,
    is_pinned: bool,
    oc_build: String,
    php_version: String,
    theme_name: String,
    module_name: String,
    module_slug: String,
}

async fn list(
    state: &AppState,
    lang: &str,
    category: Option<String>,
    browse: Browse,
    headers: &HeaderMap,
) -> Result<Response, AppError> {
    let cats = categories_cached(state, lang).await?;
    let active = match category {
        Some(slug) => Some(cats.iter().find(|c| c.slug == slug).ok_or(AppError::NotFound)?),
        None => None,
    };

    let q = browse.q.unwrap_or_default().trim().chars().take(120).collect::<String>();
    let filter = clean_filter(browse.filter.as_deref());
    let build = clean_build(browse.build.as_deref());
    let page = browse.page.unwrap_or(1).max(1);
    let offset = (page - 1).saturating_mul(PER_PAGE);
    let cat_slug = active.map(|c| c.slug.as_str());

    macro_rules! feed_sql { ($order:literal) => { concat!(
        "SELECT c.slug AS category_slug,
                t.slug,
                t.title,
                t.snippet,
                c.title AS category_title,
                coalesce(u.photo_id::text,'') AS photo, u.display_name AS author_name,
                u.role_code IN ('admin','superadmin') AS author_is_admin,
                u.is_seller AS author_is_seller,
                (m.seller_id IS NOT NULL AND m.seller_id = t.author_id) AS author_is_module_owner,
                (t.module_id IS NOT NULL AND EXISTS (
                    SELECT 1 FROM orders o
                    JOIN order_items oi ON oi.order_id = o.id
                    WHERE o.buyer_id = t.author_id AND o.status = 'paid' AND oi.module_id = t.module_id
                )) AS author_is_buyer,
                COALESCE(lu.display_name, u.display_name) AS last_author,
                to_char(t.last_post_at, 'DD.MM.YYYY') AS date_label,
                t.replies_count,
                t.votes_count,
                t.views_count,
                t.has_solution,
                t.is_pinned,
                t.oc_build,
                t.php_version,
                t.theme_name,
                COALESCE(m.title, '') AS module_name,
                COALESCE(m.slug, '') AS module_slug
         FROM forum_topics t
         JOIN forum_categories c ON c.id = t.category_id
         JOIN users u ON u.id = t.author_id
         LEFT JOIN users lu ON lu.id = t.last_post_author_id
         LEFT JOIN modules m ON m.id = t.module_id
         WHERE NOT t.hidden
           AND ($1::text IS NULL OR c.slug = $1)
           AND ($2 = '' OR t.search_doc @@ plainto_tsquery('simple', $2)
                OR EXISTS (SELECT 1 FROM forum_posts p WHERE p.topic_id = t.id AND NOT p.hidden AND p.search_doc @@ plainto_tsquery('simple', $2)))
           AND ($3 = '' OR t.oc_build = $3)
           AND (
                ($4 = 'unanswered' AND t.replies_count = 0)
                OR ($4 = 'solved' AND t.has_solution)
                OR ($4 IN ('all', 'active', 'popular'))
           )
         ORDER BY ", $order, "
         LIMIT $5 OFFSET $6") } }
    let sql = match filter {
        "popular" => feed_sql!("t.is_pinned DESC, t.votes_count DESC, t.views_count DESC, t.last_post_at DESC, t.id DESC"),
        "unanswered" => feed_sql!("t.is_pinned DESC, t.created_at DESC, t.id DESC"),
        _ => feed_sql!("t.is_pinned DESC, t.last_post_at DESC, t.id DESC"),
    };
    let rows = sqlx::query_as::<_, TopicFeedRow>(sql)
        .bind(cat_slug)
        .bind(&q)
        .bind(&build)
        .bind(filter)
        .bind(PER_PAGE + 1)
        .bind(offset)
        .fetch_all(&state.db)
        .await?;

    let more = rows.len() as i64 > PER_PAGE;
    let rows: Vec<_> = rows.into_iter().take(PER_PAGE as usize).collect();

    let panel = crate::delivery::hx_target_is(headers,"section","forum-panel");
    let (leaderboard, mut unanswered_sidebar) = if panel || crate::delivery::hx_target_is(headers,"div","forum-feed") {
        (Vec::new(),Vec::new())
    } else {
        tokio::try_join!(leaderboard_cached(state),unanswered_sidebar_cached(state))?
    };
    let paths: Vec<_> = rows
        .iter()
        .map(|r| format!("/forum/{}/{}", r.category_slug, r.slug))
        .chain(unanswered_sidebar.iter().map(|topic| topic.path.clone()))
        .collect();
    let trs = localized(state, false, lang, &paths).await?;

    for item in &mut unanswered_sidebar {
        if let Some(title) = trs.get(&item.path).and_then(|row| row.get("title")) {
            item.title.clone_from(title);
        }
    }

    let topics: Vec<view::Summary> = rows
        .into_iter()
        .map(|r| {
            let path = format!("/forum/{}/{}", r.category_slug, r.slug);
            let category_title = cats
                .iter()
                .find(|c| c.slug == r.category_slug)
                .map(|c| c.title.clone())
                .unwrap_or(r.category_title);
            let author_role = resolve_role(
                r.author_is_admin,
                r.author_is_module_owner,
                r.author_is_buyer,
                r.author_is_seller,
                false,
            );
            view::Summary {
                title: trs
                    .get(&path)
                    .and_then(|x| x.get("title"))
                    .cloned()
                    .unwrap_or(r.title),
                snippet: r.snippet,
                path,
                category: category_title,
                category_slug: r.category_slug,
                photo:r.photo.clone(),author_initial: author_initial(&r.author_name),
                author: r.author_name,
                author_role,
                date: r.date_label,
                last_author: r.last_author,
                replies: r.replies_count,
                votes: r.votes_count,
                views: r.views_count,
                solved: r.has_solution,
                pinned: r.is_pinned,
                oc_build: r.oc_build,
                php_version: r.php_version,
                theme_name: r.theme_name,
                module_name: r.module_name,
                module_slug: r.module_slug,
            }
        })
        .collect();

    let base = active.map_or_else(
        || format!("{}/forum", locale_prefix(lang)),
        |c| format!("{}/forum/{}", locale_prefix(lang), c.slug),
    );
    let page_url = |n: i64| {
        let mut s = url::form_urlencoded::Serializer::new(String::new());
        if filter != "all" {
            s.append_pair("filter", filter);
        }
        if !build.is_empty() {
            s.append_pair("build", &build);
        }
        if !q.is_empty() {
            s.append_pair("q", &q);
        }
        if n > 1 {
            s.append_pair("page", &n.to_string());
        }
        let qs = s.finish();
        if qs.is_empty() {
            base.clone()
        } else {
            format!("{base}?{qs}")
        }
    };

    let previous = if page > 1 { page_url(page - 1) } else { String::new() };
    let next = if more { page_url(page + 1) } else { String::new() };

    // HTMX 4: частичный рендер только ленты при смене вкладки / фильтра / живом поиске
    if crate::delivery::hx_target_is(headers,"div","forum-feed") {
        let fragment = view::ListingFeed {
            topics,
            filter: filter.to_owned(),
            build,
            query: q,
            previous,
            next,
        };
        return Ok(super::session::no_store(HtmlTemplate(fragment).render_with_values(askama::NO_VALUES)?));
    }

    let totals = cats.iter().fold((0,0,0), |(n,s,u),c| (n+c.count,s+c.solved,u+c.unanswered));
    let (total_topics,solved_topics,unanswered_topics) = active.map(|c| (c.count,c.solved,c.unanswered)).unwrap_or(totals);

    // Индексируем только чистые канонические URL без поисковых/фильтрующих параметров
    let noindex = !q.is_empty() || filter != "all" || !build.is_empty() || page > 1;
    let template = view::Listing {
        lang: lang.to_owned(),
        category: active.map(|c| c.slug.clone()).unwrap_or_default(),
        title: active.map(|c| c.title.clone()).unwrap_or_else(|| tr("Форум OpenCart", lang)),
        description: active
            .map(|c| c.description.clone())
            .unwrap_or_else(|| {
                tr(
                    "Живые вопросы и проверенные решения по модулям, PHP 8.2/8.3, 54-ФЗ и скорости OpenCart.",
                    lang,
                )
            }),
        filter: filter.to_owned(),
        build,
        categories: cats,
        topics,
        leaderboard,
        unanswered_sidebar,
        all_topics: totals.0,
        total_topics,
        solved_topics,
        unanswered_topics,
        query: q,
        previous,
        next,
        noindex,
    };
    if panel {
        return Ok(super::session::no_store(HtmlTemplate(template.as_panel()).render_with_values(askama::NO_VALUES)?));
    }
    let mut response = crate::error::HtmlTemplate(template).into_response();
    if noindex {
        response.headers_mut().insert(
            axum::http::header::HeaderName::from_static("x-robots-tag"),
            HeaderValue::from_static("noindex, follow"),
        );
    }
    Ok(response)
}

/// HTMX 4 живой подсказчик похожих решённых тем и глав документации при создании темы.
pub async fn suggest(
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    State(state): State<AppState>,
    Query(query): Query<SuggestQuery>,
) -> Result<Response, AppError> {

    let q = query.q.unwrap_or_default().trim().chars().take(120).collect::<String>();
    if q.chars().count() < 4 {
        return Ok(Html(String::new()).into_response());
    }
    let module_slug = query.module.unwrap_or_default().trim().to_owned();
    let cache_key = format!(
        "forum:suggest:{lang}:{}:{}:{}:{}",
        state.cache.locale_epoch(),
        state.cache.forum_epoch(),
        q.to_ascii_lowercase(),
        module_slug
    );
    let db = state.db.clone();
    let docs_origin = state.config.docs_origin.as_str().trim_end_matches('/').to_owned();

    let rendered = state
        .cache
        .get_or_load_search(cache_key, move || async move {
            let topics_fut = sqlx::query_as::<_, (String, String, String, bool, i32)>(
                "SELECT c.slug, t.slug, coalesce(l.title,t.title), t.has_solution, t.replies_count
                 FROM forum_topics t
                 JOIN forum_categories c ON c.id = t.category_id
                 LEFT JOIN public_locale_ready l ON NOT l.on_docs AND l.lang=$2
                   AND l.path='/forum/'||c.slug||'/'||t.slug
                 WHERE NOT t.hidden
                   AND (lower(l.title) LIKE '%' || lower($1) || '%' OR t.search_doc @@ plainto_tsquery('simple', $1) OR t.title ILIKE '%' || $1 || '%')
                 ORDER BY t.has_solution DESC, t.votes_count DESC, t.last_post_at DESC
                 LIMIT 3",
            )
            .bind(&q)
            .bind(&lang)
            .fetch_all(&db);

            let docs_fut = sqlx::query_as::<_, (String, String, String, String)>(
                "SELECT m.slug, d.slug, coalesce(l.title,d.title), m.title
                 FROM module_docs_pages d
                 JOIN modules m ON m.id = d.module_id
                 LEFT JOIN public_locale_ready l ON l.on_docs AND l.lang=$3
                    AND l.path='/'||m.slug||'/'||d.slug
                 WHERE d.is_published AND m.status = 'published'
                   AND ($2 = '' OR m.slug = $2)
                   AND (lower(l.title) LIKE '%' || lower($1) || '%' OR d.title ILIKE '%' || $1 || '%' OR to_tsvector('russian', d.title || ' ' || d.content_html) @@ websearch_to_tsquery('russian', $1))
                 ORDER BY d.updated_at DESC
                 LIMIT 2",
            )
            .bind(&q)
            .bind(&module_slug)
            .bind(&lang)
            .fetch_all(&db);

            let (topic_res, doc_res) = tokio::join!(topics_fut, docs_fut);
            let topic_rows = topic_res.unwrap_or_default();
            let doc_rows = doc_res.unwrap_or_default();

            let mut items = Vec::with_capacity(topic_rows.len() + doc_rows.len());
            for (cat, slug, title, solved, replies) in topic_rows {
                items.push(view::SuggestItem {
                    kind: "topic".to_owned(),
                    title,
                    url: format!("{}/forum/{cat}/{slug}", locale_prefix(&lang)),
                    meta: format!("{} · {replies}",tr("Форум · ответов",&lang)),
                    solved,
                });
            }
            for (mslug, dslug, dtitle, mtitle) in doc_rows {
                items.push(view::SuggestItem {
                    kind: "docs".to_owned(),
                    title: dtitle,
                    url: format!("{docs_origin}{}/{mslug}/{dslug}",locale_prefix(&lang)),
                    meta: format!("{} · {mtitle}",tr("Документация",&lang)),
                    solved: true,
                });
            }
            let html = HtmlTemplate(view::SuggestResults { items, query: q }).render_with_values(askama::NO_VALUES)?.0;
            Ok(bytes::Bytes::from(html))
        })
        .await?;

    Ok(([(axum::http::header::CONTENT_TYPE, "text/html; charset=utf-8")], rendered).into_response())
}

pub async fn compose(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
    Query(query): Query<ComposeQuery>,
) -> Result<Response, AppError> {

    if customer::current(&state, &headers).await?.is_none() {
        return Ok(Redirect::to(&format!("{}/auth/login?next=/forum/new", locale_prefix(&lang))).into_response());
    }
    let modules_key = format!("forum:compose:modules:{}", state.cache.catalog_epoch());
    let db_mods = state.db.clone();
    let (modules_arc, categories) = tokio::try_join!(
        state.cache.get_or_load::<Vec<(String, String)>, _, _>(
            modules_key,
            |v| (v.len() * 96 + 64) as u32,
            move || async move {
                let rows = sqlx::query_as(
                    "SELECT slug, title FROM modules WHERE status = 'published' AND NOT is_demo ORDER BY title LIMIT 200",
                )
                .fetch_all(&db_mods)
                .await?;
                Ok(rows)
            },
        ),
        categories_cached(&state, &lang),
    )?;
    Ok(crate::error::HtmlTemplate(
        view::Compose {
            categories,
            selected: query.category.unwrap_or_default(),
            selected_module: query.module.unwrap_or_default(),
            modules: (*modules_arc).clone(),
            lang,
            nonce: Uuid::now_v7().to_string(),
        }
    )
    .into_response())
}

pub async fn join(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path((category, slug)): Path<(String, String)>,
) -> Result<Redirect, AppError> {

    let next = format!("/forum/{category}/{slug}");
    let exists: Option<Uuid> = sqlx::query_scalar(
        "SELECT t.id FROM forum_topics t JOIN forum_categories c ON c.id = t.category_id
         WHERE c.slug = $1 AND t.slug = $2 AND NOT t.hidden",
    )
    .bind(&category)
    .bind(&slug)
    .fetch_optional(&state.db)
    .await?;
    exists.ok_or(AppError::NotFound)?;
    let mut url = url::form_urlencoded::Serializer::new(format!("{}/auth/login?", locale_prefix(&lang)));
    url.append_pair("next", &next);
    Ok(Redirect::to(&url.finish()))
}

/// Безопасный Markdown -> HTML рендерер с поддержкой спойлеров `<details>`,
/// подсветки PHP/Twig/SQL/XML/OCMOD и локальных скриншотов `/media/...`.
pub fn markup(source: &str) -> String {
    use pulldown_cmark::{Options, Parser, html};
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    let mut raw = String::new();
    html::push_html(&mut raw, Parser::new_ext(source, opts));

    let mut clean = ammonia::Builder::default();
    clean
        .add_tags(&["details", "summary"])
        .add_tag_attributes("img", &["src", "alt", "loading"])
        .add_allowed_classes(
            "code",
            &[
                "language-php",
                "language-sql",
                "language-xml",
                "language-javascript",
                "language-json",
                "language-bash",
                "language-rust",
                "language-twig",
                "language-html",
                "language-css",
                "language-yaml",
            ],
        )
        .url_relative(ammonia::UrlRelative::PassThrough)
        .link_rel(Some("nofollow ugc noopener"));

    let sanitized = clean.clean(&raw).to_string();
    strip_unsafe_img_sources(&sanitized)
}

/// Разрешает `<img>` только с безопасных локальных путей `/media/...` (исключает трекинг-пиксели и SSRF).
fn strip_unsafe_img_sources(html: &str) -> String {
    if !html.contains("<img") {
        return html.to_owned();
    }
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(start) = rest.find("<img") {
        out.push_str(&rest[..start]);
        let after = &rest[start..];
        let Some(end) = after.find('>') else {
            break;
        };
        let tag = &after[..=end];
        let safe_local = tag.contains("src=\"/media/") || tag.contains("src='/media/");
        if safe_local && !tag.contains("..") {
            out.push_str(tag);
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

#[derive(Deserialize)]
pub struct PreviewForm {
    pub body: String,
}

pub async fn preview(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<PreviewForm>,
) -> Result<Html<String>, AppError> {

    require_same_origin(&state, &headers)?;
    customer::current(&state, &headers)
        .await?
        .ok_or(AppError::Classified(
            StatusCode::FORBIDDEN,
            "Войдите в аккаунт",
            "forbidden",
        ))?;
    let body = form.body.trim();
    if body.len() > 20_000 {
        return Err(AppError::BadRequest("Слишком длинное сообщение".into()));
    }
    Ok(Html(markup(body)))
}

#[derive(Deserialize)]
pub struct NewTopic {
    pub category: String,
    pub title: String,
    pub body: String,
    pub module: Option<String>,
    pub oc_build: Option<String>,
    pub php_version: Option<String>,
    pub theme_name: Option<String>,
    pub nonce: Option<Uuid>,
}

// Titles are plain text. This is a moderation rule, not a substitute for escaping.
fn markup_in_title(title: &str) -> bool {
    title.split('<').skip(1).any(|part| {
        let Some((tag, _)) = part.split_once('>') else {return false};
        let name = tag.trim_start_matches('/').split([' ', '\n', '\t', '\r', '/']).next().unwrap_or_default();
        ["img", "svg", "script", "iframe", "object", "embed", "style", "video", "audio", "body", "link"]
            .iter().any(|blocked| name.eq_ignore_ascii_case(blocked))
    })
}

#[test]
fn topic_titles_are_plain_text() {
    assert!(markup_in_title("Тест <IMG src=x>"));
    assert!(markup_in_title("<SvG/>"));
    assert!(!markup_in_title("PHP < 8 и OpenCart > 3"));
    assert!(!markup_in_title("Ошибка в шаблоне Twig"));
}

pub async fn create(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
    Form(form): Form<NewTopic>,
) -> Result<Response, AppError> {

    require_same_origin(&state, &headers)?;
    let user = customer::current(&state, &headers)
        .await?
        .ok_or(AppError::Classified(
            StatusCode::FORBIDDEN,
            "Войдите в аккаунт",
            "forbidden",
        ))?;

    let title = form.title.trim();
    let body = form.body.trim();
    if markup_in_title(title) {
        return Err(AppError::BadRequest("Оставьте в заголовке только текст. Пример кода добавьте в сообщение.".into()));
    }
    if title.chars().count() < 5 || title.chars().count() > 140 {
        return Err(AppError::BadRequest("Заголовок: от 5 до 140 символов".into()));
    }
    if body.chars().count() < 15 || body.len() > 20_000 {
        return Err(AppError::BadRequest("Текст темы: от 15 символов".into()));
    }

    let (cat_id, cat_slug): (Uuid, String) = sqlx::query_as(
        "SELECT id, slug FROM forum_categories WHERE slug = $1",
    )
    .bind(form.category.trim())
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::BadRequest("Выберите раздел форума".into()))?;

    let module_info: Option<(Uuid, Option<Uuid>)> = match form.module.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(slug) => sqlx::query_as(
            "SELECT id, seller_id FROM modules WHERE slug = $1 AND status = 'published' AND NOT is_demo",
        )
        .bind(slug)
        .fetch_optional(&state.db)
        .await?,
        None => None,
    };
    let module_id = module_info.map(|(id, _)| id);
    let module_author_id = module_info.and_then(|(_, a)| a);

    let html = markup(body);
    let snippet = make_snippet(&html, 185);
    let oc_build = clean_build(form.oc_build.as_deref());
    let php_version = clean_php(form.php_version.as_deref());
    let theme_name = form
        .theme_name
        .as_deref()
        .map(str::trim)
        .unwrap_or("")
        .chars()
        .take(48)
        .collect::<String>();

    let mut tx = state.db.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(152014941, hashtext($1::text))")
        .bind(user.id)
        .execute(&mut *tx)
        .await?;

    if let Some(nonce) = form.nonce {
        if let Some((c, s)) = sqlx::query_as::<_, (String, String)>(
            "SELECT c.slug, t.slug FROM forum_topics t JOIN forum_categories c ON c.id = t.category_id
             WHERE t.author_id = $1 AND t.submission = $2",
        )
        .bind(user.id)
        .bind(nonce)
        .fetch_optional(&mut *tx)
        .await?
        {
            tx.commit().await?;
            return Ok(Redirect::to(&format!("{}/forum/{c}/{s}", locale_prefix(&lang))).into_response());
        }
    }

    let recent: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM forum_topics WHERE author_id = $1 AND created_at > now() - interval '1 hour'",
    )
    .bind(user.id)
    .fetch_one(&mut *tx)
    .await?;
    if recent >= 5 {
        return Err(AppError::Classified(
            StatusCode::TOO_MANY_REQUESTS,
            "Не более пяти новых тем в час",
            "rate_limit",
        ));
    }

    let slug = format!("t-{}", &Uuid::now_v7().simple().to_string()[..12]);
    let topic_id: Uuid = sqlx::query_scalar(
        "INSERT INTO forum_topics
         (category_id, author_id, module_id, slug, source_lang, title, body_html, snippet,
          oc_build, php_version, theme_name, last_post_author_id, submission)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $2, $12)
         RETURNING id",
    )
    .bind(cat_id)
    .bind(user.id)
    .bind(module_id)
    .bind(&slug)
    .bind(&lang)
    .bind(title)
    .bind(&html)
    .bind(&snippet)
    .bind(&oc_build)
    .bind(&php_version)
    .bind(&theme_name)
    .bind(form.nonce)
    .fetch_one(&mut *tx)
    .await?;

    // Автоматически подписываем автора темы на ответы
    sqlx::query(
        "INSERT INTO forum_topic_subscriptions (user_id, topic_id) VALUES ($1, $2) ON CONFLICT DO NOTHING",
    )
    .bind(user.id)
    .bind(topic_id)
    .execute(&mut *tx)
    .await?;

    let path = format!("/forum/{cat_slug}/{slug}");

    // Если вопрос привязан к модулю — отправляем уведомление его автору!
    if let Some(m_author) = module_author_id.filter(|&aid| aid != user.id) {
        sqlx::query(
            "INSERT INTO forum_notifications (user_id, topic_id, kind, title, target_path)
             VALUES ($1, $2, 'module_question', $3, $4)",
        )
        .bind(m_author)
        .bind(topic_id)
        .bind(format!("Новый вопрос по вашему модулю: {title}"))
        .bind(&path)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    if let Some(m_author) = module_author_id.filter(|&aid| aid != user.id) {
        let _ = crate::services::author_notifications::enqueue_event(
            &state.db,
            m_author,
            crate::services::author_notifications::AuthorEventKind::ForumTopic,
            Some(&format!("forum_topic:{topic_id}")),
            &format!("Новый вопрос на форуме: {title}"),
            &snippet,
            &path,
        )
        .await;
    }
    state.cache.bump_forum();
    let _ = indexnow::enqueue_path(&state.db, false, &path).await;
    Ok(Redirect::to(&format!("{}{path}", locale_prefix(&lang))).into_response())
}

fn resolve_role(
    is_admin: bool,
    is_module_owner: bool,
    is_buyer: bool,
    is_seller: bool,
    is_ai_helper: bool,
) -> String {
    if is_ai_helper {
        "ИИ-дежурный".to_owned()
    } else if is_admin {
        "Команда".to_owned()
    } else if is_module_owner {
        "Автор модуля".to_owned()
    } else if is_buyer {
        "Покупатель лицензии".to_owned()
    } else if is_seller {
        "Разработчик".to_owned()
    } else {
        "Участник".to_owned()
    }
}

#[derive(sqlx::FromRow)]
struct TopicDetailRow {
    id: Uuid,
    author_id: Uuid,
    category_slug: String,
    category_name: String,
    title: String,
    body_html: String,
    snippet: String,
    photo: String,
    author_name: String,
    author_is_admin: bool,
    author_is_seller: bool,
    date_label: String,
    created_iso: String,
    updated_iso: String,
    locked: bool,
    replies_count: i32,
    votes_count: i32,
    views_count: i32,
    oc_build: String,
    php_version: String,
    theme_name: String,
    module_id: Option<Uuid>,
    module_author_id: Option<Uuid>,
    module_slug: String,
    module_name: String,
    module_version: String,
    has_docs: bool,
}

#[derive(sqlx::FromRow)]
struct PostDetailRow {
    id: Uuid,
    author_id: Uuid,
    photo: String,
    author_name: String,
    author_is_admin: bool,
    author_is_seller: bool,
    author_is_buyer: bool,
    body_html: String,
    date_label: String,
    edited_label: String,
    created_iso: String,
    is_solution: bool,
    is_ai_helper: bool,
    votes_count: i32,
    within_edit_window: bool,
    reply_to_post_id: Option<Uuid>,
    quoted_excerpt: Option<String>,
    quoted_author: String,
}

async fn read_thread(
    state: &AppState,
    lang: &str,
    headers: &HeaderMap,
    category: &str,
    slug: &str,
    page: i64,
    bump_views: bool,
) -> Result<(view::Thread, Uuid), AppError> {
    let row = sqlx::query_as::<_, TopicDetailRow>(
        "SELECT t.id, t.author_id, c.slug AS category_slug, c.title AS category_name,
                t.title, t.body_html, t.snippet,
                coalesce(u.photo_id::text,'') AS photo, u.display_name AS author_name, u.role_code IN ('admin','superadmin') AS author_is_admin, u.is_seller AS author_is_seller,
                to_char(t.created_at, 'DD.MM.YYYY') AS date_label,
                to_char(t.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS created_iso,
                to_char(t.updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS updated_iso,
                t.locked, t.replies_count, t.votes_count, t.views_count,
                t.oc_build, t.php_version, t.theme_name,
                t.module_id, m.seller_id AS module_author_id,
                COALESCE(m.slug, '') AS module_slug,
                COALESCE(m.title, '') AS module_name,
                COALESCE(m.current_version, '') AS module_version,
                EXISTS (SELECT 1 FROM module_docs_pages d WHERE d.module_id = m.id AND d.is_published) AS has_docs
         FROM forum_topics t
         JOIN forum_categories c ON c.id = t.category_id
         JOIN users u ON u.id = t.author_id
         LEFT JOIN modules m ON m.id = t.module_id AND m.status = 'published' AND NOT m.is_demo
         WHERE c.slug = $1 AND t.slug = $2 AND NOT t.hidden",
    )
    .bind(category)
    .bind(slug)
    .fetch_optional(&state.db)
    .await?
    .ok_or(AppError::NotFound)?;

    if bump_views {
        // Атомарное обновление счётчика просмотров без сброса forum_epoch (держим L2-кэш горячим)
        let db = state.db.clone();
        let tid = row.id;
        tokio::spawn(async move {
            let _ = sqlx::query("UPDATE forum_topics SET views_count = views_count + 1 WHERE id = $1")
                .bind(tid)
                .execute(&db)
                .await;
        });
    }

    let pages = ((row.replies_count as i64).max(1) + REPLIES_PER_PAGE - 1) / REPLIES_PER_PAGE;
    let page = page.clamp(1, pages);
    let offset = (page - 1) * REPLIES_PER_PAGE;

    let (viewer, posts, author_is_buyer, solution_row, related) = tokio::try_join!(
        customer::current(state, headers),
        async {
            sqlx::query_as::<_, PostDetailRow>(
                "SELECT p.id, p.author_id, coalesce(u.photo_id::text,'') AS photo, u.display_name AS author_name,
                        u.role_code IN ('admin','superadmin') AS author_is_admin, u.is_seller AS author_is_seller,
                        ($4::uuid IS NOT NULL AND EXISTS (
                            SELECT 1 FROM orders o
                            JOIN order_items oi ON oi.order_id = o.id
                            WHERE o.buyer_id = p.author_id AND o.status = 'paid' AND oi.module_id = $4
                        )) AS author_is_buyer,
                        p.body_html,
                        to_char(p.created_at, 'DD.MM.YYYY HH24:MI') AS date_label,
                        COALESCE(to_char(p.edited_at, 'DD.MM.YYYY HH24:MI'), '') AS edited_label,
                        to_char(p.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS created_iso,
                        p.is_solution, p.is_ai_helper, p.votes_count,
                        (p.created_at > now() - make_interval(mins => $5)) AS within_edit_window,
                        p.reply_to_post_id,
                        p.quoted_excerpt,
                        COALESCE(qu.display_name, '') AS quoted_author
                 FROM forum_posts p
                 JOIN users u ON u.id = p.author_id
                 LEFT JOIN forum_posts qp ON qp.id = p.reply_to_post_id
                 LEFT JOIN users qu ON qu.id = qp.author_id
                 WHERE p.topic_id = $1 AND NOT p.hidden
                 ORDER BY p.created_at ASC, p.id ASC
                 LIMIT $2 OFFSET $3",
            )
            .bind(row.id)
            .bind(REPLIES_PER_PAGE)
            .bind(offset)
            .bind(row.module_id)
            .bind(EDIT_WINDOW_MINUTES as i32)
            .fetch_all(&state.db)
            .await
            .map_err(AppError::from)
        },
        async {
            if let Some(mid) = row.module_id {
                let buyer_ok: bool = sqlx::query_scalar(
                    "SELECT EXISTS(
                        SELECT 1 FROM orders o JOIN order_items oi ON oi.order_id = o.id
                        WHERE o.buyer_id = $1 AND o.status = 'paid' AND oi.module_id = $2
                    )",
                )
                .bind(row.author_id)
                .bind(mid)
                .fetch_one(&state.db)
                .await
                .unwrap_or(false);
                Ok::<bool, AppError>(buyer_ok)
            } else {
                Ok(false)
            }
        },
        async {
            sqlx::query_as::<_, (Uuid, String, String, String, i32)>(
                "SELECT p.id, p.body_html, u.display_name,
                        to_char(p.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"'),
                        p.votes_count
                 FROM forum_posts p
                 JOIN users u ON u.id = p.author_id
                 WHERE p.topic_id = $1 AND p.is_solution AND NOT p.hidden
                 LIMIT 1",
            )
            .bind(row.id)
            .fetch_optional(&state.db)
            .await
            .map_err(AppError::from)
        },
        related_topics_cached(state, row.id),
    )?;

    let viewer_id = viewer.as_ref().map(|v| v.id);

    if bump_views
        && let Some(uid) = viewer_id
        && let Ok(res) = sqlx::query(
            "UPDATE forum_notifications
             SET read_at = now()
             WHERE user_id = $1 AND topic_id = $2 AND read_at IS NULL",
        )
        .bind(uid)
        .bind(row.id)
        .execute(&state.db)
        .await
        && res.rows_affected() > 0
    {
        dm_bridge::push_user_unread_counters(state, uid).await;
    }

    // Проверяем голоса текущего пользователя и подписку на тему параллельно
    let (topic_voted, subscribed, voted_post_ids): (bool, bool, HashSet<Uuid>) = if let Some(uid) = viewer_id {
        let post_ids: Vec<Uuid> = posts.iter().map(|p| p.id).collect();
        let (tv, sub, vp) = tokio::try_join!(
            async {
                Ok::<bool, AppError>(
                    sqlx::query_scalar(
                        "SELECT EXISTS(SELECT 1 FROM forum_votes WHERE user_id = $1 AND topic_id = $2)",
                    )
                    .bind(uid)
                    .bind(row.id)
                    .fetch_one(&state.db)
                    .await
                    .unwrap_or(false),
                )
            },
            async {
                Ok::<bool, AppError>(
                    sqlx::query_scalar(
                        "SELECT EXISTS(SELECT 1 FROM forum_topic_subscriptions WHERE user_id = $1 AND topic_id = $2)",
                    )
                    .bind(uid)
                    .bind(row.id)
                    .fetch_one(&state.db)
                    .await
                    .unwrap_or(false),
                )
            },
            async {
                let ids: Vec<Uuid> = if post_ids.is_empty() {
                    Vec::new()
                } else {
                    sqlx::query_scalar(
                        "SELECT post_id FROM forum_votes WHERE user_id = $1 AND post_id = ANY($2)",
                    )
                    .bind(uid)
                    .bind(&post_ids)
                    .fetch_all(&state.db)
                    .await
                    .unwrap_or_default()
                };
                Ok::<Vec<Uuid>, AppError>(ids)
            },
        )?;
        (tv, sub, vp.into_iter().collect())
    } else {
        (false, false, HashSet::new())
    };

    let path = format!("/forum/{}/{slug}", row.category_slug);
    let mut keys = vec![format!("/forum/{}", row.category_slug), path.clone()];
    keys.extend(posts.iter().map(|p| format!("{path}#post-{}", p.id)));
    if let Some((sid, _, _, _, _)) = &solution_row {
        keys.push(format!("{path}#post-{sid}"));
    }
    let trs = localized(state, false, lang, &keys).await?;
    let cat_title = trs
        .get(&format!("/forum/{}", row.category_slug))
        .and_then(|x| x.get("title"))
        .cloned()
        .unwrap_or(row.category_name);
    let title = trs
        .get(&path)
        .and_then(|x| x.get("title"))
        .cloned()
        .unwrap_or(row.title);
    let body_html = trs
        .get(&path)
        .and_then(|x| x.get("html"))
        .cloned()
        .unwrap_or(row.body_html);

    let origin = state.config.primary_origin.as_str().trim_end_matches('/');
    let qa_url = format!("{origin}{}{path}", locale_prefix(lang));
    let mut qa_main = serde_json::json!({
        "@type": "Question",
        "name": title,
        "text": strip_html_text(&body_html),
        "dateCreated": row.created_iso,
        "dateModified": row.updated_iso,
        "upvoteCount": row.votes_count,
        "answerCount": row.replies_count,
        "author": {"@type": "Person", "name": row.author_name},
    });
    if let Some((sid, shtml, sauthor, siso, svotes)) = &solution_row {
        let sh = trs
            .get(&format!("{path}#post-{sid}"))
            .and_then(|x| x.get("html"))
            .unwrap_or(shtml);
        qa_main["acceptedAnswer"] = serde_json::json!({
            "@type": "Answer",
            "text": strip_html_text(sh),
            "dateCreated": siso,
            "upvoteCount": svotes,
            "url": format!("{qa_url}#post-{sid}"),
            "author": {"@type": "Person", "name": sauthor},
        });
    }
    let suggested: Vec<_> = posts
        .iter()
        .filter(|p| !p.is_solution)
        .take(5)
        .map(|p| {
            let ph = trs
                .get(&format!("{path}#post-{}", p.id))
                .and_then(|x| x.get("html"))
                .unwrap_or(&p.body_html);
            serde_json::json!({
                "@type": "Answer",
                "text": strip_html_text(ph),
                "dateCreated": p.created_iso,
                "upvoteCount": p.votes_count,
                "url": format!("{qa_url}#post-{}", p.id),
                "author": {"@type": "Person", "name": p.author_name},
            })
        })
        .collect();
    if !suggested.is_empty() {
        qa_main["suggestedAnswer"] = serde_json::Value::Array(suggested);
    }
    let qa_json = serde_json::to_string(&serde_json::json!({
        "@context": "https://schema.org",
        "@type": "QAPage",
        "mainEntity": qa_main,
    }))
    .unwrap_or_default()
    .replace('<', "\\u003c");

    let replies: Vec<view::Reply> = posts
        .into_iter()
        .map(|p| {
            let html = trs
                .get(&format!("{path}#post-{}", p.id))
                .and_then(|x| x.get("html"))
                .cloned()
                .unwrap_or(p.body_html);
            let is_mod_owner = row.module_author_id == Some(p.author_id);
            let can_edit = viewer_id == Some(p.author_id) && p.within_edit_window && !row.locked;
            view::Reply {
                id: p.id.to_string(),
                photo:p.photo.clone(),author_initial: author_initial(&p.author_name),
                author_role: resolve_role(
                    p.author_is_admin,
                    is_mod_owner,
                    p.author_is_buyer,
                    p.author_is_seller,
                    p.is_ai_helper,
                ),
                author: p.author_name,
                html,
                date: p.date_label,
                edited_date: p.edited_label,
                solution: p.is_solution,
                is_ai_helper: p.is_ai_helper,
                votes: p.votes_count,
                voted: voted_post_ids.contains(&p.id),
                can_edit,
                reply_to_post_id: p.reply_to_post_id.map(|id| id.to_string()).unwrap_or_default(),
                quoted_excerpt: p.quoted_excerpt.unwrap_or_default(),
                quoted_author: p.quoted_author,
            }
        })
        .collect();

    let (solution_id, solution_author, solution_excerpt) = match solution_row {
        Some((sid, shtml, sauthor, _, _)) => (
            sid.to_string(),
            sauthor,
            make_snippet(&shtml, 280),
        ),
        None => (String::new(), String::new(), String::new()),
    };

    let docs_origin = state.config.docs_origin.as_str().trim_end_matches('/');
    let docs = if row.has_docs && !row.module_slug.is_empty() {
        format!("{docs_origin}/{}", row.module_slug)
    } else {
        String::new()
    };

    let thread = view::Thread {
        id: row.id.to_string(),
        slug: slug.to_owned(),
        snippet: if row.snippet.is_empty() {
            make_snippet(&body_html, 165)
        } else {
            row.snippet
        },
        category: row.category_slug,
        category_name: cat_title,
        title,
        html: body_html,
        photo:row.photo.clone(),author_initial: author_initial(&row.author_name),
        author_role: resolve_role(
            row.author_is_admin,
            row.module_author_id == Some(row.author_id),
            author_is_buyer,
            row.author_is_seller,
            false,
        ),
        author: row.author_name,
        date: row.date_label,
        path,
        locked: row.locked,
        signed_in: viewer.is_some(),
        owner: viewer_id == Some(row.author_id),
        module: row.module_slug,
        module_name: row.module_name,
        module_version: row.module_version,
        docs,
        oc_build: row.oc_build,
        php_version: row.php_version,
        theme_name: row.theme_name,
        votes: row.votes_count,
        voted: topic_voted,
        views: row.views_count,
        subscribed,
        solution: solution_id,
        solution_author,
        solution_excerpt,
        replies,
        related,
        count: row.replies_count,
        nonce: Uuid::now_v7().to_string(),
        page,
        pages,
        qa_json,
    };

    Ok((thread, row.id))
}

pub async fn topic(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
    Path((category, slug)): Path<(String, String)>,
    Query(browse): Query<Browse>,
) -> Result<Html<String>, AppError> {

    let page = browse.page.unwrap_or(1).max(1);
    let (t, _) = read_thread(&state, &lang, &headers, &category, &slug, page, true).await?;
    crate::error::HtmlTemplate(view::Topic { lang, t }).render_with_values(askama::NO_VALUES)
}

pub async fn permalink(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path((category, slug, post)): Path<(String, String, Uuid)>,
) -> Result<Redirect, AppError> {

    let pos: Option<i64> = sqlx::query_scalar(
        "SELECT pos FROM (
             SELECT p.id, row_number() OVER (ORDER BY p.created_at, p.id) AS pos
             FROM forum_posts p
             JOIN forum_topics t ON t.id = p.topic_id
             JOIN forum_categories c ON c.id = t.category_id
             WHERE c.slug = $1 AND t.slug = $2 AND NOT t.hidden AND NOT p.hidden
         ) q WHERE id = $3",
    )
    .bind(&category)
    .bind(&slug)
    .bind(post)
    .fetch_optional(&state.db)
    .await?;
    let pos = pos.ok_or(AppError::NotFound)?;
    let page = (pos - 1) / REPLIES_PER_PAGE + 1;
    let qs = if page > 1 { format!("?page={page}") } else { String::new() };
    Ok(Redirect::to(&format!("{}/forum/{category}/{slug}{qs}#post-{post}", locale_prefix(&lang))))
}

#[derive(Deserialize)]
pub struct ReplyForm {
    pub body: String,
    pub nonce: Option<Uuid>,
    pub reply_to_post_id: Option<String>,
    pub quoted_excerpt: Option<String>,
}

pub async fn reply(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
    Path((category, slug)): Path<(String, String)>,
    Form(form): Form<ReplyForm>,
) -> Result<Response, AppError> {

    require_same_origin(&state, &headers)?;
    let user = customer::current(&state, &headers)
        .await?
        .ok_or(AppError::Classified(
            StatusCode::FORBIDDEN,
            "Войдите в аккаунт",
            "forbidden",
        ))?;

    let body = form.body.trim();
    if body.chars().count() < 2 || body.len() > 20_000 {
        return Err(AppError::BadRequest("Ответ: от 2 символов".into()));
    }

    let (topic_id, locked, topic_title, module_id): (Uuid, bool, String, Option<Uuid>) = sqlx::query_as(
        "SELECT t.id, t.locked, t.title, t.module_id
         FROM forum_topics t
         JOIN forum_categories c ON c.id = t.category_id
         WHERE c.slug = $1 AND t.slug = $2 AND NOT t.hidden",
    )
    .bind(&category)
    .bind(&slug)
    .fetch_optional(&state.db)
    .await?
    .ok_or(AppError::NotFound)?;

    if locked {
        return Err(AppError::Classified(
            StatusCode::FORBIDDEN,
            "Обсуждение закрыто",
            "forbidden",
        ));
    }

    let html = markup(body);
    let mentions = extract_mentions(body);

    let mut tx = state.db.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(152014942, hashtext($1::text))")
        .bind(user.id)
        .execute(&mut *tx)
        .await?;

    // Кросс-топиковая IDOR-защита цитирования: проверяем, что цитируемый пост принадлежит ЭТОЙ теме
    let (verified_parent, verified_quote, quoted_author): (Option<Uuid>, Option<String>, String) =
        if let Some(raw_id) = form.reply_to_post_id.as_deref().filter(|s|!s.is_empty()) {
            let parent_id=Uuid::parse_str(raw_id).map_err(|_|AppError::BadRequest("Некорректная ссылка на ответ.".into()))?;
            let parent_row: Option<(String, String)> = sqlx::query_as(
                "SELECT coalesce(l.body_html,p.body_html), u.display_name
                 FROM forum_posts p
                 JOIN users u ON u.id = p.author_id
                 LEFT JOIN public_locale_ready l ON NOT l.on_docs AND l.path=$3 AND l.lang=$4
                 WHERE p.id = $1 AND p.topic_id = $2 AND NOT p.hidden",
            )
            .bind(parent_id)
            .bind(topic_id)
            .bind(format!("/forum/{category}/{slug}#post-{parent_id}"))
            .bind(&lang)
            .fetch_optional(&mut *tx)
            .await?;
            if let Some((phtml, pauthor)) = parent_row {
                let excerpt=checked_excerpt(&phtml,form.quoted_excerpt.as_deref())?;
                (Some(parent_id),Some(excerpt),pauthor)
            } else {
                return Err(AppError::BadRequest("Цитируемый ответ недоступен.".into()))
            }
        } else if let Some(q)=form.quoted_excerpt.as_deref().filter(|v|!v.trim().is_empty()) {
            let (source,name):(String,String)=sqlx::query_as(
              "SELECT coalesce(l.body_html,t.body_html),u.display_name FROM forum_topics t JOIN users u ON u.id=t.author_id
               LEFT JOIN public_locale_ready l ON NOT l.on_docs AND l.path=$2 AND l.lang=$3 WHERE t.id=$1 AND NOT t.hidden")
              .bind(topic_id).bind(format!("/forum/{category}/{slug}")).bind(&lang).fetch_one(&mut *tx).await?;
            (None,Some(checked_excerpt(&source,Some(q))?),name)
        } else {
            (None, None, String::new())
        };

    let duplicate: Option<Uuid> = match form.nonce {
        Some(n) => sqlx::query_scalar("SELECT id FROM forum_posts WHERE author_id = $1 AND submission = $2")
            .bind(user.id)
            .bind(n)
            .fetch_optional(&mut *tx)
            .await?,
        None => None,
    };

    let mut inserted_meta: Option<(String, i32, Vec<Uuid>)> = None;
    let post_id = if let Some(existing) = duplicate {
        existing
    } else {
        let recent: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM forum_posts WHERE author_id = $1 AND created_at > now() - interval '1 hour'",
        )
        .bind(user.id)
        .fetch_one(&mut *tx)
        .await?;
        if recent >= 30 {
            return Err(AppError::Classified(
                StatusCode::TOO_MANY_REQUESTS,
                "Слишком частая отправка сообщений",
                "rate_limit",
            ));
        }

        let (id, date_label): (Uuid, String) = sqlx::query_as(
            "INSERT INTO forum_posts
             (topic_id, author_id, source_lang, body_html, reply_to_post_id, quoted_excerpt, submission)
             VALUES ($1, $2, $3, $4, $5, $6, $7)
             RETURNING id, to_char(created_at, 'DD.MM.YYYY HH24:MI')",
        )
        .bind(topic_id)
        .bind(user.id)
        .bind(&lang)
        .bind(&html)
        .bind(verified_parent)
        .bind(&verified_quote)
        .bind(form.nonce)
        .fetch_one(&mut *tx)
        .await?;

        let new_replies_count: i32 = sqlx::query_scalar(
            "UPDATE forum_topics
             SET replies_count = replies_count + 1,
                 last_post_at = now(),
                 last_post_author_id = $2,
                 updated_at = now()
             WHERE id = $1
             RETURNING replies_count",
        )
        .bind(topic_id)
        .bind(user.id)
        .fetch_one(&mut *tx)
        .await?;

        // Автоподписка ответившего на тему
        sqlx::query(
            "INSERT INTO forum_topic_subscriptions (user_id, topic_id) VALUES ($1, $2) ON CONFLICT DO NOTHING",
        )
        .bind(user.id)
        .bind(topic_id)
        .execute(&mut *tx)
        .await?;

        let post_url = format!("/forum/{category}/{slug}#post-{id}");
        // Уведомляем всех подписчиков темы (кроме автора ответа)
        let mut notified: Vec<Uuid> = sqlx::query_scalar(
            "INSERT INTO forum_notifications (user_id, topic_id, post_id, kind, title, target_path)
             SELECT s.user_id, $1, $2, 'reply', $3, $4
             FROM forum_topic_subscriptions s
             WHERE s.topic_id = $1 AND s.user_id <> $5
             RETURNING user_id",
        )
        .bind(topic_id)
        .bind(id)
        .bind(format!("Новый ответ в теме: {topic_title}"))
        .bind(&post_url)
        .bind(user.id)
        .fetch_all(&mut *tx)
        .await?;

        // Уведомляем упомянутых через @username пользователей
        if !mentions.is_empty() {
            let mention_uids: Vec<Uuid> = sqlx::query_scalar(
                "INSERT INTO forum_notifications (user_id, topic_id, post_id, kind, title, target_path)
                 SELECT u.id, $1, $2, 'mention', $3, $4
                 FROM users u
                 WHERE lower(u.username) = ANY($5) AND u.id <> $6
                 RETURNING user_id",
            )
            .bind(topic_id)
            .bind(id)
            .bind(format!("Вас упомянули в теме: {topic_title}"))
            .bind(&post_url)
            .bind(&mentions)
            .bind(user.id)
            .fetch_all(&mut *tx)
            .await?;
            for uid in mention_uids {
                if !notified.contains(&uid) {
                    notified.push(uid);
                }
            }
        }

        inserted_meta = Some((date_label, new_replies_count, notified));
        id
    };

    tx.commit().await?;

    let seller_fut = async {
        if let Some(mid) = module_id {
            sqlx::query_scalar::<_, Uuid>("SELECT seller_id FROM modules WHERE id = $1")
                .bind(mid)
                .fetch_optional(&state.db)
                .await
                .map_err(AppError::from)
        } else {
            Ok(None)
        }
    };
    let flags_fut = async {
        if inserted_meta.is_some() {
            sqlx::query_as::<_, (bool, bool)>(
                "SELECT role_code IN ('admin','superadmin'), (is_seller AND seller_status = 'approved') FROM users WHERE id = $1",
            )
            .bind(user.id)
            .fetch_optional(&state.db)
            .await
            .map_err(AppError::from)
        } else {
            Ok(None)
        }
    };
    let buyer_fut = async {
        if inserted_meta.is_some()
            && let Some(mid) = module_id
        {
            sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(
                    SELECT 1 FROM orders o JOIN order_items oi ON oi.order_id = o.id
                    WHERE o.buyer_id = $1 AND o.status = 'paid' AND oi.module_id = $2
                )",
            )
            .bind(user.id)
            .bind(mid)
            .fetch_one(&state.db)
            .await
            .map_err(AppError::from)
        } else {
            Ok(false)
        }
    };

    let (module_seller_id, author_flags, is_buyer) =
        tokio::try_join!(seller_fut, flags_fut, buyer_fut)?;

    if let Some(m_author) = module_seller_id.filter(|&aid| aid != user.id) {
        let preview = strip_html_text(&html).chars().take(240).collect::<String>();
        let _ = crate::services::author_notifications::enqueue_event(
            &state.db,
            m_author,
            crate::services::author_notifications::AuthorEventKind::ForumTopic,
            Some(&format!("forum_reply:{post_id}")),
            &format!("Новый ответ в теме по вашему модулю: {topic_title}"),
            &preview,
            &format!("/forum/{category}/{slug}#post-{post_id}"),
        )
        .await;
    }

    if let Some((date_label, new_replies_count, notified)) = inserted_meta {
        let (is_admin, is_seller) = author_flags.unwrap_or((false, user.is_seller));

        let author_role = resolve_role(
            is_admin,
            module_seller_id == Some(user.id),
            is_buyer,
            is_seller,
            false,
        );
        state.chat_hub.publish_forum_topic(
            topic_id,
            ForumTopicEvent::PostAdded {
                id: post_id.to_string(),
                author: user.display_name.clone(),
                author_initial: author_initial(&user.display_name),
                photo: user.photo.clone(),
                author_role,
                html: html.clone(),
                date: date_label,
                is_ai_helper: false,
                reply_to_post_id: verified_parent.map(|v| v.to_string()).unwrap_or_default(),
                quoted_excerpt: verified_quote.unwrap_or_default(),
                quoted_author,
                count: new_replies_count,
            },
        );

        let href = format!("/forum/{category}/{slug}#post-{post_id}");
        for uid in notified {
            dm_bridge::push_user_unread_counters(&state, uid).await;
            state.chat_hub.publish_user_live(
                uid,
                UserLiveEvent::ToastNotice {
                    kind: "forum".to_owned(),
                    title: format!("Новый ответ: {topic_title}"),
                    href: href.clone(),
                },
            );
        }
    }

    state.cache.bump_forum();

    if is_htmx(&headers) {
        let (t, _) = read_thread(&state, &lang, &headers, &category, &slug, i64::MAX, false).await?;
        return Ok(hx_toast_response(
            HtmlTemplate(view::TopicPartials { lang, t }).render_with_values(askama::NO_VALUES)?.into_response(),
            "Ответ опубликован",
            "success",
        ));
    }
    Ok(Redirect::to(&format!("{}/forum/{category}/{slug}#post-{post_id}", locale_prefix(&lang))).into_response())
}

#[derive(Deserialize)]
pub struct VoteForm {
    pub post_id: Option<Uuid>,
}

/// HTMX 4 атомарный переключатель голоса «Полезно / Спасибо» для темы или ответа.
pub async fn vote(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((category, slug)): Path<(String, String)>,
    Form(form): Form<VoteForm>,
) -> Result<Response, AppError> {

    require_same_origin(&state, &headers)?;
    let user = customer::current(&state, &headers)
        .await?
        .ok_or(AppError::Classified(
            StatusCode::FORBIDDEN,
            "Войдите, чтобы голосовать",
            "forbidden",
        ))?;

    let topic_id: Uuid = sqlx::query_scalar(
        "SELECT t.id FROM forum_topics t JOIN forum_categories c ON c.id = t.category_id
         WHERE c.slug = $1 AND t.slug = $2 AND NOT t.hidden",
    )
    .bind(&category)
    .bind(&slug)
    .fetch_optional(&state.db)
    .await?
    .ok_or(AppError::NotFound)?;

    let mut tx = state.db.begin().await?;
    let (votes, voted, post_id_str) = if let Some(pid) = form.post_id {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM forum_posts WHERE id = $1 AND topic_id = $2 AND NOT hidden)",
        )
        .bind(pid)
        .bind(topic_id)
        .fetch_one(&mut *tx)
        .await?;
        if !exists {
            return Err(AppError::NotFound);
        }
        let deleted = sqlx::query("DELETE FROM forum_votes WHERE user_id = $1 AND post_id = $2")
            .bind(user.id)
            .bind(pid)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        let voted = if deleted > 0 {
            false
        } else {
            sqlx::query("INSERT INTO forum_votes (user_id, post_id) VALUES ($1, $2) ON CONFLICT DO NOTHING")
                .bind(user.id)
                .bind(pid)
                .execute(&mut *tx)
                .await?;
            true
        };
        let delta: i32 = if voted { 1 } else { -1 };
        let count: i32 = sqlx::query_scalar(
            "UPDATE forum_posts SET votes_count = GREATEST(0, votes_count + $2) WHERE id = $1 RETURNING votes_count",
        )
        .bind(pid)
        .bind(delta)
        .fetch_one(&mut *tx)
        .await?;
        (count, voted, pid.to_string())
    } else {
        let deleted = sqlx::query("DELETE FROM forum_votes WHERE user_id = $1 AND topic_id = $2")
            .bind(user.id)
            .bind(topic_id)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        let voted = if deleted > 0 {
            false
        } else {
            sqlx::query("INSERT INTO forum_votes (user_id, topic_id) VALUES ($1, $2) ON CONFLICT DO NOTHING")
                .bind(user.id)
                .bind(topic_id)
                .execute(&mut *tx)
                .await?;
            true
        };
        let delta: i32 = if voted { 1 } else { -1 };
        let count: i32 = sqlx::query_scalar(
            "UPDATE forum_topics SET votes_count = GREATEST(0, votes_count + $2) WHERE id = $1 RETURNING votes_count",
        )
        .bind(topic_id)
        .bind(delta)
        .fetch_one(&mut *tx)
        .await?;
        (count, voted, String::new())
    };
    tx.commit().await?;
    state.cache.bump_forum();

    state.chat_hub.publish_forum_topic(
        topic_id,
        ForumTopicEvent::VoteUpdated {
            post_id: if post_id_str.is_empty() {
                None
            } else {
                Some(post_id_str.clone())
            },
            votes,
        },
    );

    if is_htmx(&headers) {
        let frag = view::VoteFragment {
            action: format!("/forum/{category}/{slug}/vote"),
            post_id: post_id_str,
            votes,
            voted,
            signed_in: true,
            label: if voted { "Полезно ✓".into() } else { "Полезно".into() },
        };
        return Ok(hx_toast_response(
            HtmlTemplate(frag).render_with_values(askama::NO_VALUES)?.into_response(),
            if voted { "Голос учтён" } else { "Голос снят" },
            "info",
        ));
    }
    Ok(Redirect::to(&format!("/forum/{category}/{slug}")).into_response())
}

/// HTMX 4 переключатель подписки на уведомления по теме.
pub async fn subscribe(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((category, slug)): Path<(String, String)>,
) -> Result<Response, AppError> {

    require_same_origin(&state, &headers)?;
    let user = customer::current(&state, &headers)
        .await?
        .ok_or(AppError::Classified(
            StatusCode::FORBIDDEN,
            "Войдите, чтобы подписаться",
            "forbidden",
        ))?;

    let topic_id: Uuid = sqlx::query_scalar(
        "SELECT t.id FROM forum_topics t JOIN forum_categories c ON c.id = t.category_id
         WHERE c.slug = $1 AND t.slug = $2 AND NOT t.hidden",
    )
    .bind(&category)
    .bind(&slug)
    .fetch_optional(&state.db)
    .await?
    .ok_or(AppError::NotFound)?;

    let deleted = sqlx::query(
        "DELETE FROM forum_topic_subscriptions WHERE user_id = $1 AND topic_id = $2",
    )
    .bind(user.id)
    .bind(topic_id)
    .execute(&state.db)
    .await?
    .rows_affected();

    let subscribed = if deleted > 0 {
        false
    } else {
        sqlx::query(
            "INSERT INTO forum_topic_subscriptions (user_id, topic_id) VALUES ($1, $2) ON CONFLICT DO NOTHING",
        )
        .bind(user.id)
        .bind(topic_id)
        .execute(&state.db)
        .await?;
        true
    };

    if is_htmx(&headers) {
        let frag = view::SubscribeFragment {
            action: format!("/forum/{category}/{slug}/subscribe"),
            subscribed,
            signed_in: true,
        };
        return Ok(hx_toast_response(
            HtmlTemplate(frag).render_with_values(askama::NO_VALUES)?.into_response(),
            if subscribed {
                "Вы подписаны на обновления темы"
            } else {
                "Подписка на тему отключена"
            },
            "info",
        ));
    }
    Ok(Redirect::to(&format!("/forum/{category}/{slug}")).into_response())
}

#[derive(Deserialize)]
pub struct EditPostForm {
    pub body: String,
}

/// Редактирование своего ответа в течение 30 минут после публикации.
pub async fn edit_post(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
    Path((category, slug, post_id)): Path<(String, String, Uuid)>,
    Form(form): Form<EditPostForm>,
) -> Result<Response, AppError> {

    require_same_origin(&state, &headers)?;
    let user = customer::current(&state, &headers)
        .await?
        .ok_or(AppError::Classified(
            StatusCode::FORBIDDEN,
            "Войдите в аккаунт",
            "forbidden",
        ))?;

    let body = form.body.trim();
    if body.chars().count() < 2 || body.len() > 20_000 {
        return Err(AppError::BadRequest("Текст ответа: от 2 символов".into()));
    }

    let html = markup(body);
    let updated = sqlx::query(
        "UPDATE forum_posts p
         SET body_html = $1, edited_at = now()
         FROM forum_topics t, forum_categories c
         WHERE p.id = $2
           AND p.topic_id = t.id
           AND c.id = t.category_id
           AND c.slug = $3
           AND t.slug = $4
           AND NOT t.hidden
           AND NOT t.locked
           AND NOT p.hidden
           AND p.author_id = $5
           AND p.created_at > now() - make_interval(mins => $6)",
    )
    .bind(&html)
    .bind(post_id)
    .bind(&category)
    .bind(&slug)
    .bind(user.id)
    .bind(EDIT_WINDOW_MINUTES as i32)
    .execute(&state.db)
    .await?
    .rows_affected();

    if updated == 0 {
        return Err(AppError::Classified(
            StatusCode::FORBIDDEN,
            "Редактирование доступно только автору ответа в течение 30 минут",
            "forbidden",
        ));
    }

    state.cache.bump_forum();
    if is_htmx(&headers) {
        let (t, _) = read_thread(&state, &lang, &headers, &category, &slug, 1, false).await?;
        return Ok(hx_toast_response(
            HtmlTemplate(view::TopicPartials { lang, t }).render_with_values(askama::NO_VALUES)?.into_response(),
            "Ответ обновлён",
            "success",
        ));
    }
    Ok(Redirect::to(&format!("{}/forum/{category}/{slug}#post-{post_id}", locale_prefix(&lang))).into_response())
}

#[derive(Deserialize)]
pub struct SolutionForm {
    pub post: Uuid,
}

pub async fn solution(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
    Path((category, slug)): Path<(String, String)>,
    Form(form): Form<SolutionForm>,
) -> Result<Response, AppError> {

    require_same_origin(&state, &headers)?;
    let user = customer::current(&state, &headers)
        .await?
        .ok_or(AppError::Classified(
            StatusCode::FORBIDDEN,
            "Войдите в аккаунт",
            "forbidden",
        ))?;

    let (topic_id, owner, topic_title): (Uuid, Uuid, String) = sqlx::query_as(
        "SELECT t.id, t.author_id, t.title
         FROM forum_topics t JOIN forum_categories c ON c.id = t.category_id
         WHERE c.slug = $1 AND t.slug = $2 AND NOT t.hidden",
    )
    .bind(&category)
    .bind(&slug)
    .fetch_optional(&state.db)
    .await?
    .ok_or(AppError::NotFound)?;

    if owner != user.id {
        return Err(AppError::Classified(
            StatusCode::FORBIDDEN,
            "Отметить решение может только автор темы",
            "forbidden",
        ));
    }

    let mut tx = state.db.begin().await?;
    sqlx::query("UPDATE forum_posts SET is_solution = false WHERE topic_id = $1 AND is_solution")
        .bind(topic_id)
        .execute(&mut *tx)
        .await?;

    let solver_row: Option<(Uuid, String, String)> = sqlx::query_as(
        "UPDATE forum_posts p
         SET is_solution = true
         FROM users u
         WHERE p.id = $1 AND p.topic_id = $2 AND NOT p.hidden AND u.id = p.author_id
         RETURNING p.author_id, u.display_name, p.body_html",
    )
    .bind(form.post)
    .bind(topic_id)
    .fetch_optional(&mut *tx)
    .await?;

    let (solver_id, solver_name, solver_body) = solver_row.ok_or(AppError::NotFound)?;

    sqlx::query("UPDATE forum_topics SET has_solution = true, updated_at = now() WHERE id = $1")
        .bind(topic_id)
        .execute(&mut *tx)
        .await?;

    let path = format!("/forum/{category}/{slug}");
    if solver_id != user.id {
        sqlx::query(
            "INSERT INTO forum_notifications (user_id, topic_id, post_id, kind, title, target_path)
             VALUES ($1, $2, $3, 'solution', $4, $5)",
        )
        .bind(solver_id)
        .bind(topic_id)
        .bind(form.post)
        .bind(format!("Ваш ответ отмечен решением: {topic_title}"))
        .bind(format!("{path}#post-{}", form.post))
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    if solver_id != user.id {
        let _ = crate::services::author_notifications::enqueue_event(
            &state.db,
            solver_id,
            crate::services::author_notifications::AuthorEventKind::ForumTopic,
            Some(&format!("forum_solution:{}:{}", topic_id, form.post)),
            &format!("Ваш ответ отмечен решением: {topic_title}"),
            "Автор темы выбрал ваш ответ лучшим решением.",
            &format!("{path}#post-{}", form.post),
        )
        .await;
        dm_bridge::push_user_unread_counters(&state, solver_id).await;
        state.chat_hub.publish_user_live(
            solver_id,
            UserLiveEvent::ToastNotice {
                kind: "forum_solution".to_owned(),
                title: format!("Ваш ответ отмечен решением: {topic_title}"),
                href: format!("{path}#post-{}", form.post),
            },
        );
    }

    state.chat_hub.publish_forum_topic(
        topic_id,
        ForumTopicEvent::SolutionMarked {
            post_id: form.post.to_string(),
            author: solver_name,
            excerpt: make_snippet(&solver_body, 280),
        },
    );
    state.cache.bump_forum();
    // Мгновенно уведомляем поисковики (Яндекс / Bing) через IndexNow о появлении QAPage acceptedAnswer!
    let _ = indexnow::enqueue_path(&state.db, false, &path).await;

    if is_htmx(&headers) {
        let (t, _) = read_thread(&state, &lang, &headers, &category, &slug, 1, false).await?;
        return Ok(hx_toast_response(
            HtmlTemplate(view::TopicPartials { lang, t }).render_with_values(askama::NO_VALUES)?.into_response(),
            "Лучшее решение отмечено",
            "success",
        ));
    }
    Ok(Redirect::to(&format!("{}{path}#post-{}", locale_prefix(&lang), form.post)).into_response())
}

#[derive(Deserialize)]
pub struct ReportForm {
    pub post: Option<Uuid>,
    pub reason: String,
}

pub async fn report(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
    Path((category, slug)): Path<(String, String)>,
    Form(form): Form<ReportForm>,
) -> Result<Response, AppError> {

    require_same_origin(&state, &headers)?;
    let user = customer::current(&state, &headers)
        .await?
        .ok_or(AppError::Classified(
            StatusCode::FORBIDDEN,
            "Войдите в аккаунт",
            "forbidden",
        ))?;
    let reason = form.reason.trim();
    if reason.is_empty() || reason.chars().count() > 240 {
        return Err(AppError::BadRequest("Укажите причину жалобы".into()));
    }
    let topic_id: Uuid = sqlx::query_scalar(
        "SELECT t.id FROM forum_topics t JOIN forum_categories c ON c.id = t.category_id
         WHERE c.slug = $1 AND t.slug = $2 AND NOT t.hidden",
    )
    .bind(&category)
    .bind(&slug)
    .fetch_optional(&state.db)
    .await?
    .ok_or(AppError::NotFound)?;

    if let Some(post) = form.post {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM forum_posts WHERE id = $1 AND topic_id = $2 AND NOT hidden)",
        )
        .bind(post)
        .bind(topic_id)
        .fetch_one(&state.db)
        .await?;
        if !exists {
            return Err(AppError::NotFound);
        }
    }

    sqlx::query(
        "INSERT INTO forum_reports (reporter, topic_id, post_id, reason)
         VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
    )
    .bind(user.id)
    .bind(topic_id)
    .bind(form.post)
    .bind(reason)
    .execute(&state.db)
    .await?;

    if is_htmx(&headers) {
        let note = tr("Жалоба отправлена модераторам", &lang);
        return Ok((StatusCode::OK, Html(format!("<p class=\"text-sm text-(--muted)\">{note}</p>"))).into_response());
    }
    Ok(Redirect::to(&format!("{}/forum/{category}/{slug}", locale_prefix(&lang))).into_response())
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct TopicWsQuery {
    after: Option<Uuid>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ForumTopicClientFrame {
    Typing,
}

#[derive(sqlx::FromRow)]
struct TopicWsCatchupRow {
    id: Uuid,
    author_id: Uuid,
    photo: String,
    author_name: String,
    author_is_admin: bool,
    author_is_seller: bool,
    author_is_buyer: bool,
    body_html: String,
    date_label: String,
    is_ai_helper: bool,
    reply_to_post_id: Option<Uuid>,
    quoted_excerpt: Option<String>,
    quoted_author: String,
}

pub async fn ws_topic(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    Path(topic_id): Path<Uuid>,
    Query(query): Query<TopicWsQuery>,
    headers: HeaderMap,
) -> Result<Response, AppError> {

    require_same_origin(&state, &headers)?;
    let meta: Option<(Option<Uuid>, Option<Uuid>, i32)> = sqlx::query_as(
        "SELECT t.module_id, m.seller_id, t.replies_count
         FROM forum_topics t
         LEFT JOIN modules m ON m.id = t.module_id
         WHERE t.id = $1 AND NOT t.hidden",
    )
    .bind(topic_id)
    .fetch_optional(&state.db)
    .await?;
    let (module_id, module_author_id, replies_count) = meta.ok_or(AppError::NotFound)?;

    let viewer = customer::current(&state, &headers)
        .await
        .ok()
        .flatten()
        .map(|u| (u.id, u.display_name));

    let permit = state.chat_hub.acquire_slot().ok_or(AppError::Classified(
        StatusCode::SERVICE_UNAVAILABLE,
        "Сервер перегружен, живой поток темы временно недоступен.",
        "forum_ws_capacity",
    ))?;

    Ok(ws.max_message_size(1024).on_upgrade(move |socket| {
        serve_topic_ws(
            socket,
            state,
            topic_id,
            module_id,
            module_author_id,
            replies_count,
            viewer,
            query.after,
            permit,
        )
    }))
}

#[allow(clippy::too_many_arguments)]
async fn serve_topic_ws(
    mut socket: WebSocket,
    state: AppState,
    topic_id: Uuid,
    module_id: Option<Uuid>,
    module_author_id: Option<Uuid>,
    replies_count: i32,
    viewer: Option<(Uuid, String)>,
    after: Option<Uuid>,
    _permit: OwnedSemaphorePermit,
) {
    let mut sub = state.chat_hub.subscribe_forum_topic(topic_id);

    if let Some(after_id) = after
        && let Ok(rows) = sqlx::query_as::<_, TopicWsCatchupRow>(
            "SELECT p.id, p.author_id, coalesce(u.photo_id::text,'') AS photo, u.display_name AS author_name,
                    u.role_code IN ('admin','superadmin') AS author_is_admin, u.is_seller AS author_is_seller,
                    ($3::uuid IS NOT NULL AND EXISTS (
                        SELECT 1 FROM orders o JOIN order_items oi ON oi.order_id = o.id
                        WHERE o.buyer_id = p.author_id AND o.status = 'paid' AND oi.module_id = $3
                    )) AS author_is_buyer,
                    p.body_html,
                    to_char(p.created_at, 'DD.MM.YYYY HH24:MI') AS date_label,
                    p.is_ai_helper,
                    p.reply_to_post_id,
                    p.quoted_excerpt,
                    COALESCE(qu.display_name, '') AS quoted_author
             FROM forum_posts p
             JOIN users u ON u.id = p.author_id
             LEFT JOIN forum_posts qp ON qp.id = p.reply_to_post_id
             LEFT JOIN users qu ON qu.id = qp.author_id
             WHERE p.topic_id = $1 AND NOT p.hidden
               AND (p.created_at, p.id) > (
                   SELECT created_at, id FROM forum_posts WHERE topic_id = $1 AND id = $2
               )
             ORDER BY p.created_at ASC, p.id ASC
             LIMIT 30",
        )
        .bind(topic_id)
        .bind(after_id)
        .bind(module_id)
        .fetch_all(&state.db)
        .await
    {
        for p in rows {
            let ev = ForumTopicEvent::PostAdded {
                id: p.id.to_string(),
                author: p.author_name.clone(),
                photo:p.photo.clone(),author_initial: author_initial(&p.author_name),
                author_role: resolve_role(
                    p.author_is_admin,
                    module_author_id == Some(p.author_id),
                    p.author_is_buyer,
                    p.author_is_seller,
                    p.is_ai_helper,
                ),
                html: p.body_html,
                date: p.date_label,
                is_ai_helper: p.is_ai_helper,
                reply_to_post_id: p.reply_to_post_id.map(|id| id.to_string()).unwrap_or_default(),
                quoted_excerpt: p.quoted_excerpt.unwrap_or_default(),
                quoted_author: p.quoted_author,
                count: replies_count,
            };
            if let Ok(text) = serde_json::to_string(&ev)
                && socket.send(WsMessage::Text(text.into())).await.is_err()
            {
                return;
            }
        }
    }

    let mut ping_ticker = tokio::time::interval(WS_PING_INTERVAL);
    ping_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ping_ticker.tick().await;
    let mut last_seen = tokio::time::Instant::now();
    let mut last_typing = tokio::time::Instant::now() - std::time::Duration::from_secs(5);

    loop {
        tokio::select! {
            ev = sub.recv() => {
                match ev {
                    Ok(frame) => {
                        let skip_self_typing = matches!(
                            (&frame, &viewer),
                            (ForumTopicEvent::Typing { sender_id, .. }, Some((uid, _))) if sender_id == uid
                        );
                        if !skip_self_typing
                            && let Ok(text) = serde_json::to_string(&frame)
                            && socket.send(WsMessage::Text(text.into())).await.is_err()
                        {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        let _ = socket
                            .send(WsMessage::Text(json!({ "type": "sync" }).to_string().into()))
                            .await;
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            _ = ping_ticker.tick() => {
                if last_seen.elapsed() > WS_PONG_TIMEOUT {
                    break;
                }
                if socket.send(WsMessage::Ping(Bytes::from_static(b"miro"))).await.is_err() {
                    break;
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(WsMessage::Pong(_))) => {
                        last_seen = tokio::time::Instant::now();
                    }
                    Some(Ok(WsMessage::Ping(data))) => {
                        last_seen = tokio::time::Instant::now();
                        if socket.send(WsMessage::Pong(data)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(WsMessage::Text(text))) => {
                        last_seen = tokio::time::Instant::now();
                        if let Some((uid, ref author_name)) = viewer
                            && matches!(serde_json::from_str::<ForumTopicClientFrame>(&text), Ok(ForumTopicClientFrame::Typing))
                            && last_typing.elapsed() >= std::time::Duration::from_secs(2)
                        {
                            last_typing = tokio::time::Instant::now();
                            state.chat_hub.publish_forum_topic(
                                topic_id,
                                ForumTopicEvent::Typing {
                                    sender_id: uid,
                                    author: author_name.clone(),
                                },
                            );
                        }
                    }
                    Some(Ok(WsMessage::Close(_))) | None | Some(Err(_)) => break,
                    Some(Ok(WsMessage::Binary(_))) => {}
                }
            }
        }
    }
    let _ = socket.send(WsMessage::Close(None)).await;
}
