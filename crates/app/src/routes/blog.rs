use axum::{
    Form, Json,
    extract::{Extension, Path, Query, State},
    http::HeaderMap,
    response::{IntoResponse, Redirect},
};
use miropencart_templates::{
    AdminBlogTemplate, AuthorProfileModule, BlogArticleTemplate, BlogListItem, BlogTemplate, Kopecks,
};
use serde::Deserialize;
use uuid::Uuid;

use super::auth::AdminSession;
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::{ActiveLang, is_supported},
    services::{ai_provider, ai_service},
    state::AppState,
};

pub async fn index(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
) -> Result<impl IntoResponse, AppError> {
    let key = format!(
        "blog:index:{}:{}:{lang}",
        state.cache.content_epoch(),
        state.cache.locale_epoch()
    );
    let db = state.db.clone();
    let lang_q = lang.clone();
    let cached = state
        .cache
        .get_or_load::<Vec<(String, String, String, String)>, _, _>(
            key,
            |rows| (rows.len() * 256 + 128) as u32,
            move || async move {
                let rows: Vec<(String, String, String, String)> = sqlx::query_as(
                    "SELECT p.slug, coalesce(t_req.title, t_src.title), coalesce(t_req.summary, t_src.excerpt),
                            to_char(p.published_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY')
                     FROM blog_posts p
                     JOIN blog_post_translations t_src ON t_src.post_id = p.id AND t_src.lang = p.source_lang
                     LEFT JOIN public_locale_ready t_req ON NOT t_req.on_docs AND t_req.path='/blog/'||p.slug AND t_req.lang=$1
                     WHERE p.is_published AND p.published_at <= now() AND ($1='ru' OR p.source_lang=$1 OR t_req.lang IS NOT NULL)
                     ORDER BY p.published_at DESC, p.slug",
                )
                .bind(&lang_q)
                .fetch_all(&db)
                .await?;
                Ok(rows)
            },
        )
        .await?;
    let posts = cached
        .iter()
        .cloned()
        .map(|(slug, title, excerpt, published)| BlogListItem {
            slug,
            title,
            excerpt,
            published,
        })
        .collect();
    Ok(HtmlTemplate(BlogTemplate { lang, posts }))
}

#[derive(Clone, sqlx::FromRow)]
struct Article {
    post_id: Uuid,
    article_lang: String,
    title: String,
    excerpt: String,
    content: String,
    published: String,
    published_iso: String,
    modified_iso: String,
    author: String,
    author_slug: String,
}

#[derive(Clone, sqlx::FromRow)]
struct LinkedModuleRow {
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

#[derive(Clone)]
struct CachedBlogArticle {
    article_lang: String,
    title: String,
    excerpt: String,
    content: String,
    published: String,
    author: String,
    author_slug: String,
    blog_posting_json: String,
    linked_rows: Vec<LinkedModuleRow>,
}

pub async fn detail(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path(slug): Path<String>,
) -> Result<impl IntoResponse, AppError> {
    let key = format!(
        "blog:detail:{}:{}:{}:{lang}:{slug}",
        state.cache.content_epoch(),
        state.cache.catalog_epoch(),
        state.cache.locale_epoch()
    );
    let db = state.db.clone();
    let origin = state.config.primary_origin.as_str().trim_end_matches('/').to_owned();
    let slug_q = slug.clone();
    let lang_q = lang.clone();
    let cached = state
        .cache
        .get_or_load::<Option<CachedBlogArticle>, _, _>(
            key,
            |opt| {
                opt.as_ref().map_or(64, |a| {
                    (a.content.len() + a.blog_posting_json.len() + a.linked_rows.len() * 256 + 256)
                        .min(u32::MAX as usize) as u32
                })
            },
            move || async move {
                let article: Option<Article> = sqlx::query_as(
                    "SELECT p.id AS post_id,
                            coalesce(t_req.lang,t_src.lang) AS article_lang,
                            coalesce(t_req.title,t_src.title) AS title,
                            coalesce(t_req.summary,t_src.excerpt) AS excerpt,
                            coalesce(t_req.body_html,t_src.content_html) AS content,
                            to_char(p.published_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY') AS published,
                            to_char(p.published_at AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS published_iso,
                            to_char(greatest(p.updated_at, coalesce(lt.updated_at, p.updated_at)) AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS modified_iso,
                            CASE WHEN u.username='alfa_it' THEN 'OpenCarter' ELSE u.display_name END AS author,
                            CASE WHEN u.is_seller AND u.seller_status='approved' AND NOT u.is_anonymized THEN coalesce(u.author_slug,'') ELSE '' END AS author_slug
                     FROM blog_posts p JOIN users u ON u.id=p.author_id
                     JOIN blog_post_translations t_src ON t_src.post_id=p.id AND t_src.lang=p.source_lang
                     LEFT JOIN public_locale_ready t_req ON NOT t_req.on_docs AND t_req.path='/blog/'||p.slug AND t_req.lang=$2
                     LEFT JOIN public_locale_texts lt ON NOT lt.on_docs AND lt.path='/blog/'||p.slug AND lt.lang=$2
                     WHERE p.slug=$1 AND p.is_published AND p.published_at <= now()",
                )
                .bind(&slug_q)
                .bind(&lang_q)
                .fetch_optional(&db)
                .await?;
                let Some(article) = article else {
                    return Ok(None);
                };
                let linked_rows: Vec<LinkedModuleRow> = sqlx::query_as(
                    "SELECT m.slug, coalesce(lt.title, m.title) AS title, coalesce(lt.summary, m.short_summary) AS summary,
                            coalesce(ct.title, c.name_ru) AS category, m.compatible_builds AS builds,
                            CASE WHEN m.is_free THEN 0 ELSE module_public_unit_price(m.id, m.price_kopecks) END AS price_kopecks,
                            m.is_free, m.rating_avg::float8 AS rating, m.reviews_count, m.sales_count
                     FROM blog_post_modules bpm
                     JOIN modules m ON m.id=bpm.module_id
                     JOIN categories c ON c.id=m.category_id
                     LEFT JOIN public_locale_ready lt ON $2<>'ru' AND NOT lt.on_docs AND lt.path='/module/'||m.slug AND lt.lang=$2
                     LEFT JOIN public_locale_ready ct ON $2<>'ru' AND NOT ct.on_docs AND ct.path='/catalog/'||c.slug AND ct.lang=$2
                     WHERE bpm.post_id=$1 AND m.status='published' AND NOT m.is_demo AND ($2='ru' OR lt.lang IS NOT NULL)
                     ORDER BY bpm.sort_order, m.sales_count DESC, m.title",
                )
                .bind(article.post_id)
                .bind(&lang_q)
                .fetch_all(&db)
                .await?;

                let url = format!("{origin}{}", miropencart_templates::locale::path(&lang_q, &format!("/blog/{slug_q}")));
                let mut author_obj = serde_json::json!({
                    "@type": "Person",
                    "name": article.author
                });
                if !article.author_slug.is_empty() {
                    author_obj["url"] = serde_json::Value::String(format!(
                        "{origin}{}",
                        miropencart_templates::locale::path(&lang_q, &format!("/authors/{}", article.author_slug))
                    ));
                }
                let blog_posting_json = serde_json::json!({
                    "@context": "https://schema.org",
                    "@type": "BlogPosting",
                    "headline": article.title,
                    "description": article.excerpt,
                    "url": url,
                    "mainEntityOfPage": { "@type": "WebPage", "@id": url },
                    "inLanguage": article.article_lang,
                    "datePublished": article.published_iso,
                    "dateModified": article.modified_iso,
                    "author": author_obj,
                    "publisher": {
                        "@type": "Organization",
                        "name": "Мир OpenCart",
                        "url": origin,
                        "logo": {
                            "@type": "ImageObject",
                            "url": format!("{origin}/static/brand-logo-512.png"),
                            "width": 512,
                            "height": 512
                        }
                    },
                    "image": format!("{origin}/static/brand-logo-512.png")
                })
                .to_string()
                .replace('<', "\\u003c");

                Ok(Some(CachedBlogArticle {
                    article_lang: article.article_lang,
                    title: article.title,
                    excerpt: article.excerpt,
                    content: ammonia::clean(&article.content),
                    published: article.published,
                    author: article.author,
                    author_slug: article.author_slug,
                    blog_posting_json,
                    linked_rows,
                }))
            },
        )
        .await?;

    let Some(article) = (*cached).clone() else {
        return crate::recovery::historical(&state, false, &format!("/blog/{slug}"), &lang).await;
    };

    let related_modules = article
        .linked_rows
        .into_iter()
        .map(|row| AuthorProfileModule {
            slug: row.slug,
            title: row.title,
            summary: row.summary,
            category: row.category,
            builds_label: miropencart_templates::locale::translate(&lang, &super::catalog::card_builds(&row.builds)).to_owned(),
            price: Kopecks(if row.is_free { 0 } else { row.price_kopecks }),
            rating: row.rating,
            reviews_count: row.reviews_count,
            sales_count: row.sales_count,
        })
        .collect();

    Ok(HtmlTemplate(BlogArticleTemplate {
        lang,
        article_lang: article.article_lang,
        title: article.title,
        excerpt: article.excerpt,
        content: article.content,
        published: article.published,
        author: article.author,
        author_slug: article.author_slug,
        blog_posting_json: article.blog_posting_json,
        related_modules,
    }).into_response())
}

#[derive(Deserialize)]
pub struct DraftQuery {
    draft: Option<Uuid>,
    post: Option<Uuid>,
}

pub async fn editor(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Extension(admin): Extension<AdminSession>,
    Query(query): Query<DraftQuery>,
) -> Result<impl IntoResponse, AppError> {
    let (drafts, settings, posts, module_options) = tokio::try_join!(
        async {
            sqlx::query_as::<_, (Uuid, String, String)>(
                "SELECT id,topic,status FROM ai_blog_drafts
                 WHERE author_id=$1 ORDER BY created_at DESC LIMIT 30",
            )
            .bind(admin.user_id)
            .fetch_all(&state.db)
            .await
            .map_err(AppError::from)
        },
        async { ai_provider::settings(&state).await.map_err(AppError::from) },
        async {
            sqlx::query_as::<_, (Uuid, String)>(
                "SELECT p.id,t.title FROM blog_posts p
                 JOIN blog_post_translations t ON t.post_id=p.id AND t.lang=p.source_lang
                 WHERE p.is_published ORDER BY p.updated_at DESC,p.id LIMIT 50",
            )
            .fetch_all(&state.db)
            .await
            .map_err(AppError::from)
        },
        async {
            sqlx::query_as::<_, (String, String)>(
                "SELECT slug,title FROM modules WHERE status='published' ORDER BY title",
            )
            .fetch_all(&state.db)
            .await
            .map_err(AppError::from)
        },
    )?;
    let mut view = AdminBlogTemplate {
        lang,
        ai_enabled: settings.drafts,
        assistant_enabled: settings.writing,
        posts: posts.into_iter().map(|(id,title)| (id.to_string(),title)).collect(),
        post_id: String::new(),
        post_slug: String::new(),
        post_revision: String::new(),
        module_options,
        selected_modules: vec![],
        drafts: drafts
            .into_iter()
            .map(|(id, topic, status)| (id.to_string(), topic, status))
            .collect(),
        draft_id: String::new(),
        draft_lang: "ru".into(),
        draft_title: String::new(),
        draft_excerpt: String::new(),
        draft_content: String::new(),
    };
    if let Some(id) = query.post {
        let (post_opt, selected) = tokio::try_join!(
            async {
                sqlx::query_as::<_, (String, String, String, String, String, String)>(
                    "SELECT p.slug,(extract(epoch FROM p.updated_at)*1000000)::bigint::text,
                            p.source_lang,t.title,t.excerpt,coalesce(t.content_source,t.content_html)
                     FROM blog_posts p JOIN blog_post_translations t
                     ON t.post_id=p.id AND t.lang=p.source_lang WHERE p.id=$1 AND p.is_published",
                )
                .bind(id)
                .fetch_optional(&state.db)
                .await
                .map_err(AppError::from)
            },
            async {
                sqlx::query_scalar::<_, String>(
                    "SELECT m.slug FROM blog_post_modules bpm JOIN modules m ON m.id=bpm.module_id
                     WHERE bpm.post_id=$1 ORDER BY bpm.sort_order, m.title",
                )
                .bind(id)
                .fetch_all(&state.db)
                .await
                .map_err(AppError::from)
            },
        )?;
        let (slug, revision, lang, title, excerpt, body) = post_opt.ok_or(AppError::NotFound)?;
        view.post_id = id.to_string();
        view.post_slug = slug;
        view.post_revision = revision;
        view.draft_lang = lang;
        view.draft_title = title;
        view.draft_excerpt = excerpt;
        view.draft_content = body;
        view.selected_modules = selected;
    } else if let Some(id) = query.draft {
        let (lang, body): (String,sqlx::types::Json<crate::services::blog_drafts::DraftContent>) =
            sqlx::query_as("SELECT source_lang,content FROM ai_blog_drafts WHERE id=$1 AND author_id=$2 AND status='ready'")
            .bind(id).bind(admin.user_id).fetch_optional(&state.db).await?.ok_or(AppError::NotFound)?;
        view.draft_id = id.to_string();
        view.draft_lang = lang;
        view.draft_title = body.0.title;
        view.draft_excerpt = body.0.excerpt;
        view.draft_content = body.0.content;
    }
    Ok(HtmlTemplate(view))
}

#[derive(Deserialize)]
pub struct StartDraft {
    topic: String,
    source_lang: String,
    module: String,
}

pub async fn start_draft(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    Form(form): Form<StartDraft>,
) -> Result<Redirect, AppError> {
    if !crate::services::ai_provider::settings(&state).await?.drafts {
        return Err(AppError::NotFound);
    }
    let topic = form.topic.trim();
    if topic.is_empty()
        || topic.chars().count() > 800
        || !is_supported(&form.source_lang)
        || form.module.len() > 100
    {
        return Err(AppError::BadRequest(
            "Укажите тему черновика и язык.".into(),
        ));
    }
    let mut tx = state.db.begin().await?;
    sqlx::query("SELECT id FROM users WHERE id=$1 FOR UPDATE")
        .bind(admin.user_id)
        .execute(&mut *tx)
        .await?;
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM ai_blog_drafts WHERE author_id=$1 AND status='queued')",
    )
    .bind(admin.user_id)
    .fetch_one(&mut *tx)
    .await?;
    if exists {
        return Err(AppError::BadRequest(
            "Дождитесь готовности предыдущего черновика.".into(),
        ));
    }
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO ai_blog_drafts (author_id,topic,source_lang) VALUES ($1,$2,$3) RETURNING id",
    )
    .bind(admin.user_id)
    .bind(topic)
    .bind(form.source_lang)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO background_jobs(job_type,payload) VALUES ('ai_blog_draft',$1)")
        .bind(serde_json::json!({"draft":id,"module":form.module}))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Redirect::to("/admin/blog#drafts"))
}

pub async fn save_draft(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    Form(form): Form<PublishBlogForm>,
) -> Result<Redirect, AppError> {
    let draft = form.draft_id.ok_or(AppError::NotFound)?;
    let content = crate::services::blog_drafts::DraftContent {
        title: form.title,
        excerpt: form.excerpt,
        content: form.content,
    };
    if !content.valid() || !is_supported(&form.source_lang) {
        return Err(AppError::BadRequest("Проверьте текст черновика.".into()));
    }
    let result = sqlx::query(
        "UPDATE ai_blog_drafts SET content=$3,source_lang=$4
        WHERE id=$1 AND author_id=$2 AND status='ready'",
    )
    .bind(draft)
    .bind(admin.user_id)
    .bind(sqlx::types::Json(content))
    .bind(form.source_lang)
    .execute(&state.db)
    .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::NotFound);
    }
    Ok(Redirect::to(&format!("/admin/blog?draft={draft}")))
}

