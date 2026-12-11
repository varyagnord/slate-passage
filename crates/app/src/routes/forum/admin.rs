use super::*;
use crate::routes::auth;
use axum::{extract::Request, middleware::Next};

#[derive(Clone, Copy)]
pub struct Moderator {
    user_id: Uuid,
    platform_admin: bool,
}

pub async fn require_moderation(
    State(s): State<AppState>,
    mut req: Request,
    next: Next,
) -> Result<Response, AppError> {
    if !req.method().is_safe() {
        require_same_origin(&s, req.headers())?;
    }
    let actor = if let Some(admin) = auth::admin_session(&s, req.headers()).await? {
        Moderator {
            user_id: admin.user_id,
            platform_admin: true,
        }
    } else if let Some(user) = customer::current(&s, req.headers()).await? {
        let permitted:bool=sqlx::query_scalar("SELECT coalesce((SELECT allowed FROM user_permission_overrides WHERE user_id=u.id AND permission_code='community.moderate'),
            EXISTS(SELECT 1 FROM role_permissions WHERE role_code=u.role_code AND permission_code='community.moderate'))
            FROM users u WHERE u.id=$1").bind(user.id).fetch_one(&s.db).await?;
        if !permitted {
            return Err(AppError::Forbidden);
        }
        Moderator {
            user_id: user.id,
            platform_admin: false,
        }
    } else {
        return Ok(session::no_store(Redirect::to("/admin/login")));
    };
    req.extensions_mut().insert(actor);
    Ok(session::no_store(next.run(req).await))
}
#[derive(Default, Deserialize)]
pub struct AdminQuery {
    topic: Option<Uuid>,
    #[serde(default)]
    page: u32,
}
pub async fn editor(
    State(s): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Query(q): Query<AdminQuery>,
    Extension(actor): Extension<Moderator>,
) -> Result<Response, AppError> {
    let cats = sqlx::query_as(
        "SELECT slug,title,description,sort_order FROM forum_categories ORDER BY sort_order,slug",
    )
    .fetch_all(&s.db)
    .await?;
    let page = i64::from(q.page.max(1));
    let mut topics:Vec<(String,String,String,bool,bool,bool)>=sqlx::query_as("SELECT t.id::text,c.title,t.title,t.is_pinned,t.locked,t.hidden FROM forum_topics t JOIN forum_categories c ON c.id=t.category_id ORDER BY t.last_post_at DESC,t.id DESC LIMIT 31 OFFSET $1").bind((page-1)*30).fetch_all(&s.db).await?;
    let more = topics.len() > 30;
    topics.truncate(30);
    let posts = if let Some(id) = q.topic {
        sqlx::query_as("SELECT p.id::text,u.display_name,left(regexp_replace(body_html,'<[^>]*>',' ','g'),800),hidden,is_solution FROM forum_posts p JOIN users u ON u.id=p.author_id WHERE topic_id=$1 ORDER BY p.created_at DESC,p.id DESC LIMIT 31 OFFSET $2").bind(id).bind((page-1)*30).fetch_all(&s.db).await?
    } else {
        vec![]
    };
    let reports=sqlx::query_as("SELECT r.id::text,r.topic_id::text,coalesce(r.post_id::text,''),r.reason FROM forum_reports r WHERE NOT resolved ORDER BY created_at LIMIT 100").fetch_all(&s.db).await?;
    let log=sqlx::query_as("SELECT u.display_name,a.action,to_char(a.created_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI') FROM forum_moderation a JOIN users u ON u.id=a.actor ORDER BY a.created_at DESC LIMIT 20").fetch_all(&s.db).await?;
    let more = if q.topic.is_some() {
        posts.len() > 30
    } else {
        more
    };
    let mut posts = posts;
    posts.truncate(30);
    Ok(HtmlTemplate(view::Moderation {
        lang,
        categories: cats,
        platform_admin: actor.platform_admin,
        topics,
        posts,
        reports,
        log,
        selected: q.topic.map(|id| id.to_string()).unwrap_or_default(),
        page,
        more,
    })
    .into_response())
}
#[derive(Deserialize)]
pub struct Action {
    action: String,
    target: Option<Uuid>,
    #[serde(default)]
    slug: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    position: i32,
}
pub async fn moderate(
    State(s): State<AppState>,
    Extension(admin): Extension<Moderator>,
    Form(f): Form<Action>,
) -> Result<Response, AppError> {
    let mut tx = s.db.begin().await?;
    let mut back = "/admin/forum".to_string();
    let target = match f.action.as_str() {
        "category" => {
            if !id_slug(&f.slug)
                || matches!(f.slug.as_str(), "new" | "preview")
                || !(2..=120).contains(&f.title.trim().chars().count())
                || f.description.chars().count() > 500
            {
                return Err(bad("Проверьте адрес и название раздела"));
            }
            sqlx::query_scalar("INSERT INTO forum_categories(slug,title,description,sort_order) VALUES($1,$2,$3,$4) ON CONFLICT(slug) DO UPDATE SET title=excluded.title,description=excluded.description,sort_order=excluded.sort_order RETURNING id")
            .bind(f.slug).bind(f.title.trim()).bind(f.description.trim()).bind(f.position).fetch_one(&mut *tx).await?
        }
        action => {
            let id = f.target.ok_or(AppError::NotFound)?;
            match action {
                "rename" => {
                    if !(3..=160).contains(&f.title.trim().chars().count()) {
                        return Err(bad("Введите заголовок длиной от 3 до 160 символов"));
                    }
                    sqlx::query("UPDATE forum_topics SET title=$2 WHERE id=$1 RETURNING id")
                        .bind(id)
                        .bind(f.title.trim())
                        .fetch_optional(&mut *tx)
                        .await?
                        .ok_or(AppError::NotFound)?;
                }
                "pin" | "unpin" | "lock" | "unlock" | "hide-topic" | "show-topic" => {
                    sqlx::query("UPDATE forum_topics SET is_pinned=CASE $2 WHEN 'pin' THEN true WHEN 'unpin' THEN false ELSE is_pinned END,
                        locked=CASE $2 WHEN 'lock' THEN true WHEN 'unlock' THEN false ELSE locked END,hidden=CASE $2 WHEN 'hide-topic' THEN true WHEN 'show-topic' THEN false ELSE hidden END WHERE id=$1 RETURNING id")
                        .bind(id).bind(action).fetch_optional(&mut *tx).await?.ok_or(AppError::NotFound)?;
                }
                "hide-post" | "show-post" | "solution" => {
                    let topic:Uuid=sqlx::query_scalar("SELECT t.id FROM forum_topics t JOIN forum_posts p ON p.topic_id=t.id WHERE p.id=$1 FOR UPDATE OF t").bind(id).fetch_optional(&mut *tx).await?.ok_or(AppError::NotFound)?;
                    if action == "solution" {
                        set_solution(&mut tx, topic, id).await?;
                    } else {
                        sqlx::query("UPDATE forum_posts SET hidden=$2,is_solution=is_solution AND NOT $2 WHERE id=$1").bind(id).bind(action=="hide-post").execute(&mut *tx).await?;
                        sqlx::query("UPDATE forum_topics t SET (replies_count,last_post_at)=(SELECT count(*)::int,coalesce(max(created_at),t.created_at) FROM forum_posts p WHERE p.topic_id=t.id AND NOT p.hidden) WHERE t.id=$1").bind(topic).execute(&mut *tx).await?;
                    }
                    back = format!("/admin/forum?topic={topic}");
                }
                "resolve" => {
                    sqlx::query("UPDATE forum_reports SET resolved=true WHERE id=$1 RETURNING id")
                        .bind(id)
                        .fetch_optional(&mut *tx)
                        .await?
                        .ok_or(AppError::NotFound)?;
                }
                _ => return Err(bad("Неизвестное действие")),
            }
            id
        }
    };
    sqlx::query("INSERT INTO forum_moderation(actor,action,target) VALUES($1,$2,$3)")
        .bind(admin.user_id)
        .bind(f.action)
        .bind(target)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Redirect::to(&back).into_response())
}
