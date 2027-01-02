use axum::{
    Form,
    extract::{Extension, Path, Query, State},
    http::HeaderMap,
    response::{IntoResponse, Redirect},
};
use miropencart_templates::{AdminNewsTemplate, NewsItem, NewsTemplate};
use serde::Deserialize;
use uuid::Uuid;

use super::{auth::AdminSession, blog};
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
        related_modules: vec![], recommended: false,
        news_article_json: String::new(),
    }))
}

#[derive(Clone, sqlx::FromRow)]
struct NewsRow {
    id: String,
    slug: String,
    title: String,
    excerpt: String,
    content_md: String,
    content_html: String,
    date: String,
    rss_date: String,
    published_iso: String,
    modified_iso: String,
    publish_tg: bool,
    publish_max: bool,
    publish_vk: bool,
    publish_dzen_rss: bool,
    cover_url: String,
    dzen_category: String,
    tags_csv: String,
}
impl From<NewsRow> for NewsItem {
    fn from(row: NewsRow) -> Self {
        Self {
            id: row.id,
            slug: row.slug,
            title: row.title,
            excerpt: row.excerpt,
            content_md: row.content_md,
            content_html: crate::services::article_markup::clean(&row.content_html),
            date: row.date,
            rss_date: row.rss_date,
            published_iso: row.published_iso,
            modified_iso: row.modified_iso,
            publish_tg: row.publish_tg,
            publish_max: row.publish_max,
            publish_vk: row.publish_vk,
            publish_dzen_rss: row.publish_dzen_rss,
            cover_url: row.cover_url,
            dzen_category: row.dzen_category,
            tags_csv: row.tags_csv,
        }
    }
}