#[derive(Deserialize)]
pub struct PublishBlogForm {
    draft_id: Option<Uuid>,
    slug: String,
    source_lang: String,
    title: String,
    excerpt: String,
    content: String,
}

#[derive(Deserialize)]
pub struct EditBlogForm {
    revision: i64,
    title: String,
    excerpt: String,
    content: String,
}

fn render_body(content: &str) -> String {
    let mut html = String::new();
    use pulldown_cmark::{Options, Parser, html};
    html::push_html(&mut html, Parser::new_ext(content, Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH));
    super::media::clean_editor_html(&html)
}

fn article_fields(title: &str, excerpt: &str, content: &str) -> Result<String, AppError> {
    if title.trim().is_empty() || title.trim().chars().count() > 160
        || excerpt.trim().is_empty() || excerpt.trim().chars().count() > 350
        || content.trim().is_empty() || content.len() > 60_000
    {
        return Err(AppError::BadRequest("Заполните заголовок, анонс и текст статьи".into()));
    }
    let html = render_body(content);
    if html.trim().is_empty() { return Err(AppError::BadRequest("Текст статьи пуст".into())); }
    Ok(html)
}

struct ParsedBlogForm {
    draft_id: Option<Uuid>,
    slug: String,
    source_lang: String,
    revision: Option<i64>,
    title: String,
    excerpt: String,
    content: String,
    module_slugs: Vec<String>,
}

