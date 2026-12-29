use axum::{
    Form, Json,
    extract::{
        Extension, Path, Query, State,
        ws::{Message as WsMessage, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Redirect, Response},
};
use bytes::Bytes;
use miropencart_templates::{AdminChatTemplate, ChatFeedTemplate, CommunityMessage};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::{OwnedSemaphorePermit, broadcast};
use uuid::Uuid;

use super::{
    admin::DashboardQuery,
    auth::{AdminSession, require_same_origin},
    visitor,
};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    services::{
        chat_hub::{CommunityEvent, WS_PING_INTERVAL, WS_PONG_TIMEOUT},
        site_flags::CHAT_ENABLED,
    },
    state::AppState,
};

const DISPLAY_SETTING: &str = "community_chat_display";

#[derive(Clone, Copy)]
pub(super) struct ChatSettings {
    pub enabled: bool,
    message_limit: i64,
}

async fn read_settings(state: &AppState) -> Result<ChatSettings, AppError> {
    let key = format!("chat:settings:{}", state.cache.layout_epoch());
    let db = state.db.clone();
    let cached = state
        .cache
        .get_or_load::<ChatSettings, _, _>(
            key,
            |_| 64,
            move || async move {
                let (enabled, message_limit): (bool, i64) = sqlx::query_as(
                    "WITH display AS (SELECT (SELECT value FROM site_settings WHERE key = $2) AS value)
                     SELECT coalesce((SELECT value = 'true'::jsonb FROM site_settings WHERE key = $1), false),
                            CASE WHEN display.value->>'limit' = '50' THEN 50::bigint ELSE 30::bigint END
                     FROM display",
                )
                .bind(CHAT_ENABLED)
                .bind(DISPLAY_SETTING)
                .fetch_one(&db)
                .await?;
                Ok(ChatSettings {
                    enabled,
                    message_limit,
                })
            },
        )
        .await?;
    Ok(*cached)
}

pub(super) async fn home_settings(state: &AppState) -> Result<ChatSettings, AppError> {
    read_settings(state).await
}

