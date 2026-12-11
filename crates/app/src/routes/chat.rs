use axum::{
    Form, Json,
    extract::{Extension, Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Redirect, Response},
};
use miropencart_templates::{AdminChatTemplate, ChatFeedTemplate, CommunityMessage};
use serde::Deserialize;
use uuid::Uuid;

use super::{
    admin::DashboardQuery,
    auth::{AdminSession, require_same_origin},
    visitor,
};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    services::site_flags::CHAT_ENABLED,
    state::AppState,
};

const DISPLAY_SETTING: &str = "community_chat_display";

pub(super) struct ChatSettings {
    pub enabled: bool,
    message_limit: i64,
}

async fn read_settings(state: &AppState) -> sqlx::Result<ChatSettings> {
    let (enabled, message_limit): (bool, i64) = sqlx::query_as(
        "WITH display AS (SELECT (SELECT value FROM site_settings WHERE key = $2) AS value)
         SELECT coalesce((SELECT value = 'true'::jsonb FROM site_settings WHERE key = $1), false),
                CASE WHEN display.value->>'limit' = '50' THEN 50::bigint ELSE 30::bigint END
         FROM display",
    )
    .bind(CHAT_ENABLED)
    .bind(DISPLAY_SETTING)
    .fetch_one(&state.db)
    .await?;
    Ok(ChatSettings {
        enabled,
        message_limit,
    })
}

pub(super) async fn home_settings(state: &AppState) -> Result<ChatSettings, AppError> {
    Ok(read_settings(state).await?)
}

#[derive(serde::Serialize, sqlx::FromRow)]
struct ChatMessage {
    id: Uuid,
    author: String,
    attachment: Option<String>,
    source_lang: String,
    body: String,
    written_at: String,
    translated: bool,
}

#[derive(Clone, Copy)]
enum WindowDirection {
    Latest,
    Before(Uuid),
    After(Uuid),
}

async fn messages(
    state: &AppState,
    lang: &str,
    direction: WindowDirection,
    limit: i64,
) -> sqlx::Result<Vec<ChatMessage>> {
    let mut query = sqlx::QueryBuilder::<sqlx::Postgres>::new(
        "SELECT m.id, coalesce(u.display_name,m.external_author) AS author, m.attachment,m.source_lang,
                coalesce(t.translated_body, m.body) AS body,
                to_char(m.created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM HH24:MI') AS written_at,
                t.translated_body IS NOT NULL AS translated
         FROM homepage_chat_messages m LEFT JOIN users u ON u.id = m.user_id
         LEFT JOIN homepage_chat_translations t ON t.message_id = m.id AND t.lang = ",
    );
    query.push_bind(lang).push(
        " AND m.source_lang <> t.lang
         WHERE NOT m.is_deleted AND m.archive_id IS NULL AND NOT coalesce(u.is_anonymized,false)",
    );
    match direction {
        WindowDirection::Latest => {}
        WindowDirection::Before(id) => {
            query.push(" AND (m.created_at, m.id) < (SELECT created_at, id FROM homepage_chat_messages WHERE archive_id IS NULL AND id = ")
                .push_bind(id)
                .push(")");
        }
        WindowDirection::After(id) => {
            query.push(" AND (m.created_at, m.id) > (SELECT created_at, id FROM homepage_chat_messages WHERE archive_id IS NULL AND id = ")
                .push_bind(id)
                .push(")");
        }
    }
    query
        .push(match direction {
            WindowDirection::After(_) => " ORDER BY m.created_at, m.id LIMIT ",
            _ => " ORDER BY m.created_at DESC, m.id DESC LIMIT ",
        })
        .push_bind(limit);
    query.build_query_as().fetch_all(&state.db).await
}

#[derive(Deserialize)]
pub struct WindowQuery {
    before: Option<Uuid>,
    after: Option<Uuid>,
}

#[derive(serde::Serialize)]
struct ChatWindow {
    generation: i64,
    enabled: bool,
    limit: i64,
    older: bool,
    newer: bool,
    messages: Vec<ChatMessage>,
}

pub async fn window(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Query(query): Query<WindowQuery>,
) -> Result<Response, AppError> {
    let direction = match (query.before, query.after) {
        (Some(id), None) => WindowDirection::Before(id),
        (None, Some(id)) => WindowDirection::After(id),
        (None, None) => WindowDirection::Latest,
        _ => {
            return Err(AppError::BadRequest(
                "Укажите одно направление прокрутки".into(),
            ));
        }
    };
    let mut settings = read_settings(&state).await?;
    settings.enabled &= super::presentation::load(&state)
        .await?
        .1
        .block("home", "chat");
    let generation = generation(&state).await?;
    let mut response = ChatWindow {
        generation,
        enabled: settings.enabled,
        limit: settings.message_limit,
        older: false,
        newer: false,
        messages: Vec::new(),
    };
    if settings.enabled {
        response.messages = messages(&state, &lang, direction, settings.message_limit).await?;
        if !matches!(direction, WindowDirection::After(_)) {
            response.messages.reverse();
        }
        if let (Some(first), Some(last)) = (response.messages.first(), response.messages.last()) {
            (response.older, response.newer) = sqlx::query_as(
                "SELECT EXISTS (
                    SELECT 1 FROM homepage_chat_messages m LEFT JOIN users u ON u.id = m.user_id
                    WHERE NOT m.is_deleted AND m.archive_id IS NULL AND NOT coalesce(u.is_anonymized,false)
                      AND (m.created_at, m.id) < (SELECT created_at, id FROM homepage_chat_messages WHERE archive_id IS NULL AND id = $1)
                ), EXISTS (
                    SELECT 1 FROM homepage_chat_messages m LEFT JOIN users u ON u.id = m.user_id
                    WHERE NOT m.is_deleted AND m.archive_id IS NULL AND NOT coalesce(u.is_anonymized,false)
                      AND (m.created_at, m.id) > (SELECT created_at, id FROM homepage_chat_messages WHERE archive_id IS NULL AND id = $2)
                )",
            )
            .bind(first.id).bind(last.id).fetch_one(&state.db).await?;
            if matches!(direction, WindowDirection::Latest) {
                response.newer = false;
            }
        }
    }
    let after = self::generation(&state).await?;
    if after != generation {
        response = ChatWindow {
            generation: after,
            enabled: response.enabled,
            limit: response.limit,
            older: false,
            newer: false,
            messages: vec![],
        };
    }
    Ok(visitor::no_store(Json(response)))
}