fn parse_blog_form(raw: &str) -> Result<ParsedBlogForm, AppError> {
    let mut draft_id = None;
    let mut slug = String::new();
    let mut source_lang = String::new();
    let mut revision = None;
    let mut title = String::new();
    let mut excerpt = String::new();
    let mut content = String::new();
    let mut module_slugs = Vec::new();
    for (k, v) in url::form_urlencoded::parse(raw.as_bytes()) {
        match k.as_ref() {
            "draft_id" if !v.is_empty() => {
                draft_id = Some(Uuid::parse_str(v.as_ref()).map_err(|_| AppError::BadRequest("Некорректный draft_id".into()))?);
            }
            "slug" => slug = v.into_owned(),
            "source_lang" => source_lang = v.into_owned(),
            "revision" if !v.is_empty() => {
                revision = Some(v.parse::<i64>().map_err(|_| AppError::BadRequest("Некорректная ревизия".into()))?);
            }
            "title" => title = v.into_owned(),
            "excerpt" => excerpt = v.into_owned(),
            "content" => content = v.into_owned(),
            "module_slugs" if !v.trim().is_empty() => {
                let s = v.trim().to_owned();
                if !module_slugs.contains(&s) && module_slugs.len() < 12 {
                    module_slugs.push(s);
                }
            }
            _ => {}
        }
    }
    Ok(ParsedBlogForm {
        draft_id,
        slug,
        source_lang,
        revision,
        title,
        excerpt,
        content,
        module_slugs,
    })
}