#[derive(serde::Serialize, sqlx::FromRow)]
struct ChatMessage {
    guardian:bool,badge:String,handle:String,reply_id:Option<Uuid>,reactions:serde_json::Value,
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
        "SELECT m.id, m.nickname AS author,m.guardian,m.badge,m.handle,m.reply_id,coalesce((SELECT jsonb_object_agg(kind,n) FROM (SELECT kind,count(*) n FROM chat_feedback WHERE msg=m.id and kind<>'report' group by kind) z),'{}') reactions, m.attachment,m.source_lang,
                coalesce(t.translated_body, m.body) AS body,
                to_char(m.created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM HH24:MI') AS written_at,
                t.translated_body IS NOT NULL AS translated
         FROM chat_public m LEFT JOIN users u ON u.id = m.user_id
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

async fn fetch_message_by_id(
    state: &AppState,
    id: Uuid,
    lang: &str,
) -> sqlx::Result<Option<ChatMessage>> {
    sqlx::query_as(
        "SELECT m.id, m.nickname AS author,m.guardian,m.badge,m.handle,m.reply_id,coalesce((SELECT jsonb_object_agg(kind,n) FROM (SELECT kind,count(*) n FROM chat_feedback WHERE msg=m.id and kind<>'report' group by kind) z),'{}') reactions, m.attachment, m.source_lang,
                coalesce(t.translated_body, m.body) AS body,
                to_char(m.created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM HH24:MI') AS written_at,
                t.translated_body IS NOT NULL AS translated
         FROM chat_public m
         LEFT JOIN users u ON u.id = m.user_id
         LEFT JOIN homepage_chat_translations t
           ON t.message_id = m.id AND t.lang = $2 AND m.source_lang <> t.lang
         WHERE m.id = $1 AND NOT m.is_deleted AND m.archive_id IS NULL
           AND NOT coalesce(u.is_anonymized, false)",
    )
    .bind(id)
    .bind(lang)
    .fetch_optional(&state.db)
    .await
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct ChatWsQuery {
    after: Option<Uuid>,
    #[serde(rename = "gen")]
    generation: Option<i64>,
}

pub async fn ws_homepage_chat(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Query(query): Query<ChatWsQuery>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let permit = state.chat_hub.acquire_slot().ok_or(AppError::Classified(
        StatusCode::SERVICE_UNAVAILABLE,
        "Достигнут лимит активных подключений чата.",
        "chat_ws_capacity",
    ))?;
    let member=match super::customer::current(&state,&headers).await? {Some(c)=>Some(c.id),None=>visitor::current(&state,&headers).await?};
    Ok(ws
        .max_message_size(4 * 1024)
        .on_upgrade(move |socket| serve_community_ws(socket, state, lang, query, member, permit)))
}

async fn serve_community_ws(
    mut socket: WebSocket,
    state: AppState,
    lang: String,
    query: ChatWsQuery,
    member:Option<Uuid>,
    _permit: OwnedSemaphorePermit,
) {
    // Subscribe before loading DB catch-up so no message is lost in the handshake window.
    let mut rx = state.chat_hub.subscribe_community();

    let (enabled, limit, current_gen) = match (
        read_settings(&state).await,
        super::presentation::load(&state).await,
        generation(&state).await,
    ) {
        (Ok(settings), Ok((_, pres)), Ok(chat_gen)) => (
            settings.enabled && pres.block("home", "chat"),
            settings.message_limit,
            chat_gen,
        ),
        _ => return,
    };

    let hello = json!({
        "type": "hello",
        "generation": current_gen,
        "enabled": enabled,
        "limit": limit,
    });
    if socket.send(WsMessage::Text(hello.to_string().into())).await.is_err() {
        return;
    }

    if enabled
        && let Some(after_id) = query.after
        && query.generation == Some(current_gen)
        && let Ok(missed) = messages(&state, &lang, WindowDirection::After(after_id), limit).await
        && !missed.is_empty()
    {
        let payload = json!({ "type": "batch", "messages": missed });
        if socket.send(WsMessage::Text(payload.to_string().into())).await.is_err() {
            return;
        }
    }

    let mut ping_ticker = tokio::time::interval(WS_PING_INTERVAL);
    ping_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ping_ticker.tick().await;
    let mut last_seen = tokio::time::Instant::now();

    loop {
        tokio::select! {
            event = rx.recv() => {
                let outbound = match event {
                    Ok(CommunityEvent::Private{uid,notice}) => (Some(uid)==member).then(||json!({"type":"notice","notice":notice})),
                    Ok(CommunityEvent::NewMessage { id }) => {
                        match fetch_message_by_id(&state, id, &lang).await {
                            Ok(Some(msg)) => Some(json!({ "type": "message", "message": msg })),
                            _ => None,
                        }
                    }
                    Ok(CommunityEvent::HideMessage { id }) => {
                        Some(json!({ "type": "hide", "id": id }))
                    }
                    Ok(CommunityEvent::Reset { generation, enabled }) => {
                        Some(json!({ "type": "reset", "generation": generation, "enabled": enabled }))
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => Some(json!({ "type": "sync" })),
                    Err(broadcast::error::RecvError::Closed) => break,
                };
                if let Some(payload) = outbound
                    && socket.send(WsMessage::Text(payload.to_string().into())).await.is_err()
                {
                    break;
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
                    Some(Ok(WsMessage::Text(_))) => {
                        last_seen = tokio::time::Instant::now();
                    }
                    Some(Ok(WsMessage::Close(_))) | None | Some(Err(_)) => break,
                    Some(Ok(WsMessage::Binary(_))) => {}
                }
            }
        }
    }
    let _ = socket.send(WsMessage::Close(None)).await;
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
    reply_id:Option<Uuid>,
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
    let (uid,net)=super::guardian::identity(&state,&headers,visitor.id).await?;
    let p=super::guardian::policy(&state).await?;
    if attachment.is_some()&&!p.images{return Err(AppError::Forbidden)}
    let held=if attachment.is_some(){Some("Проверка вложения")}else{super::guardian::classify(body,&p)};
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
        .bind(uid)
        .execute(&mut *tx)
        .await?;
    let recent: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM homepage_chat_messages
         WHERE user_id = $1 AND created_at >= now() - make_interval(secs=>CASE WHEN EXISTS(SELECT FROM homepage_chat_messages WHERE created_at>now()-interval '1 minute' AND archive_id IS NULL AND NOT is_deleted OFFSET $3) THEN greatest($2::int,$4::int) ELSE $2::int END))",
    )
    .bind(uid).bind(p.slow).bind(p.burst-1).bind(p.pause)
    .fetch_one(&mut *tx)
    .await?;
    if recent {
        return Ok(visitor::no_store((
            StatusCode::TOO_MANY_REQUESTS,
            "Попробуйте через несколько секунд.",
        )));
    }
    if let Some(notice)=super::guardian::screen(&mut tx,uid,&net,body,&p).await? {
        tx.commit().await?;
        return visitor.respond((StatusCode::UNPROCESSABLE_ENTITY,Json(serde_json::json!({"notice":notice}))));
    }
    if let Some(parent)=form.reply_id && !sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM homepage_chat_messages WHERE id=$1 AND NOT is_deleted AND archive_id IS NULL)").bind(parent).fetch_one(&mut *tx).await?{return Err(AppError::BadRequest("Сообщение уже скрыто".into()))}
    let msg_id: Uuid = sqlx::query_scalar(
        "INSERT INTO homepage_chat_messages (user_id, source_lang, body, attachment,reply_id,guest_network,is_deleted) VALUES ($1, $2, $3, $4,$5,$6,$7) RETURNING id",
    )
    .bind(uid)
    .bind(&lang)
    .bind(body)
    .bind(&attachment).bind(form.reply_id).bind(net).bind(held.is_some())
    .fetch_one(&mut *tx)
    .await?;
    super::guardian::queue(&mut tx,msg_id,body,held,attachment.is_some(),&p).await?;
    tx.commit().await?;
    if held.is_some(){return visitor.respond((StatusCode::ACCEPTED,Json(serde_json::json!({"notice":"Сообщение на проверке. После одобрения оно появится в чате."}))))}
    state.chat_hub.publish_community_message(msg_id);
    if let Some(parent)=form.reply_id && let Ok(Some(target))=sqlx::query_scalar::<_,Uuid>("SELECT user_id FROM homepage_chat_messages WHERE id=$1 AND user_id<>$2 AND NOT is_deleted AND archive_id IS NULL").bind(parent).bind(uid).fetch_optional(&state.db).await {
        state.chat_hub.notify_member(target,"Вам ответили в чате сообщества.");
    }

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
    let policy=super::guardian::policy(&state).await?;
    Ok(HtmlTemplate(AdminChatTemplate {
        attempts:sqlx::query_scalar("SELECT attempts FROM chat_article_quota WHERE day=(now() AT TIME ZONE 'Europe/Moscow')::date").fetch_optional(&state.db).await?.unwrap_or_default(),
        scores:if policy.reputation {sqlx::query_as("SELECT name,chat_score(member,$1,$2,$3,$4) AS score FROM (SELECT DISTINCT ON(user_id) user_id member,nickname name FROM (SELECT user_id,nickname,created_at FROM chat_public WHERE user_id IS NOT NULL AND NOT is_deleted AND archive_id IS NULL ORDER BY created_at DESC LIMIT 200) recent ORDER BY user_id,created_at DESC) people ORDER BY score DESC,name LIMIT 50").bind(policy.score_days).bind(policy.vote_points).bind(policy.solution_points).bind(policy.violation_points).fetch_all(&state.db).await?}else{vec![]},
        articles:if actor.user_id==super::admin_access::OWNER{sqlx::query_as("SELECT a.root::text,left(m.body,120),CASE WHEN d.status='published' OR EXISTS(SELECT FROM press_published pp WHERE pp.draft_id=d.id) THEN 'published' ELSE a.state END,coalesce(d.id::text,''),a.note,coalesce(d.content->>'title','') FROM chat_articles a JOIN homepage_chat_messages m ON m.id=a.root LEFT JOIN ai_blog_drafts d ON d.id=a.draft AND d.author_id=$1 WHERE NOT m.is_deleted AND m.archive_id IS NULL ORDER BY a.queued_at DESC LIMIT 30").bind(actor.user_id).fetch_all(&state.db).await?}else{vec![]},
        policy,
        review:sqlx::query_as("SELECT m.id::text,m.nickname,m.body,r.reason,coalesce(m.attachment,''),r.kind FROM chat_review r JOIN chat_public m ON m.id=r.msg WHERE kind NOT IN ('ask','suggest') ORDER BY (SELECT count(*) FROM chat_feedback WHERE msg=m.id AND kind='report') DESC,r.due LIMIT 50").fetch_all(&state.db).await?,
        limits:sqlx::query_as("SELECT target,coalesce(a.name,case when u.username='guest_'||u.id then chat_alias(u.id) else u.display_name end,'Гостевая сеть'),to_char(expires AT TIME ZONE 'Europe/Moscow','DD.MM HH24:MI'),reason FROM chat_limits l LEFT JOIN users u ON u.id=case when target not like 'net-%' then target::uuid end LEFT JOIN chat_aliases a ON a.author=u.id WHERE expires>now() ORDER BY expires LIMIT 100").fetch_all(&state.db).await?,
        appeals:sqlx::query_as("SELECT r.id::text,coalesce(a.name,case when u.username='guest_'||u.id then chat_alias(u.id) else u.display_name end),r.body FROM chat_requests r JOIN users u ON u.id=r.author LEFT JOIN chat_aliases a ON a.author=u.id ORDER BY ts LIMIT 50").fetch_all(&state.db).await?,
        log:sqlx::query_as("SELECT to_char(ts AT TIME ZONE 'Europe/Moscow','DD.MM HH24:MI'),coalesce(u.display_name,'Участник'),reason||coalesce(' · '||round(confidence*100)::text||'%','')||CASE WHEN actor IS NULL THEN ' · автоматически' ELSE ' · модератор' END FROM chat_guard_events e LEFT JOIN users u ON u.id=e.subject ORDER BY ts DESC LIMIT 50").fetch_all(&state.db).await?,
        weekly:sqlx::query_as("SELECT day::text,summary FROM chat_summaries ORDER BY day DESC LIMIT 8").fetch_all(&state.db).await?,
        usage:sqlx::query_as("SELECT count(*),coalesce(sum(used),0)::bigint,coalesce(sum(reserved) FILTER(WHERE used IS NULL),0)::bigint FROM chat_ai_usage WHERE ts>now()-interval '1 day'").fetch_one(&state.db).await?,
        digest:sqlx::query_as("SELECT m.nickname,left(m.body,160),(SELECT count(*) FROM homepage_chat_messages WHERE reply_id=m.id AND NOT is_deleted AND archive_id IS NULL)+(SELECT count(*) FROM chat_feedback WHERE msg=m.id AND kind<>'report') n FROM chat_public m WHERE NOT guardian AND NOT is_deleted AND archive_id IS NULL AND created_at>now()-interval '7 days' ORDER BY n DESC,m.created_at DESC LIMIT 10").fetch_all(&state.db).await?,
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
    state.cache.bump_layout();
    if let Ok(chat_gen) = generation(&state).await {
        state
            .chat_hub
            .publish_community_reset(chat_gen, form.enabled.is_some());
    }
    Ok(Redirect::to("/admin/chat?saved=true"))
}

pub async fn hide_message(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let hidden = sqlx::query(
        "UPDATE homepage_chat_messages SET is_deleted = true WHERE id = $1 AND archive_id IS NULL",
    )
    .bind(id)
    .execute(&state.db)
    .await?;
    if hidden.rows_affected() > 0 {
        state.chat_hub.publish_community_hide(id);
    }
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
    if batch.is_some()
        && let (Ok(chat_gen), Ok(settings)) = (generation(&state).await, read_settings(&state).await)
    {
        state
            .chat_hub
            .publish_community_reset(chat_gen, settings.enabled);
    }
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
    if changed.rows_affected() != 0
        && let (Ok(chat_gen), Ok(settings)) = (generation(&state).await, read_settings(&state).await)
    {
        state
            .chat_hub
            .publish_community_reset(chat_gen, settings.enabled);
    }
    Ok(Redirect::to("/admin/chat#archives"))
}