impl From<ChatMessage> for CommunityMessage {
    fn from(row: ChatMessage) -> Self {
        Self {
            id: row.id.to_string(),
            author: row.author,
            attachment:row.attachment,
            body: row.body,
            written_at: row.written_at,
            translated: row.translated,
        }
    }
}

async fn render_feed(
    state: &AppState,
    lang: &str,
    enabled: bool,
    limit: i64,
) -> Result<ChatFeedTemplate, AppError> {
    let messages = if enabled {
        messages(state, lang, WindowDirection::Latest, limit)
            .await?
            .into_iter()
            .map(Into::into)
            .collect()
    } else {
        Vec::new()
    };
    Ok(ChatFeedTemplate { enabled, messages })
}

pub async fn list_homepage_chat(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let mut settings = read_settings(&state).await?;
    settings.enabled &= super::presentation::load(&state)
        .await?
        .1
        .block("home", "chat");
    if headers.contains_key("hx-request") {
        return Ok(visitor::no_store(HtmlTemplate(
            render_feed(&state, &lang, settings.enabled, settings.message_limit).await?,
        )));
    }
    if !settings.enabled {
        return Err(AppError::NotFound);
    }
    Ok(visitor::no_store(Json(
        messages(
            &state,
            &lang,
            WindowDirection::Latest,
            settings.message_limit,
        )
        .await?,
    )))
}

#[derive(Deserialize)]
pub struct ChatPostForm {
    image_id: Option<Uuid>,
    body: String,
}