async fn published(state: &AppState, lang: &str) -> Result<Vec<NewsItem>, AppError> {
    let key = format!(
        "news:list:{}:{}:{lang}",
        state.cache.content_epoch(),
        state.cache.locale_epoch()
    );
    let db = state.db.clone();
    let lang_q = lang.to_owned();
    let cached = state
        .cache
        .get_or_load::<Vec<NewsRow>, _, _>(
            key,
            |rows| (rows.len() * 384 + 128) as u32,
            move || async move {
                let rows: Vec<NewsRow> = sqlx::query_as(
                    "SELECT n.id::text AS id,n.slug,coalesce(t.title,n.title) AS title,coalesce(t.summary,n.excerpt) AS excerpt,'' AS content_md,'' AS content_html,
                            to_char(published_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY') AS date,
                            to_char(published_at AT TIME ZONE 'UTC','Dy, DD Mon YYYY HH24:MI:SS') AS rss_date,
                            to_char(published_at AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS published_iso,
                            to_char(greatest(n.updated_at, n.published_at) AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS modified_iso,
                            n.publish_tg, n.publish_max, n.publish_vk, n.publish_dzen_rss, n.cover_url, n.dzen_category,
                            array_to_string(n.tags, ', ') AS tags_csv
                     FROM site_news n LEFT JOIN public_locale_ready t ON NOT t.on_docs AND t.path='/news/'||n.slug AND t.lang=$1
                     WHERE published_at<=now() AND ($1='ru' OR t.lang IS NOT NULL) ORDER BY published_at DESC,n.id DESC LIMIT 100",
                )
                .bind(&lang_q)
                .fetch_all(&db)
                .await?;
                Ok(rows)
            },
        )
        .await?;
    Ok(cached.iter().cloned().map(NewsItem::from).collect())
}

pub async fn detail(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path(slug): Path<String>,
) -> Result<impl IntoResponse, AppError> {
    let key = format!(
        "news:detail:{}:{}:{}:{lang}:{slug}",
        state.cache.catalog_epoch(),
        state.cache.content_epoch(),
        state.cache.locale_epoch()
    );
    let db = state.db.clone();
    let origin = state.config.primary_origin.as_str().trim_end_matches('/').to_owned();
    let slug_q = slug.clone();
    let lang_q = lang.clone();
    let cached = state
        .cache
        .get_or_load::<Option<(NewsRow, String, Vec<miropencart_templates::BlogModule>, bool)>, _, _>(
            key,
            |opt| {
                opt.as_ref().map_or(64, |(r, json, modules, _)| {
                    (r.content_html.len() + json.len() + blog::module_bytes(modules) + 256).min(u32::MAX as usize) as u32
                })
            },
            move || async move {
                let item: Option<NewsRow> = sqlx::query_as(
                    "SELECT n.id::text AS id,n.slug,coalesce(t.title,n.title) AS title,coalesce(t.summary,n.excerpt) AS excerpt,'' AS content_md,coalesce(t.body_html,n.content_html) AS content_html,
                            to_char(published_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY') AS date,'' AS rss_date,
                            to_char(published_at AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS published_iso,
                            to_char(greatest(n.updated_at, n.published_at) AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS modified_iso,
                            n.publish_tg, n.publish_max, n.publish_vk, n.publish_dzen_rss, n.cover_url, n.dzen_category,
                            array_to_string(n.tags, ', ') AS tags_csv
                     FROM site_news n LEFT JOIN public_locale_ready t ON NOT t.on_docs AND t.path='/news/'||n.slug AND t.lang=$2
                     WHERE n.slug=$1 AND published_at<=now() AND ($2='ru' OR t.lang IS NOT NULL)",
                )
                .bind(&slug_q)
                .bind(&lang_q)
                .fetch_optional(&db)
                .await?;
                let Some(mut item) = item else {
                    return Ok(None);
                };
                item.content_html = crate::services::article_markup::clean(&item.content_html);
                let url = format!("{origin}{}", miropencart_templates::locale::path(&lang_q, &format!("/news/{slug_q}")));
                let article_image = if item.cover_url.trim().starts_with('/') && !item.cover_url.trim().starts_with("//") {
                    format!("{origin}{}", item.cover_url.trim())
                } else if item.cover_url.trim().starts_with("https://") {
                    item.cover_url.trim().to_owned()
                } else {
                    format!("{origin}/static/brand-logo-512.avif")
                };
                let news_article_json = serde_json::json!({
                    "@context": "https://schema.org",
                    "@type": "NewsArticle",
                    "headline": item.title,
                    "description": item.excerpt,
                    "url": url,
                    "mainEntityOfPage": { "@type": "WebPage", "@id": url },
                    "inLanguage": lang_q,
                    "datePublished": item.published_iso,
                    "dateModified": item.modified_iso,
                    "publisher": {
                        "@type": "Organization",
                        "name": "Мир OpenCart",
                        "url": origin,
                        "logo": {
                            "@type": "ImageObject",
                            "url": format!("{origin}/static/brand-logo-512.avif"),
                            "width": 512,
                            "height": 512
                        }
                    },
                    "image": article_image
                })
                .to_string()
                .replace('<', "\\u003c");
                let id = Uuid::parse_str(&item.id).map_err(anyhow::Error::from)?;
                let (modules, recommended) = blog::picks(
                    &db, blog::ArticleSource::News(id), &lang_q, &item.slug,
                    &item.title, &item.excerpt, &item.content_html,
                ).await?;
                Ok(Some((item, news_article_json, modules, recommended)))
            },
        )
        .await?;

    let Some((row, news_article_json, related_modules, recommended)) = (*cached).clone() else {
        return crate::recovery::historical(&state, false, &format!("/news/{slug}"), &lang).await;
    };

    Ok(HtmlTemplate(NewsTemplate {
        lang,
        items: vec![NewsItem {
            id: row.id,
            slug: row.slug,
            title: row.title,
            excerpt: row.excerpt,
            content_md: row.content_md,
            content_html: row.content_html,
            date: row.date,
            rss_date: row.rss_date,
            published_iso: row.published_iso,
            modified_iso: row.modified_iso,
            publish_tg: row.publish_tg,
            publish_max: row.publish_max,
            publish_vk: row.publish_vk,
            publish_dzen_rss: row.publish_dzen_rss,
            cover_url: row.cover_url,
            dzen_category: row.dzen_category,
            tags_csv: row.tags_csv,
        }],
        article: true,
        related_modules, recommended,
        news_article_json,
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
    let key = format!("news:rss:v1:{}", state.cache.content_epoch());
    let st = state.clone();
    let cached = state
        .cache
        .get_or_load(
            key,
            |s: &String| (s.len() + 64).min(u32::MAX as usize) as u32,
            move || async move {
                let base = st.config.primary_origin.as_str();
                let mut body = format!(
                    "<?xml version=\"1.0\" encoding=\"UTF-8\"?><rss version=\"2.0\"><channel><title>Новости Мира OpenCart</title><link>{}news</link><description>Изменения маркетплейса</description>",
                    xml(base)
                );
                for item in published(&st, "ru").await?.into_iter().take(30) {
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
                Ok(body)
            },
        )
        .await?;
    Ok(crate::delivery::public_document(
        &headers,
        "application/rss+xml; charset=utf-8",
        (*cached).clone(),
    ))
}

#[derive(Deserialize)]
pub struct EditQuery {
    letter: Option<Uuid>,
    id: Option<Uuid>,
}

pub async fn editor(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Extension(admin): Extension<AdminSession>,
    Query(mut query): Query<EditQuery>,
) -> Result<impl IntoResponse, AppError> {
    if let Some(letter) = query.letter {
        query.id = sqlx::query_scalar("SELECT n.id FROM site_news n JOIN editorial_letters l ON l.id=n.origin_letter WHERE l.id=$1 AND l.owner_id=$2")
            .bind(letter).bind(admin.user_id).fetch_optional(&state.db).await?;
        if query.id.is_some() { query.letter=None; }
    }
    let (list_rows, selected_row) = tokio::try_join!(
        async {
            sqlx::query_as::<_, NewsRow>(
                "SELECT id::text AS id,slug,title,excerpt,content_md,content_html,
                        coalesce(to_char(published_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY'),'') AS date,'' AS rss_date,
                        '' AS published_iso,'' AS modified_iso,
                        publish_tg, publish_max, publish_vk, publish_dzen_rss, cover_url, dzen_category,
                        array_to_string(tags, ', ') AS tags_csv
                 FROM site_news ORDER BY updated_at DESC LIMIT 100",
            )
            .fetch_all(&state.db)
            .await
            .map_err(AppError::from)
        },
        async {
            match query.id {
                Some(id) => sqlx::query_as::<_, NewsRow>(
                    "SELECT id::text AS id,slug,title,excerpt,content_md,content_html,
                            coalesce(to_char(published_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY'),'') AS date,'' AS rss_date,
                            '' AS published_iso,'' AS modified_iso,
                            publish_tg, publish_max, publish_vk, publish_dzen_rss, cover_url, dzen_category,
                            array_to_string(tags, ', ') AS tags_csv
                     FROM site_news WHERE id=$1",
                )
                .bind(id)
                .fetch_optional(&state.db)
                .await
                .map_err(AppError::from),
                None => Ok(None),
            }
        },
    )?;
    let items = list_rows.into_iter().map(NewsItem::from).collect();
    let distribution=crate::services::autopublish::dispatch::options(&state.db).await?;
    let dzen_direct=if let Some(id)=query.id {
        sqlx::query_scalar::<_,bool>("SELECT dzen_publish FROM site_news WHERE id=$1").bind(id).fetch_optional(&state.db).await?.unwrap_or(false)
    }else{distribution.mail_dzen=="publish"};
    let selected = if let Some(letter) = query.letter {
        // Read-only prefill. The editor must explicitly publish the form.
        let (sqlx::types::Json(d),cover_url) = sqlx::query_as::<_,(sqlx::types::Json<crate::services::blog_drafts::DraftContent>,String)>(
            "SELECT d.content,d.cover_url FROM editorial_letters l
             JOIN ai_blog_drafts d ON d.id=l.draft_id AND d.author_id=l.owner_id
             JOIN editorial_mailbox m ON m.owner_id=l.owner_id
             JOIN users u ON u.id=m.owner_id AND u.role_code='superadmin' AND NOT u.is_anonymized
             WHERE l.id=$1 AND l.owner_id=$2 AND l.destination='news' AND l.released_post IS NULL AND l.status='done' AND d.status='ready'"
        ).bind(letter).bind(admin.user_id).fetch_optional(&state.db).await?.ok_or(AppError::NotFound)?;
        NewsItem {
            title:d.title,excerpt:d.excerpt,content_md:d.content,cover_url,
            slug:format!("news-{}",letter.simple()),dzen_category:"Технологии".into(),
            publish_tg:distribution.mail_tg,publish_max:distribution.mail_max,publish_vk:distribution.mail_vk,publish_dzen_rss:distribution.mail_dzen!="off",
            ..NewsItem::default()
        }
    } else { match (query.id, selected_row) {
        (Some(_), Some(row)) => NewsItem::from(row),
        (Some(_), None) => return Err(AppError::NotFound),
        (None, _) => NewsItem {
            publish_tg: distribution.mail_tg,
            publish_max: distribution.mail_max,
            publish_vk: distribution.mail_vk,
            publish_dzen_rss: distribution.mail_dzen!="off",
            dzen_category: "Технологии".into(),
            ..NewsItem::default()
        },
    }};
    Ok(super::visitor::no_store(HtmlTemplate(AdminNewsTemplate {
        letter:query.letter.map(|id| id.to_string()).unwrap_or_default(),dzen_direct,lang,
        items,
        selected,
    })))
}

#[derive(Deserialize)]
pub struct NewsForm {
    letter: Option<Uuid>,
    dzen_mode: Option<String>,
    id: String,
    slug: String,
    title: String,
    excerpt: String,
    content: String,
    action: String,
    #[serde(default)]
    publish_tg: Option<String>,
    #[serde(default)]
    publish_max: Option<String>,
    publish_vk: Option<String>,
    #[serde(default)]
    publish_dzen_rss: Option<String>,
    dzen_direct: Option<String>,
    #[serde(default)]
    cover_url: String,
    #[serde(default)]
    dzen_category: String,
    #[serde(default)]
    tags_csv: String,
}

pub async fn save(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    headers: HeaderMap,
    Form(form): Form<NewsForm>,
) -> Result<Redirect, AppError> {
    super::auth::require_same_origin(&state, &headers)?;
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
        || form.cover_url.trim().len() > 400
        || form.dzen_category.trim().chars().count() > 64
        || !matches!(form.action.as_str(), "draft" | "publish" | "unpublish")
    {
        return Err(AppError::BadRequest(
            "Проверьте адрес, заголовок, анонс и текст новости".into(),
        ));
    }
    let publish_tg = form.publish_tg.is_some();
    let publish_vk = form.publish_vk.is_some();
    let publish_max = form.publish_max.is_some();
    let (publish_dzen_rss,direct)=match form.dzen_mode.as_deref() {
        Some("publish") => (true,true),
        Some("draft") => (true,false),
        Some("off") => (false,false),
        None => (form.publish_dzen_rss.is_some(),form.dzen_direct.is_some()),
        _ => return Err(AppError::BadRequest("Выберите режим передачи в Дзен.".into())),
    };
    let cover_url = form.cover_url.trim().to_owned();
    let dzen_category = if form.dzen_category.trim().is_empty() {
        "Технологии".to_owned()
    } else {
        form.dzen_category.trim().to_owned()
    };
    let tags: Vec<String> = form
        .tags_csv
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .take(8)
        .map(str::to_owned)
        .collect();

    let html = crate::services::article_markup::render(&form.content);
    if publish_dzen_rss && form.action=="publish" {
        crate::services::autopublish::dzen::check_media(&state,&cover_url,&html,true).await?;
    }
    let graph = if form.action == "publish" {
        Some(crate::services::autopublish::load_graph_cached(&state).await?)
    } else { None };
    let mut tx = state.db.begin().await?;
    let id: Uuid = if form.id.is_empty() {
        sqlx::query_scalar(
            "INSERT INTO site_news (
                author_id,slug,title,excerpt,content_md,content_html,published_at,
                publish_tg,publish_max,publish_dzen_rss,cover_url,dzen_category,tags,publish_vk,dzen_publish,origin_letter
             )
             VALUES ($1,$2,$3,$4,$5,$6,CASE WHEN $7='publish' THEN now() END,$8,$9,$10,$11,$12,$13,$14,$15,$16)
             ON CONFLICT DO NOTHING RETURNING id",
        )
        .bind(admin.user_id)
        .bind(slug)
        .bind(title)
        .bind(excerpt)
        .bind(&form.content)
        .bind(&html)
        .bind(&form.action)
        .bind(publish_tg)
        .bind(publish_max)
        .bind(publish_dzen_rss)
        .bind(&cover_url)
        .bind(&dzen_category)
        .bind(&tags)
        .bind(publish_vk)
        .bind(publish_dzen_rss && direct)
        .bind(form.letter)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| AppError::BadRequest("Адрес уже занят другой новостью".into()))?
    } else {
        let id = Uuid::parse_str(&form.id).map_err(|_| AppError::NotFound)?;
        sqlx::query_scalar(
            "UPDATE site_news SET slug=$2,title=$3,excerpt=$4,content_md=$5,content_html=$6,
                published_at=CASE WHEN $7='publish' THEN coalesce(published_at,now()) WHEN $7='unpublish' THEN NULL ELSE published_at END,
                publish_tg=$8,publish_max=$9,publish_dzen_rss=$10,cover_url=$11,dzen_category=$12,tags=$13,publish_vk=$14,dzen_publish=$15,
                updated_at=now()
             WHERE id=$1 AND NOT EXISTS (SELECT 1 FROM site_news WHERE slug=$2 AND id<>$1) RETURNING id",
        )
        .bind(id)
        .bind(slug)
        .bind(title)
        .bind(excerpt)
        .bind(&form.content)
        .bind(&html)
        .bind(&form.action)
        .bind(publish_tg)
        .bind(publish_max)
        .bind(publish_dzen_rss)
        .bind(&cover_url)
        .bind(&dzen_category)
        .bind(&tags)
        .bind(publish_vk)
        .bind(publish_dzen_rss && direct)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| AppError::BadRequest("Проверьте адрес новости".into()))?
    };

    // A manual save must keep the association even after a slug edit. The
    // letter and its ready draft are the same locks used by the MAX callback.
    let origin:Option<Uuid>=if form.id.is_empty() { form.letter } else {
        sqlx::query_scalar("SELECT origin_letter FROM site_news WHERE id=$1").bind(id).fetch_one(&mut *tx).await?
    };
    if let Some(letter)=origin {
        let (draft, released)=sqlx::query_as::<_,(Uuid,Option<Uuid>)>("SELECT d.id,l.released_news FROM editorial_letters l
             JOIN ai_blog_drafts d ON d.id=l.draft_id AND d.author_id=l.owner_id
             WHERE l.id=$1 AND l.owner_id=$2 AND l.destination='news' AND l.released_post IS NULL AND l.status='done' AND l.copy_revision IS NULL
             AND (l.released_news=$3 OR (l.released_news IS NULL AND d.status='ready' AND l.art_state<>'pending'))
             FOR UPDATE OF l,d")
            .bind(letter).bind(admin.user_id).bind(id).fetch_optional(&mut *tx).await?.ok_or(AppError::EditConflict)?;
        if released.is_none() {
            sqlx::query("UPDATE editorial_letters SET confirm_id=NULL,confirm_until=NULL,confirm_revision=NULL,art_asked=NULL,art_until=NULL WHERE id=$1")
                .bind(letter).execute(&mut *tx).await?;
            if form.action=="publish" {
                sqlx::query("UPDATE editorial_letters SET released_news=$2,max_due=NULL,note='Новость опубликована в редакции.' WHERE id=$1")
                    .bind(letter).bind(id).execute(&mut *tx).await?;
                sqlx::query("UPDATE ai_blog_drafts SET status='published' WHERE id=$1").bind(draft).execute(&mut *tx).await?;
                sqlx::query("UPDATE editorial_plan SET archived=true WHERE draft_id=$1").bind(draft).execute(&mut *tx).await?;
            }
        }
    }
    let events = if let Some(graph) = graph {
        let origin = state.config.primary_origin.as_str().trim_end_matches('/');
        let canonical_url = format!("{origin}/news/{slug}");
        let source_kind = match sqlx::query_scalar::<_,String>("SELECT kind FROM press_events WHERE news_id=$1").bind(id).fetch_optional(&mut *tx).await?.as_deref(){Some("module_new")=>"module_new",Some("module_release")=>"module_release",_=>"news"};
        crate::services::autopublish::enqueue_event(
            &state, &mut tx, &graph,
            crate::services::autopublish::EnqueueInput {
                source_kind,
                source_id: id,
                category_slug: String::new(),
                title: title.to_owned(),
                excerpt: excerpt.to_owned(),
                canonical_url,
                cover_url,
                tags,
                allow_telegram: publish_tg,
                allow_max: publish_max,
                allow_vk: publish_vk,
                dedupe_suffix: String::new(),
            },
        )
        .await?
    } else if form.action == "unpublish" {
        crate::services::autopublish::cancel_queued_for_source(&mut tx, "news", id).await?
    } else { Vec::new() };
    tx.commit().await?;
    state.cache.bump_content();
    if form.action == "publish" {
        if let Err(err) = crate::services::indexnow::enqueue_path(&state.db, false, &format!("/news/{slug}")).await {
            tracing::warn!(%slug, error = %err, "indexnow enqueue news failed");
        } else {
            crate::services::indexnow::wake();
        }
    }
    for event in events {
        state.chat_hub.publish_autopublish(event);
    }

    Ok(Redirect::to(&format!("/admin/news?id={id}#preview")))
}
