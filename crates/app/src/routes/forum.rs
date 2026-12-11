use super::{
    auth::require_same_origin,
    customer,
    session::{self, Kind},
};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    services::docs_markup,
    state::AppState,
};
use axum::{
    Extension, Form,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse, Redirect, Response},
};
use miropencart_templates::{forum as view, locale::path as local};
use serde::Deserialize;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;
pub mod admin;

const PAGE: i64 = 20;
#[derive(Default, Deserialize)]
pub struct Browse {
    #[serde(default)]
    q: String,
    #[serde(default)]
    page: u32,
    #[serde(default)]
    category: String,
}
impl Browse {
    fn number(&self) -> i64 {
        i64::from(self.page.max(1))
    }
}
fn bad(s: &str) -> AppError {
    AppError::BadRequest(s.into())
}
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
fn login(state: &AppState, lang: &str, location: String) -> Result<Response, AppError> {
    session::redirect(
        &local(lang, "/auth/login"),
        Kind::ForumReturn.cookie(state, location, std::time::Duration::from_secs(1800)),
    )
}
async fn categories(state: &AppState, lang: &str) -> Result<Vec<view::Category>, AppError> {
    let rows:Vec<(String,String,String,i64)>=sqlx::query_as("SELECT c.slug,coalesce(l.title,c.title),coalesce(l.summary,c.description),
        (SELECT count(*) FROM forum_topics t WHERE t.category_id=c.id AND NOT hidden)
        FROM forum_categories c LEFT JOIN public_locale_texts l ON NOT l.on_docs AND l.path='/forum/'||c.slug AND l.lang=$1 AND l.revision=md5(jsonb_build_object('title',c.title,'summary',c.description)::text) ORDER BY c.sort_order,c.slug")
        .bind(lang).fetch_all(&state.db).await?;
    Ok(rows
        .into_iter()
        .map(|(slug, title, description, count)| view::Category {
            slug,
            title,
            description,
            count,
        })
        .collect())
}
pub async fn index(
    State(s): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Query(b): Query<Browse>,
) -> Result<Response, AppError> {
    list(&s, lang, None, b).await
}
pub async fn category(
    State(s): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path(c): Path<String>,
    Query(b): Query<Browse>,
) -> Result<Response, AppError> {
    list(&s, lang, Some(c), b).await
}
async fn list(
    s: &AppState,
    lang: String,
    category: Option<String>,
    b: Browse,
) -> Result<Response, AppError> {
    let cats = categories(s, &lang).await?;
    let (title, description) = if let Some(ref slug) = category {
        let c = cats
            .iter()
            .find(|c| &c.slug == slug)
            .ok_or(AppError::NotFound)?;
        (c.title.clone(), c.description.clone())
    } else {
        (String::new(), String::new())
    };
    let q = b.q.trim();
    if q.chars().count() > 128 {
        return Err(bad("Сократите запрос до 128 символов"));
    }
    let rows:Vec<(String,String,String,String,String,i32,bool,bool)>=sqlx::query_as(
        "WITH page AS MATERIALIZED (
            SELECT t.* FROM forum_topics t WHERE NOT t.hidden
            AND ($2::text IS NULL OR t.category_id=(SELECT id FROM forum_categories WHERE slug=$2))
            AND ($3='' OR t.id IN (SELECT id FROM forum_topics WHERE NOT hidden AND search_doc @@ websearch_to_tsquery('simple',$3)
                                 UNION ALL SELECT topic_id FROM forum_posts WHERE NOT hidden AND search_doc @@ websearch_to_tsquery('simple',$3)))
            ORDER BY (t.is_pinned AND $2 IS NOT NULL) DESC,t.last_post_at DESC,t.id DESC LIMIT $4 OFFSET $5)
        SELECT '/forum/'||c.slug||'/'||t.slug,coalesce(l.title,t.title),coalesce(cl.title,c.title),u.display_name,
        to_char(t.last_post_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI'),t.replies_count,
        EXISTS(SELECT 1 FROM forum_posts p WHERE p.topic_id=t.id AND is_solution AND NOT hidden),t.is_pinned
        FROM page t JOIN forum_categories c ON c.id=t.category_id JOIN users u ON u.id=t.author_id
        LEFT JOIN public_locale_texts l ON NOT l.on_docs AND l.path='/forum/'||c.slug||'/'||t.slug AND l.lang=$1 AND l.revision=md5(jsonb_build_object('title',t.title,'html',t.body_html)::text)
        LEFT JOIN public_locale_texts cl ON NOT cl.on_docs AND cl.path='/forum/'||c.slug AND cl.lang=$1 AND cl.revision=md5(jsonb_build_object('title',c.title,'summary',c.description)::text)
        ORDER BY (t.is_pinned AND $2 IS NOT NULL) DESC,t.last_post_at DESC,t.id DESC")
        .bind(&lang).bind(&category).bind(q).bind(PAGE+1).bind((b.number()-1)*PAGE).fetch_all(&s.db).await?;
    if b.number() > 1 && rows.is_empty() { return Err(AppError::NotFound); }
    let more = rows.len() > PAGE as usize;
    let topics = rows
        .into_iter()
        .take(PAGE as usize)
        .map(
            |(path, title, category, author, date, replies, solved, pinned)| view::Summary {
                path,
                title,
                category,
                author,
                date,
                replies,
                solved,
                pinned,
            },
        )
        .collect();
    let page_url = |n: i64| {
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        query.append_pair("page", &n.to_string());
        if !q.is_empty() {
            query.append_pair("q", q);
        }
        format!("?{}", query.finish())
    };
    Ok(HtmlTemplate(view::Listing {
        lang,
        category: category.unwrap_or_default(),
        title,
        description,
        categories: cats,
        topics,
        previous: if b.number() > 1 {
            page_url(b.number() - 1)
        } else {
            String::new()
        },
        next: if more {
            page_url(b.number() + 1)
        } else {
            String::new()
        },
        query: q.into(),
    })
    .into_response())
}
pub async fn compose(
    State(s): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Query(b): Query<Browse>,
    h: HeaderMap,
) -> Result<Response, AppError> {
    let cats = categories(&s, &lang).await?;
    if !b.category.is_empty() && !cats.iter().any(|c| c.slug == b.category) {
        return Err(AppError::NotFound);
    }
    if customer::current(&s, &h).await?.is_none() {
        return login(
            &s,
            &lang,
            if b.category.is_empty() {
                "new".into()
            } else {
                format!("new.{}", b.category)
            },
        );
    }
    let modules = sqlx::query_as(
        "SELECT slug,title FROM modules WHERE status='published' AND NOT is_demo ORDER BY title",
    )
    .fetch_all(&s.db)
    .await?;
    Ok(HtmlTemplate(view::Compose {
        lang,
        categories: cats,
        modules,
        selected: b.category,
        nonce: Uuid::new_v4().to_string(),
    })
    .into_response())
}
type Pair = (String, String);
pub async fn join(
    State(s): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path((c, t)): Path<Pair>,
    h: HeaderMap,
) -> Result<Response, AppError> {
    let intent = format!("reply.{c}.{t}");
    let path = return_path(&intent).ok_or(AppError::NotFound)?;
    if customer::current(&s, &h).await?.is_some() {
        Ok(Redirect::to(&local(&lang, &path)).into_response())
    } else {
        login(&s, &lang, intent)
    }
}
#[derive(Deserialize)]
pub struct Message {
    body: String,
    nonce: Uuid,
    #[serde(default)]
    title: String,
    #[serde(default)]
    category: String,
    #[serde(default)]
    module: String,
}
#[derive(Deserialize)]
pub struct Draft {
    body: String,
}
fn markup(body: &str) -> Result<String, AppError> {
    if body.trim().is_empty() || body.chars().count() > 20000 {
        return Err(bad("Введите сообщение длиной до 20 000 символов"));
    }
    let html = ammonia::Builder::default()
        .rm_tags(&["img"])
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
            ],
        )
        .clean(&docs_markup::markdown(body.trim()))
        .to_string();
    if ammonia::Builder::empty()
        .clean(&html)
        .to_string()
        .trim()
        .is_empty()
    {
        return Err(bad("Добавьте текст сообщения"));
    }
    Ok(html)
}
async fn actor(s: &AppState, h: &HeaderMap) -> Result<Uuid, AppError> {
    require_same_origin(s, h)?;
    Ok(customer::current(s, h)
        .await?
        .ok_or(AppError::Unauthorized)?
        .id)
}
pub async fn preview(
    State(s): State<AppState>,
    h: HeaderMap,
    Form(d): Form<Draft>,
) -> Result<Response, AppError> {
    actor(&s, &h).await?;
    Ok(Html(markup(&d.body)?).into_response())
}
async fn writer<'a>(s: &'a AppState, id: Uuid) -> Result<Transaction<'a, Postgres>, AppError> {
    let mut tx = s.db.begin().await?;
    sqlx::query("SELECT id FROM users WHERE id=$1 FOR UPDATE")
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
    Ok(tx)
}
async fn limited(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    topic: bool,
) -> Result<bool, AppError> {
    let sql = if topic {
        "SELECT count(*)>=6 FROM forum_topics WHERE author_id=$1 AND created_at>now()-interval '1 hour'"
    } else {
        "SELECT count(*)>=40 FROM forum_posts WHERE author_id=$1 AND created_at>now()-interval '1 hour'"
    };
    Ok(sqlx::query_scalar(sql)
        .bind(id)
        .fetch_one(&mut **tx)
        .await?)
}
fn slow() -> Response {
    (
        StatusCode::TOO_MANY_REQUESTS,
        "Лимит публикаций за час исчерпан. Попробуйте позже.",
    )
        .into_response()
}
pub async fn create(
    State(s): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    h: HeaderMap,
    Form(f): Form<Message>,
) -> Result<Response, AppError> {
    let user = actor(&s, &h).await?;
    let title = f.title.trim();
    if !(3..=160).contains(&title.chars().count()) {
        return Err(bad("Заголовок должен содержать от 3 до 160 символов"));
    }
    let html = markup(&f.body)?;
    let mut tx = writer(&s, user).await?;
    let prior:Option<(String,bool)>=sqlx::query_as("SELECT '/forum/'||c.slug||'/'||t.slug,t.hidden FROM forum_topics t JOIN forum_categories c ON c.id=t.category_id WHERE author_id=$1 AND submission=$2").bind(user).bind(f.nonce).fetch_optional(&mut *tx).await?;
    if let Some((path, hidden)) = prior {
        if hidden {
            return Err(AppError::NotFound);
        }
        return Ok(Redirect::to(&local(&lang, &path)).into_response());
    }
    if limited(&mut tx, user, true).await? {
        return Ok(slow());
    }
    let cat: Uuid = sqlx::query_scalar("SELECT id FROM forum_categories WHERE slug=$1")
        .bind(&f.category)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(AppError::NotFound)?;
    let module: Option<Uuid> = if f.module.is_empty() {
        None
    } else {
        Some(
            sqlx::query_scalar(
                "SELECT id FROM modules WHERE slug=$1 AND status='published' AND NOT is_demo",
            )
            .bind(&f.module)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(AppError::NotFound)?,
        )
    };
    let slug = format!("topic-{}", Uuid::now_v7().simple());
    sqlx::query("INSERT INTO forum_topics(category_id,author_id,module_id,slug,source_lang,title,body_html,submission) VALUES($1,$2,$3,$4,$5,$6,$7,$8)").bind(cat).bind(user).bind(module).bind(&slug).bind(&lang).bind(title).bind(html).bind(f.nonce).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Redirect::to(&local(&lang, &format!("/forum/{}/{slug}", f.category))).into_response())
}
#[derive(sqlx::FromRow)]
struct Opening {
    id: Uuid,
    author_id: Uuid,
    title: String,
    html: String,
    author: String,
    date: String,
    category: String,
    module: String,
    module_name: String,
    chapter: Option<String>,
    solution: String,
    locked: bool,
    replies_count: i32,
}
async fn read_thread(
    s: &AppState,
    lang: &str,
    (cat, slug): &Pair,
    viewer: Option<Uuid>,
    page: i64,
) -> Result<view::Thread, AppError> {
    let path = format!("/forum/{cat}/{slug}");
    let row:Opening=sqlx::query_as("SELECT t.id,t.author_id,coalesce(l.title,t.title) title,coalesce(l.body_html,t.body_html) html,u.display_name author,
        to_char(t.created_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI') date,coalesce(cl.title,c.title) category,coalesce(m.slug,'') module,coalesce(m.title,'') module_name,
        first_docs_chapter(m.id,m.slug,$4) chapter,
        coalesce((SELECT p.id::text FROM forum_posts p WHERE p.topic_id=t.id AND is_solution AND NOT hidden),'') solution,t.locked,t.replies_count
        FROM forum_topics t JOIN forum_categories c ON c.id=t.category_id JOIN users u ON u.id=t.author_id LEFT JOIN modules m ON m.id=t.module_id AND m.status='published'
        LEFT JOIN public_locale_texts l ON NOT l.on_docs AND l.path=$3 AND l.lang=$4 AND l.revision=md5(jsonb_build_object('title',t.title,'html',t.body_html)::text)
        LEFT JOIN public_locale_texts cl ON NOT cl.on_docs AND cl.path='/forum/'||c.slug AND cl.lang=$4 AND cl.revision=md5(jsonb_build_object('title',c.title,'summary',c.description)::text)
        WHERE c.slug=$1 AND t.slug=$2 AND NOT t.hidden").bind(cat).bind(slug).bind(&path).bind(lang).fetch_optional(&s.db).await?.ok_or(AppError::NotFound)?;
    let pages = (i64::from(row.replies_count.max(1)) + PAGE - 1) / PAGE;
    if page > pages {return Err(AppError::NotFound);}
    let page = page.max(1);
    let replies:Vec<(String,String,String,String,bool)>=sqlx::query_as("SELECT p.id::text,u.display_name,coalesce(l.body_html,p.body_html),to_char(p.created_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI'),p.is_solution
        FROM forum_posts p JOIN users u ON u.id=p.author_id JOIN forum_topics t ON t.id=p.topic_id LEFT JOIN public_locale_texts l ON NOT l.on_docs AND l.path=$2||'#post-'||p.id AND l.lang=$3 AND l.revision=md5(jsonb_build_object('title',t.title,'html',p.body_html)::text)
        WHERE p.topic_id=$1 AND NOT p.hidden ORDER BY p.created_at,p.id LIMIT $4 OFFSET $5").bind(row.id).bind(&path).bind(lang).bind(PAGE).bind((page-1)*PAGE).fetch_all(&s.db).await?;
    let docs = if let Some(chapter) = row.chapter {
        format!(
            "{}{}",
            s.config.docs_origin.as_str().trim_end_matches('/'),
            local(lang, &format!("/{}/{chapter}", row.module))
        )
    } else {
        String::new()
    };
    Ok(view::Thread {
        snippet: docs_markup::snippet(&row.html),
        category: cat.clone(),
        category_name: row.category,
        title: row.title,
        html: row.html,
        author: row.author,
        date: row.date,
        path,
        locked: row.locked,
        signed_in: viewer.is_some(),
        owner: viewer == Some(row.author_id),
        module: row.module,
        module_name: row.module_name,
        docs,
        solution: row.solution,
        replies: replies
            .into_iter()
            .map(|(id, author, html, date, solution)| view::Reply {
                id,
                author,
                html,
                date,
                solution,
            })
            .collect(),
        count: row.replies_count,
        nonce: Uuid::new_v4().to_string(),
        page,
        pages,
    })
}
async fn show(
    s: &AppState,
    lang: String,
    pair: &Pair,
    h: &HeaderMap,
    page: i64,
) -> Result<Response, AppError> {
    let viewer = customer::current(s, h).await?.map(|u| u.id);
    let t = read_thread(s, &lang, pair, viewer, page).await?;
    Ok(if enhanced(h) {
        HtmlTemplate(view::Discussion { lang, t }).into_response()
    } else {
        HtmlTemplate(view::Topic { lang, t }).into_response()
    })
}
fn enhanced(h: &HeaderMap) -> bool {
    h.get("hx-request").is_some_and(|v| v == "true")
}
pub async fn topic(
    State(s): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path(pair): Path<Pair>,
    Query(b): Query<Browse>,
    h: HeaderMap,
) -> Result<Response, AppError> {
    match show(&s, lang.clone(), &pair, &h, b.number()).await {
        Err(AppError::NotFound) => {
            let category: Option<String>=sqlx::query_scalar("SELECT coalesce(l.title,c.title) FROM forum_categories c
                LEFT JOIN public_locale_ready l ON NOT l.on_docs AND l.path='/forum/'||c.slug AND l.lang=$2 WHERE c.slug=$1")
                .bind(&pair.0).bind(&lang).fetch_optional(&s.db).await?;
            let mut response=StatusCode::NOT_FOUND.into_response();
            if let Some(label)=category {
                response.extensions_mut().insert(crate::recovery::Nearby(vec![miropencart_templates::recovery::Link{
                    url:local(&lang,&format!("/forum/{}",pair.0)),label
                }]));
            }
            Ok(response)
        }
        other=>other
    }
}
async fn lock_topic(
    tx: &mut Transaction<'_, Postgres>,
    (cat, slug): &Pair,
) -> Result<(Uuid, Uuid, bool), AppError> {
    sqlx::query_as("SELECT t.id,t.author_id,t.locked FROM forum_topics t JOIN forum_categories c ON c.id=t.category_id WHERE c.slug=$1 AND t.slug=$2 AND NOT t.hidden FOR UPDATE OF t")
        .bind(cat).bind(slug).fetch_optional(&mut **tx).await?.ok_or(AppError::NotFound)
}
async fn post_position(s: &AppState, (cat, slug): &Pair, id: Uuid) -> Result<i64, AppError> {
    let count:i64=sqlx::query_scalar("SELECT (SELECT count(*) FROM forum_posts x WHERE x.topic_id=t.id AND NOT x.hidden AND (x.created_at,x.id)<(p.created_at,p.id))
        FROM forum_posts p JOIN forum_topics t ON t.id=p.topic_id JOIN forum_categories c ON c.id=t.category_id
        WHERE p.id=$1 AND c.slug=$2 AND t.slug=$3 AND NOT t.hidden AND NOT p.hidden").bind(id).bind(cat).bind(slug).fetch_optional(&s.db).await?.ok_or(AppError::NotFound)?;
    Ok(count / PAGE + 1)
}
async fn after_post(
    s: &AppState,
    lang: String,
    pair: &Pair,
    h: &HeaderMap,
    id: Uuid,
) -> Result<Response, AppError> {
    let page = post_position(s, pair, id).await?;
    let url = local(
        &lang,
        &format!("/forum/{}/{}?page={page}#post-{id}", pair.0, pair.1),
    );
    if enhanced(h) {
        let mut r = show(s, lang, pair, h, page).await?;
        r.headers_mut()
            .insert("hx-push-url", url.parse().map_err(|_| AppError::NotFound)?);
        Ok(r)
    } else {
        Ok(Redirect::to(&url).into_response())
    }
}
pub async fn permalink(
    State(s): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path((cat, t, id)): Path<(String, String, Uuid)>,
) -> Result<Response, AppError> {
    after_post(&s, lang, &(cat, t), &HeaderMap::new(), id).await
}
pub async fn reply(
    State(s): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path(pair): Path<Pair>,
    h: HeaderMap,
    Form(f): Form<Message>,
) -> Result<Response, AppError> {
    let user = actor(&s, &h).await?;
    let html = markup(&f.body)?;
    let mut tx = writer(&s, user).await?;
    let (topic, _, locked) = lock_topic(&mut tx, &pair).await?;
    let previous: Option<(Uuid, Uuid, bool)> = sqlx::query_as(
        "SELECT id,topic_id,hidden FROM forum_posts WHERE author_id=$1 AND submission=$2",
    )
    .bind(user)
    .bind(f.nonce)
    .fetch_optional(&mut *tx)
    .await?;
    let id = if let Some((id, old_topic, hidden)) = previous {
        if hidden || old_topic != topic {
            return Err(bad("Обновите форму перед публикацией"));
        }
        id
    } else {
        if locked {
            return Err(bad("Обсуждение закрыто"));
        }
        if limited(&mut tx, user, false).await? {
            return Ok(slow());
        }
        let (id,):(Uuid,)=sqlx::query_as("INSERT INTO forum_posts(topic_id,author_id,source_lang,body_html,submission) VALUES($1,$2,$3,$4,$5) RETURNING id").bind(topic).bind(user).bind(&lang).bind(html).bind(f.nonce).fetch_one(&mut *tx).await?;
        sqlx::query("UPDATE forum_topics SET replies_count=replies_count+1,last_post_at=greatest(last_post_at,(SELECT created_at FROM forum_posts WHERE id=$2)) WHERE id=$1").bind(topic).bind(id).execute(&mut *tx).await?;
        id
    };
    tx.commit().await?;
    after_post(&s, lang, &pair, &h, id).await
}
#[derive(Deserialize)]
pub struct Choice {
    post: Uuid,
}
async fn set_solution(
    tx: &mut Transaction<'_, Postgres>,
    topic: Uuid,
    post: Uuid,
) -> Result<(), AppError> {
    sqlx::query("UPDATE forum_posts SET is_solution=false WHERE topic_id=$1 AND is_solution")
        .bind(topic)
        .execute(&mut **tx)
        .await?;
    let r = sqlx::query(
        "UPDATE forum_posts SET is_solution=true WHERE topic_id=$1 AND id=$2 AND NOT hidden",
    )
    .bind(topic)
    .bind(post)
    .execute(&mut **tx)
    .await?;
    if r.rows_affected() != 1 {
        return Err(AppError::NotFound);
    }
    Ok(())
}
pub async fn solution(
    State(s): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path(pair): Path<Pair>,
    h: HeaderMap,
    Form(f): Form<Choice>,
) -> Result<Response, AppError> {
    let user = actor(&s, &h).await?;
    let mut tx = s.db.begin().await?;
    let (t, owner, _) = lock_topic(&mut tx, &pair).await?;
    if owner != user {
        return Err(AppError::Forbidden);
    }
    set_solution(&mut tx, t, f.post).await?;
    tx.commit().await?;
    after_post(&s, lang, &pair, &h, f.post).await
}
#[derive(Deserialize)]
pub struct Report {
    post: Option<Uuid>,
    reason: String,
}
pub async fn report(
    State(s): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path(pair): Path<Pair>,
    h: HeaderMap,
    Form(f): Form<Report>,
) -> Result<Response, AppError> {
    let user = actor(&s, &h).await?;
    if !(3..=500).contains(&f.reason.trim().chars().count()) {
        return Err(bad("Опишите причину жалобы, от 3 до 500 символов"));
    }
    let mut tx = writer(&s, user).await?;
    let (t, _, _) = lock_topic(&mut tx, &pair).await?;
    let recent:i64=sqlx::query_scalar("SELECT count(*) FROM forum_reports WHERE reporter=$1 AND created_at>now()-interval '1 hour'").bind(user).fetch_one(&mut *tx).await?;
    if recent >= 12 {
        return Ok(slow());
    }
    if let Some(id) = f.post {
        sqlx::query("SELECT id FROM forum_posts WHERE id=$1 AND topic_id=$2 AND NOT hidden")
            .bind(id)
            .bind(t)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(AppError::NotFound)?;
    }
    sqlx::query("INSERT INTO forum_reports(reporter,topic_id,post_id,reason) VALUES($1,$2,$3,$4) ON CONFLICT DO NOTHING").bind(user).bind(t).bind(f.post).bind(f.reason.trim()).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Redirect::to(&local(
        &lang,
        &format!("/forum/{}/{}?reported=1#reported", pair.0, pair.1),
    ))
    .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn login_destinations_are_scoped_to_the_forum() {
        assert_eq!(
            return_path("reply.payments-law.tbank-test-payment").as_deref(),
            Some("/forum/payments-law/tbank-test-payment#answer")
        );
        assert_eq!(
            return_path("new.ocstore-3").as_deref(),
            Some("/forum/new?category=ocstore-3")
        );
        for other in [
            "",
            "new/",
            "reply/a",
            "new/a?b",
            "//example.org",
            "reply/../b",
            "new/a/b",
        ] {
            assert!(return_path(other).is_none());
        }
    }
    #[test]
    fn code_remains_text_and_markdown_is_rendered() {
        let html = markup("**Статус**\n\n```xml\n<order/>\n```").unwrap();
        assert!(
            html.contains("<strong>Статус</strong>")
                && html.contains("language-xml")
                && html.contains("&lt;order/&gt;")
        );
        assert!(markup("   ").is_err());
        assert!(markup(&"a".repeat(20001)).is_err());
    }
}