pub async fn post_homepage_chat(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
    Form(form): Form<ChatPostForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let body = form.body.trim();
    if body.is_empty() && form.image_id.is_none() || body.chars().count() > 600 {
        return Err(AppError::BadRequest(
            "Сообщение должно содержать от 1 до 600 символов".into(),
        ));
    }
    let wants_status = headers
        .get(axum::http::header::ACCEPT)
        .is_some_and(|accept| accept == "application/json");
    let mut settings = read_settings(&state).await?;
    settings.enabled &= super::presentation::load(&state)
        .await?
        .1
        .block("home", "chat");
    if !settings.enabled {
        if wants_status {
            return Ok(visitor::no_store(StatusCode::CONFLICT));
        }
        return Ok(visitor::no_store(HtmlTemplate(
            render_feed(&state, &lang, false, settings.message_limit).await?,
        )));
    }

    let attachment=if let Some(id)=form.image_id{
        let user=super::customer::current(&state,&headers).await?.ok_or(AppError::Unauthorized)?;
        let ext:String=sqlx::query_scalar("SELECT extension FROM media_images WHERE id=$1 AND uploaded_by=$2")
            .bind(id).bind(user.id).fetch_optional(&state.db).await?.ok_or(AppError::NotFound)?;
        Some(crate::services::media::image_url(id,&ext))
    }else{None};
    let visitor = visitor::get_or_create(&state, &headers).await?;
    let mut tx = state.db.begin().await?;
    let enabled: bool = sqlx::query_scalar(
        "SELECT value = 'true'::jsonb FROM site_settings WHERE key = $1 FOR SHARE",
    )
    .bind(CHAT_ENABLED)
    .fetch_one(&mut *tx)
    .await?;
    if !enabled {
        tx.rollback().await?;
        if wants_status {
            return visitor.respond(StatusCode::CONFLICT);
        }
        return visitor.respond(HtmlTemplate(
            render_feed(&state, &lang, false, settings.message_limit).await?,
        ));
    }
    sqlx::query("SELECT generation FROM homepage_chat_generation FOR SHARE")
        .execute(&mut *tx)
        .await?;
    sqlx::query("SELECT id FROM users WHERE id = $1 FOR UPDATE")
        .bind(visitor.id)
        .execute(&mut *tx)
        .await?;
    let recent: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM homepage_chat_messages
         WHERE user_id = $1 AND created_at >= now() - interval '3 seconds')",
    )
    .bind(visitor.id)
    .fetch_one(&mut *tx)
    .await?;
    if recent {
        return Ok(visitor::no_store((
            StatusCode::TOO_MANY_REQUESTS,
            "Попробуйте через несколько секунд.",
        )));
    }
    sqlx::query(
        "INSERT INTO homepage_chat_messages (user_id, source_lang, body, attachment) VALUES ($1, $2, $3, $4)",
    )
    .bind(visitor.id)
    .bind(&lang)
    .bind(body)
    .bind(attachment)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    if wants_status {
        return visitor.respond(StatusCode::NO_CONTENT);
    }
    if headers.contains_key("hx-request") {
        return visitor.respond(HtmlTemplate(
            render_feed(&state, &lang, true, settings.message_limit).await?,
        ));
    }
    visitor.respond(Redirect::to("/#homepage-chat"))
}

#[derive(Deserialize)]
pub struct ChatSettingsForm {
    #[serde(default)]
    enabled: Option<String>,
    message_limit: i64,
}