async fn save_post_modules(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    post_id: Uuid,
    slugs: &[String],
) -> Result<(), AppError> {
    sqlx::query("DELETE FROM blog_post_modules WHERE post_id=$1")
        .bind(post_id)
        .execute(&mut **tx)
        .await?;
    if !slugs.is_empty() {
        sqlx::query(
            "INSERT INTO blog_post_modules(post_id, module_id, sort_order)
             SELECT $1, m.id, (u.ord - 1)::int
             FROM unnest($2::text[]) WITH ORDINALITY AS u(slug, ord)
             JOIN modules m ON m.slug = u.slug AND m.status = 'published'
             ON CONFLICT (post_id, module_id) DO UPDATE SET sort_order = EXCLUDED.sort_order",
        )
        .bind(post_id)
        .bind(slugs)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

pub async fn edit_post(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    raw: String,
) -> Result<Redirect, AppError> {
    super::auth::require_same_origin(&state, &headers)?;
    let form = parse_blog_form(&raw)?;
    let revision = form.revision.ok_or_else(|| AppError::BadRequest("Отсутствует ревизия статьи".into()))?;
    let html = article_fields(&form.title, &form.excerpt, &form.content)?;
    let translate = ai_provider::configured_translation(&state).await?;
    let mut tx = state.db.begin().await?;
    let (slug, lang): (String, String) = sqlx::query_as(
        "UPDATE blog_posts SET updated_at=clock_timestamp()
         WHERE id=$1 AND is_published AND (extract(epoch FROM updated_at)*1000000)::bigint=$2
         RETURNING slug,source_lang"
    ).bind(id).bind(revision).fetch_optional(&mut *tx).await?.ok_or(AppError::EditConflict)?;
    sqlx::query(
        "UPDATE blog_post_translations SET title=$3,excerpt=$4,content_html=$5,content_source=$6,updated_at=now()
         WHERE post_id=$1 AND lang=$2"
    ).bind(id).bind(&lang).bind(form.title.trim()).bind(form.excerpt.trim()).bind(html).bind(form.content)
        .execute(&mut *tx).await?;
    save_post_modules(&mut tx, id, &form.module_slugs).await?;
    if translate {
        ai_service::enqueue_blog_translations(&mut tx, id, &lang).await?;
    }
    tx.commit().await?;
    state.cache.bump_content();
    Ok(Redirect::to(&format!("/blog/{slug}")))
}

#[derive(Deserialize)]
pub struct PreviewBody { text: String }

pub async fn preview(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<PreviewBody>,
) -> Result<axum::response::Response, AppError> {
    super::auth::require_same_origin(&state, &headers)?;
    if body.text.len() > 60_000 {
        return Err(AppError::BadRequest("Текст слишком длинный для предпросмотра.".into()));
    }
    Ok(super::visitor::no_store(Json(serde_json::json!({"html":render_body(&body.text)}))))
}

pub async fn publish_post(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    raw: String,
) -> Result<Redirect, AppError> {
    let form = parse_blog_form(&raw)?;
    let slug = form.slug.trim();
    if slug.is_empty()
        || slug.len() > 96
        || slug.split('-').any(|part| {
            part.is_empty()
                || !part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
    {
        return Err(AppError::BadRequest(
            "Адрес статьи должен состоять из латинских строчных букв, цифр и дефисов".into(),
        ));
    }
    let title = form.title.trim();
    let excerpt = form.excerpt.trim();
    if !is_supported(&form.source_lang) {
        return Err(AppError::BadRequest(
            "Заполните заголовок, анонс, язык и текст статьи".into(),
        ));
    }
    let html = article_fields(title, excerpt, &form.content)?;

    let mut tx = state.db.begin().await?;
    if let Some(draft) = form.draft_id {
        let changed = sqlx::query("UPDATE ai_blog_drafts SET status='published' WHERE id=$1 AND author_id=$2 AND status='ready'")
            .bind(draft).bind(admin.user_id).execute(&mut *tx).await?;
        if changed.rows_affected() == 0 {
            return Err(AppError::NotFound);
        }
    }
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO blog_posts (author_id, slug, source_lang) VALUES ($1,$2,$3)
         ON CONFLICT (slug) DO NOTHING RETURNING id",
    )
    .bind(admin.user_id)
    .bind(slug)
    .bind(&form.source_lang)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| AppError::BadRequest("Такой адрес статьи уже используется".into()))?;
    sqlx::query(
        "INSERT INTO blog_post_translations (post_id,lang,title,excerpt,content_html,content_source)
         VALUES ($1,$2,$3,$4,$5,$6)",
    )
    .bind(id)
    .bind(&form.source_lang)
    .bind(title)
    .bind(excerpt)
    .bind(html)
    .bind(form.content)
    .execute(&mut *tx)
    .await?;
    save_post_modules(&mut tx, id, &form.module_slugs).await?;
    if crate::services::ai_provider::configured_translation(&state).await? {
        ai_service::enqueue_blog_translations(&mut tx, id, &form.source_lang).await?;
    }
    tx.commit().await?;
    state.cache.bump_content();
    Ok(Redirect::to(&format!("/blog/{slug}")))
}
