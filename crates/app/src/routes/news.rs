use axum::{
    Form,
    extract::{Extension, Path, Query, State},
    http::HeaderMap,
    response::{IntoResponse, Redirect},
};
use miropencart_templates::{AdminNewsTemplate, NewsItem, NewsTemplate};
use serde::Deserialize;
use uuid::Uuid;

use super::auth::AdminSession;
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    state::AppState,
};

pub async fn index(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
) -> Result<impl IntoResponse, AppError> {
    Ok(HtmlTemplate(NewsTemplate {
        items: published(&state, &lang).await?,
        lang,
        article: false,
    }))
}

#[derive(sqlx::FromRow)]
struct NewsRow {
    id: String,
    slug: String,
    title: String,
    excerpt: String,
    content_md: String,
    content_html: String,
    date: String,
    rss_date: String,
}
impl From<NewsRow> for NewsItem {
    fn from(row: NewsRow) -> Self {
        Self {
            id: row.id,
            slug: row.slug,
            title: row.title,
            excerpt: row.excerpt,
            content_md: row.content_md,
            content_html: ammonia::clean(&row.content_html),
            date: row.date,
            rss_date: row.rss_date,
        }
    }
}

async fn published(state: &AppState, lang: &str) -> Result<Vec<NewsItem>, AppError> {
    Ok(sqlx::query_as::<_, NewsRow>(
        "SELECT n.id::text AS id,n.slug,coalesce(t.title,n.title) AS title,coalesce(t.summary,n.excerpt) AS excerpt,'' AS content_md,'' AS content_html,
                to_char(published_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY') AS date,
                to_char(published_at AT TIME ZONE 'UTC','Dy, DD Mon YYYY HH24:MI:SS') AS rss_date
         FROM site_news n LEFT JOIN public_locale_ready t ON NOT t.on_docs AND t.path='/news/'||n.slug AND t.lang=$1
         WHERE published_at<=now() AND ($1='ru' OR t.lang IS NOT NULL) ORDER BY published_at DESC,n.id DESC LIMIT 100",
    ).bind(lang).fetch_all(&state.db).await?.into_iter().map(NewsItem::from).collect())
}

pub async fn detail(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path(slug): Path<String>,
) -> Result<impl IntoResponse, AppError> {
    let item = sqlx::query_as::<_, NewsRow>(
        "SELECT n.id::text AS id,n.slug,coalesce(t.title,n.title) AS title,coalesce(t.summary,n.excerpt) AS excerpt,'' AS content_md,coalesce(t.body_html,n.content_html) AS content_html,
                to_char(published_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY') AS date,'' AS rss_date
         FROM site_news n LEFT JOIN public_locale_ready t ON NOT t.on_docs AND t.path='/news/'||n.slug AND t.lang=$2
         WHERE n.slug=$1 AND published_at<=now()",
    ).bind(&slug).bind(&lang).fetch_optional(&state.db).await?;
    let Some(item)=item else{return crate::recovery::historical(&state,false,&format!("/news/{slug}"),&lang).await;};
    Ok(HtmlTemplate(NewsTemplate {
        lang,
        items: vec![NewsItem::from(item)],
        article: true,
    }).into_response())
}

fn xml(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

pub async fn feed(State(state): State<AppState>, headers: HeaderMap) -> Result<impl IntoResponse, AppError> {
    let base = state.config.primary_origin.as_str();
    let mut body = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><rss version=\"2.0\"><channel><title>Новости Мира OpenCart</title><link>{}news</link><description>Изменения маркетплейса</description>",
        xml(base)
    );
    for item in published(&state,"ru").await?.into_iter().take(30) {
        use std::fmt::Write;
        let url = xml(&format!("{base}news/{}", item.slug));
        let _ = write!(
            body,
            "<item><title>{}</title><link>{url}</link><guid>{url}</guid><description>{}</description><pubDate>{} GMT</pubDate></item>",
            xml(&item.title),
            xml(&item.excerpt),
            item.rss_date
        );
    }
    body.push_str("</channel></rss>");
    Ok(crate::delivery::public_document(&headers, "application/rss+xml; charset=utf-8", body))
}

#[derive(Deserialize)]
pub struct EditQuery {
    id: Option<Uuid>,
}

pub async fn editor(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Query(query): Query<EditQuery>,
) -> Result<impl IntoResponse, AppError> {
    let items = sqlx::query_as::<_, NewsRow>(
        "SELECT id::text AS id,slug,title,excerpt,content_md,content_html,
                coalesce(to_char(published_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY'),'') AS date,'' AS rss_date
         FROM site_news ORDER BY updated_at DESC LIMIT 100",
    ).fetch_all(&state.db).await?.into_iter().map(NewsItem::from).collect();
    let selected = match query.id {
        Some(id) => NewsItem::from(sqlx::query_as::<_, NewsRow>(
            "SELECT id::text AS id,slug,title,excerpt,content_md,content_html,
                    coalesce(to_char(published_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY'),'') AS date,'' AS rss_date
             FROM site_news WHERE id=$1",
        ).bind(id).fetch_optional(&state.db).await?.ok_or(AppError::NotFound)?),
        None => NewsItem::default(),
    };
    Ok(super::visitor::no_store(HtmlTemplate(AdminNewsTemplate {
        lang,
        items,
        selected,
    })))
}

#[derive(Deserialize)]
pub struct NewsForm {
    id: String,
    slug: String,
    title: String,
    excerpt: String,
    content: String,
    action: String,
}

pub async fn save(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    Form(form): Form<NewsForm>,
) -> Result<Redirect, AppError> {
    let slug = form.slug.trim();
    let title = form.title.trim();
    let excerpt = form.excerpt.trim();
    if slug.len() > 96
        || slug.split('-').any(|part| {
            part.is_empty()
                || !part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
        || title.is_empty()
        || title.chars().count() > 160
        || excerpt.is_empty()
        || excerpt.chars().count() > 350
        || form.content.trim().is_empty()
        || form.content.len() > 60_000
        || !matches!(form.action.as_str(), "draft" | "publish" | "unpublish")
    {
        return Err(AppError::BadRequest(
            "Проверьте адрес, заголовок, анонс и текст новости".into(),
        ));
    }
    let html = super::media::clean_editor_html(&markdown(&form.content));
    let id: Uuid = if form.id.is_empty() {
        sqlx::query_scalar(
            "INSERT INTO site_news (author_id,slug,title,excerpt,content_md,content_html,published_at)
             VALUES ($1,$2,$3,$4,$5,$6,CASE WHEN $7='publish' THEN now() END)
             ON CONFLICT (slug) DO NOTHING RETURNING id",
        ).bind(admin.user_id).bind(slug).bind(title).bind(excerpt).bind(form.content)
            .bind(html).bind(form.action).fetch_optional(&state.db).await?
            .ok_or_else(|| AppError::BadRequest("Адрес уже занят другой новостью".into()))?
    } else {
        let id = Uuid::parse_str(&form.id).map_err(|_| AppError::NotFound)?;
        sqlx::query_scalar(
            "UPDATE site_news SET slug=$2,title=$3,excerpt=$4,content_md=$5,content_html=$6,
                published_at=CASE WHEN $7='publish' THEN coalesce(published_at,now()) END,updated_at=now()
             WHERE id=$1 AND NOT EXISTS (SELECT 1 FROM site_news WHERE slug=$2 AND id<>$1) RETURNING id",
        ).bind(id).bind(slug).bind(title).bind(excerpt).bind(form.content)
            .bind(html).bind(form.action).fetch_optional(&state.db).await?
            .ok_or_else(|| AppError::BadRequest("Проверьте адрес новости".into()))?
    };
    Ok(Redirect::to(&format!("/admin/news?id={id}#preview")))
}

pub(super) fn markdown(content: &str) -> String {
    let mut html = String::new();
    let opts =
        pulldown_cmark::Options::ENABLE_TABLES | pulldown_cmark::Options::ENABLE_STRIKETHROUGH;
    pulldown_cmark::html::push_html(&mut html, pulldown_cmark::Parser::new_ext(content, opts));
    html
}