pub async fn admin_chat(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Query(query): Query<DashboardQuery>,
    Extension(actor): Extension<AdminSession>,
) -> Result<impl IntoResponse, AppError> {
    let settings = read_settings(&state).await?;
    Ok(HtmlTemplate(AdminChatTemplate {
        enabled: settings.enabled,
        delivery_issues:sqlx::query_as("SELECT o.message_id::text,o.provider,o.state,left(m.body,160) FROM chat_bridge_outbox o
            JOIN homepage_chat_messages m ON m.id=o.message_id JOIN chat_bridge_channels c ON c.provider=o.provider AND c.generation=o.generation
            WHERE o.state IN ('failed','unconfirmed') AND NOT m.is_deleted AND m.archive_id IS NULL ORDER BY o.message_id DESC LIMIT 25").fetch_all(&state.db).await?,
        is_owner:actor.user_id==super::admin_access::OWNER,
        bridges:sqlx::query_as("SELECT c.provider,c.destination,c.enabled,c.token_cipher IS NOT NULL,c.generation::text,
            (SELECT count(*) FROM chat_bridge_outbox o WHERE o.provider=c.provider AND o.generation=c.generation AND o.state IN ('failed','unconfirmed'))+
            (SELECT count(*) FROM chat_bridge_inbox i WHERE i.provider=c.provider AND i.generation=c.generation AND i.state='failed')
            FROM chat_bridge_channels c ORDER BY c.provider DESC").fetch_all(&state.db).await?,
        fresh: actor.fresh,
        archives: sqlx::query_as::<_, (Uuid, String, i64, bool, String)>(
            "SELECT a.id,to_char(a.archived_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI'),a.message_count,
                    a.restored_at IS NOT NULL,u.display_name
             FROM homepage_chat_archives a JOIN users u ON u.id=a.archived_by
             ORDER BY a.archived_at DESC,a.id DESC LIMIT 100")
            .fetch_all(&state.db).await?.into_iter().map(|(id, date, count, restored, author)|
                miropencart_templates::ChatArchiveView { id: id.to_string(), date, count, restored, author }).collect(),
        message_limit: settings.message_limit,
        messages: messages(
            &state,
            &lang,
            WindowDirection::Latest,
            settings.message_limit,
        )
        .await?
        .into_iter()
        .map(Into::into)
        .collect(),
        lang,
        saved: query.saved,
    }))
}

pub async fn save_chat(
    State(state): State<AppState>,
    Form(form): Form<ChatSettingsForm>,
) -> Result<Redirect, AppError> {
    if !matches!(form.message_limit, 30 | 50) {
        return Err(AppError::BadRequest("Выберите 30 или 50 сообщений".into()));
    }
    super::presentation::persist_initial(&state).await?;
    sqlx::query(
        "INSERT INTO site_settings (key, value) VALUES
         ($1, to_jsonb($2::boolean)),
         ($3, jsonb_build_object('limit', $4::bigint))
         ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value, updated_at = now()",
    )
    .bind(CHAT_ENABLED)
    .bind(form.enabled.is_some())
    .bind(DISPLAY_SETTING)
    .bind(form.message_limit)
    .execute(&state.db)
    .await?;
    Ok(Redirect::to("/admin/chat?saved=true"))
}

pub async fn hide_message(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    sqlx::query(
        "UPDATE homepage_chat_messages SET is_deleted = true WHERE id = $1 AND archive_id IS NULL",
    )
    .bind(id)
    .execute(&state.db)
    .await?;
    if headers.contains_key("hx-request") {
        return Ok((StatusCode::OK, "").into_response());
    }
    Ok(Redirect::to("/admin/chat").into_response())
}

async fn generation(state: &AppState) -> sqlx::Result<i64> {
    sqlx::query_scalar("SELECT generation FROM homepage_chat_generation")
        .fetch_one(&state.db)
        .await
}

#[derive(Deserialize)]
pub struct ConfirmArchive {
    confirm: String,
}

fn check_archive(actor: &AdminSession, form: &ConfirmArchive) -> Result<(), AppError> {
    if !actor.fresh {
        return Err(AppError::Forbidden);
    }
    if form.confirm != "yes" {
        return Err(AppError::BadRequest(
            "Подтвердите действие с архивом чата".into(),
        ));
    }
    Ok(())
}

pub async fn archive(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Form(form): Form<ConfirmArchive>,
) -> Result<Redirect, AppError> {
    check_archive(&actor, &form)?;
    let mut tx = state.db.begin().await?;
    sqlx::query("SELECT generation FROM homepage_chat_generation FOR UPDATE")
        .execute(&mut *tx)
        .await?;
    let batch: Option<Uuid> = sqlx::query_scalar("INSERT INTO homepage_chat_archives(archived_by)
        SELECT $1 WHERE EXISTS (SELECT 1 FROM homepage_chat_messages WHERE archive_id IS NULL) RETURNING id")
        .bind(actor.user_id).fetch_optional(&mut *tx).await?;
    if let Some(batch) = batch {
        let count =
            sqlx::query("UPDATE homepage_chat_messages SET archive_id=$1 WHERE archive_id IS NULL")
                .bind(batch)
                .execute(&mut *tx)
                .await?
                .rows_affected() as i64;
        sqlx::query("UPDATE homepage_chat_archives SET message_count=$2 WHERE id=$1")
            .bind(batch)
            .bind(count)
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE homepage_chat_generation SET generation=generation+1")
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(Redirect::to("/admin/chat#archives"))
}

pub async fn restore(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Path(batch): Path<Uuid>,
    Form(form): Form<ConfirmArchive>,
) -> Result<Redirect, AppError> {
    check_archive(&actor, &form)?;
    let mut tx = state.db.begin().await?;
    sqlx::query("SELECT generation FROM homepage_chat_generation FOR UPDATE")
        .execute(&mut *tx)
        .await?;
    let changed = sqlx::query(
        "UPDATE homepage_chat_archives SET restored_at=now(),restored_by=$2
        WHERE id=$1 AND restored_at IS NULL",
    )
    .bind(batch)
    .bind(actor.user_id)
    .execute(&mut *tx)
    .await?;
    if changed.rows_affected() != 0 {
        sqlx::query("UPDATE homepage_chat_messages SET archive_id=NULL WHERE archive_id=$1")
            .bind(batch)
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE homepage_chat_generation SET generation=generation+1")
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(Redirect::to("/admin/chat#archives"))
}
