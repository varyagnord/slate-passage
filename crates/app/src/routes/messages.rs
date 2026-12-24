use askama::Template;
use axum::{
    Form, Json,
    extract::{
        Extension, Path, Query, State,
        ws::{Message as WsMessage, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse, Redirect, Response},
};
use bytes::Bytes;
use miropencart_templates::{
    AdminInboxTemplate, ModuleThreadMessagesBlockTemplate, ModuleThreadTemplate,
    SellerDocMatchView, SellerDocsSearchTemplate, SellerInboxTemplate, SellerReplyTemplateView,
    ThreadMessage, ThreadSummary,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::{OwnedSemaphorePermit, broadcast};
use uuid::Uuid;

use super::{
    auth::{AdminSession, admin_session, require_same_origin},
    customer, media, visitor, writing,
};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    services::{
        chat_hub::{ThreadEvent, WS_PING_INTERVAL, WS_PONG_TIMEOUT},
        dm_bridge,
    },
    state::AppState,
};

const DEFAULT_SELLER_TEMPLATES: [(i16, &str, &str); 3] = [
    (
        1,
        "Запросить данные среды",
        "Здравствуйте! Чтобы быстро проверить ситуацию по модулю «{{module}}» и дать точное решение, подскажите, пожалуйста:\n1. Сборку и версию OpenCart / ocStore (например, ocStore 3.0.3.7)\n2. Версию PHP на сервере (например, PHP 8.1)\n3. Установленную версию модуля (актуальная — {{version}})\n4. Название и версию шаблона / темы\n5. Ссылку на проблемную страницу и фрагмент журнала ошибок OpenCart/OCMOD (если есть)",
    ),
    (
        2,
        "Установка и кэш OCMOD",
        "Здравствуйте! После установки или обновления «{{module}}» ({{version}}) проверьте, пожалуйста, 3 шага:\n1. Расширения → Модификаторы → нажмите «Обновить».\n2. Панель управления → шестерёнка справа вверху → очистите кэш шаблона (Twig) и SASS.\n3. Система → Пользователи → Группы пользователей → Администратор → выдайте права на просмотр и редактирование.\nПодробная инструкция: {{docs_url}}",
    ),
    (
        3,
        "Совместимость и покупка",
        "Здравствуйте! Модуль «{{module}}» ({{version}}) протестирован на {{builds}} и {{php}}.\n• Одна лицензия действует на 1 основной + 1 тестовый домен.\n• Архив .ocmod.zip доступен сразу после оплаты; физлицам приходит чек 54-ФЗ, юрлицам и ИП доступен счёт.\n• Документация и ответы на частые вопросы: {{docs_url}}\nПодскажите вашу сборку и шаблон — подтвержу совместимость.",
    ),
];

struct ModuleTemplateCtx {
    title: String,
    version: String,
    builds: String,
    php: String,
    docs_url: String,
}

fn format_list_or(items: &[String], fallback: &str) -> String {
    if items.is_empty() {
        fallback.to_string()
    } else {
        items.join(", ")
    }
}

fn resolve_template_placeholders(body: &str, ctx: &ModuleTemplateCtx) -> String {
    body.replace("{{module}}", &ctx.title)
        .replace("{{version}}", &ctx.version)
        .replace("{{builds}}", &ctx.builds)
        .replace("{{php}}", &ctx.php)
        .replace("{{docs_url}}", &ctx.docs_url)
}

async fn load_seller_templates(
    state: &AppState,
    seller_id: Uuid,
    ctx: &ModuleTemplateCtx,
) -> sqlx::Result<Vec<SellerReplyTemplateView>> {
    let custom: Vec<(i16, String, String)> = sqlx::query_as(
        "SELECT slot, label, body
         FROM seller_reply_templates
         WHERE seller_id = $1
         ORDER BY slot ASC",
    )
    .bind(seller_id)
    .fetch_all(&state.db)
    .await?;

    let mut out = Vec::with_capacity(3);
    for (slot, default_label, default_body) in DEFAULT_SELLER_TEMPLATES {
        let (label, body) = custom
            .iter()
            .find(|(s, _, _)| *s == slot)
            .map(|(_, l, b)| (l.clone(), b.clone()))
            .unwrap_or_else(|| (default_label.to_string(), default_body.to_string()));
        let resolved_body = resolve_template_placeholders(&body, ctx);
        out.push(SellerReplyTemplateView {
            slot,
            label,
            body,
            resolved_body,
        });
    }
    Ok(out)
}

#[derive(Deserialize)]
pub struct SellerTemplatesPayload {
    templates: Vec<SellerTemplateItem>,
}

#[derive(Deserialize)]
pub struct SellerTemplateItem {
    slot: i16,
    label: String,
    body: String,
}

pub async fn save_seller_templates(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<SellerTemplatesPayload>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let seller = media::seller_id(&state, &headers).await?;
    if payload.templates.is_empty() || payload.templates.len() > 3 {
        return Err(AppError::BadRequest(
            "Доступно от 1 до 3 шаблонов быстрых ответов.".into(),
        ));
    }

    let mut seen_slots = [false; 4];
    let mut slots = Vec::with_capacity(payload.templates.len());
    let mut labels = Vec::with_capacity(payload.templates.len());
    let mut bodies = Vec::with_capacity(payload.templates.len());
    for item in &payload.templates {
        if !(1..=3).contains(&item.slot) {
            return Err(AppError::BadRequest("Номер шаблона должен быть от 1 до 3.".into()));
        }
        let slot_idx = item.slot as usize;
        if seen_slots[slot_idx] {
            return Err(AppError::BadRequest(
                "Номера шаблонов не должны повторяться.".into(),
            ));
        }
        seen_slots[slot_idx] = true;
        let label = item.label.trim();
        let body = item.body.trim();
        let label_len = label.chars().count();
        let body_len = body.chars().count();
        if !(2..=48).contains(&label_len) {
            return Err(AppError::BadRequest(
                "Название кнопки шаблона должно содержать от 2 до 48 символов.".into(),
            ));
        }
        if !(5..=1500).contains(&body_len) {
            return Err(AppError::BadRequest(
                "Текст шаблона должен содержать от 5 до 1500 символов.".into(),
            ));
        }
        slots.push(item.slot);
        labels.push(label.to_owned());
        bodies.push(body.to_owned());
    }

    sqlx::query(
        "INSERT INTO seller_reply_templates (seller_id, slot, label, body, updated_at)
         SELECT $1, t.slot, t.label, t.body, now()
         FROM unnest($2::smallint[], $3::text[], $4::text[]) AS t(slot, label, body)
         ON CONFLICT (seller_id, slot)
         DO UPDATE SET label = EXCLUDED.label, body = EXCLUDED.body, updated_at = now()",
    )
    .bind(seller)
    .bind(&slots)
    .bind(&labels)
    .bind(&bodies)
    .execute(&state.db)
    .await?;

    Ok(visitor::no_store(Json(json!({ "ok": true }))))
}

#[derive(Clone, sqlx::FromRow)]
struct ModuleContact {
    title: String,
    slug: String,
    seller_id: Uuid,
    seller: String,
    version: String,
    builds: Vec<String>,
    php: Vec<String>,
}

async fn contact(state: &AppState, id: Uuid) -> Result<ModuleContact, AppError> {
    let key = format!("dm:mod:{id}:{}", state.cache.catalog_epoch());
    let db = state.db.clone();
    let cached = state
        .cache
        .get_or_load::<ModuleContact, _, _>(
            key,
            |m| (m.title.len() + m.slug.len() + 192) as u32,
            move || async move {
                sqlx::query_as::<_, ModuleContact>(
                    "SELECT m.title, m.slug, m.seller_id, u.display_name AS seller,
                            m.current_version AS version, m.compatible_builds AS builds, m.compatible_php AS php
                     FROM modules m JOIN users u ON u.id = m.seller_id
                     WHERE m.id = $1 AND m.status = 'published' AND NOT u.is_anonymized",
                )
                .bind(id)
                .fetch_optional(&db)
                .await?
                .ok_or(AppError::NotFound)
            },
        )
        .await?;
    Ok((*cached).clone())
}

pub async fn open_module_dm(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path(module_id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let (module, session) =
        tokio::try_join!(contact(&state, module_id), customer::current(&state, &headers))?;
    let visitor = if let Some(customer) = &session {
        Some(customer.id)
    } else {
        visitor::current(&state, &headers).await?
    };
    let mut messages = Vec::new();
    let mut thread_id = None;
    if let Some(buyer) = visitor
        && let Some(thread) = sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM conversations WHERE module_id = $1 AND buyer_id = $2 AND seller_id = $3",
        )
        .bind(module_id)
        .bind(buyer)
        .bind(module.seller_id)
        .fetch_optional(&state.db)
        .await?
    {
        thread_id = Some(thread.to_string());
        mark_thread_read(&state, thread, buyer).await;
        messages = thread_messages(&state, thread, buyer, &lang).await?;
    }
    let docs_url = format!(
        "{}/{}",
        state.config.docs_origin.as_str().trim_end_matches('/'),
        module.slug
    );
    Ok(thread_response(HtmlTemplate(ModuleThreadTemplate {
        screenshot: super::admin::screenshot_settings(&state).await?,
        lang,
        thread_id,
        module_id: module_id.to_string(),
        title: module.title,
        module_slug: module.slug,
        seller: module.seller,
        form_action: format!("/messages/module/{module_id}"),
        staff: false,
        seller_view: false,
        assistant: session.is_some() && writing::private_enabled(&state).await,
        copilot_enabled: false,
        buyer_purchased: false,
        module_version: module.version,
        module_builds: format_list_or(&module.builds, "OpenCart 3.x / ocStore 3.x"),
        module_php: format_list_or(&module.php, "PHP 7.4–8.3"),
        docs_url,
        quick_templates: Vec::new(),
        messages,
    })))
}

#[derive(Deserialize)]
pub struct DmForm {
    #[serde(default)]
    attachment:String,
    #[serde(default)]
    screen_id:String,
    body: String,
    #[serde(default)]
    reply_to_message_id: Option<String>,
    #[serde(default)]
    quoted_excerpt: Option<String>,
}

pub async fn send_module_dm(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path(module_id): Path<Uuid>,
    headers: HeaderMap,
    Form(mut form): Form<DmForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let (module, session) =
        tokio::try_join!(contact(&state, module_id), customer::current(&state, &headers))?;
    let guest = if session.is_none() {
        Some(visitor::get_or_create(&state, &headers).await?)
    } else {
        None
    };
    let author = session
        .as_ref()
        .map(|user| user.id)
        .or_else(|| guest.as_ref().map(|visitor| visitor.id))
        .ok_or(AppError::Unauthorized)?;
    let attachment=form.prepare(&state).await?;
    let body = validated_body(&form.body)?;
    let mut tx = state.db.begin().await?;
    let thread: Uuid = sqlx::query_scalar(
        "INSERT INTO conversations (module_id, buyer_id, seller_id)
         VALUES ($1, $2, $3)
         ON CONFLICT (module_id, buyer_id, seller_id)
         DO UPDATE SET updated_at = now()
         RETURNING id",
    )
    .bind(module_id)
    .bind(author)
    .bind(module.seller_id)
    .fetch_one(&mut *tx)
    .await?;
    let (reply_to_id, quoted_excerpt) = resolve_verified_quote(
        &mut tx,
        thread,
        &lang,
        form.reply_to_message_id.as_deref(),
        form.quoted_excerpt.as_deref(),
    )
    .await?;
    let msg_id = insert_message(
        &mut tx,
        thread,
        author,
        &lang,
        body,
        reply_to_id,
        quoted_excerpt.as_deref(),
    )
    .await?;
    if let Some(file)=attachment{ file.save(&mut tx,msg_id,author).await?; }
    tx.commit().await?;
    state
        .chat_hub
        .publish_thread_message(thread, msg_id, author);
    let (_, _) = tokio::join!(
        dm_bridge::notify_dm_realtime(&state, thread, author, body),
        dm_bridge::dispatch_dm_counterparty_notifications(
            &state.db,
            thread,
            msg_id,
            author,
            dm_bridge::OriginChannel::Web,
            body,
        )
    );
    if headers.contains_key("hx-request") {
        let messages = thread_messages(&state, thread, author, &lang).await?;
        let fragment = HtmlTemplate(ModuleThreadMessagesBlockTemplate {
            thread_id: Some(thread.to_string()),
            messages,
        });
        return match guest {
            Some(visitor) => visitor.respond(fragment),
            None => Ok(visitor::no_store(fragment)),
        };
    }
    let redirect = Redirect::to(&format!("/messages/module/{module_id}#messages"));
    match guest {
        Some(visitor) => visitor.respond(redirect),
        None => Ok(visitor::no_store(redirect)),
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct InboxQuery {
    unread: bool,
}

pub async fn inbox(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Extension(staff): Extension<AdminSession>,
    headers: HeaderMap,
    axum::extract::Query(query): axum::extract::Query<InboxQuery>,
) -> Result<Response, AppError> {
    let threads = summaries(&state, None, Some(staff.user_id), query.unread).await?;
    if headers.get("hx-request").is_some_and(|v| v == "true")
        && !headers
            .get("hx-history-restore-request")
            .is_some_and(|v| v == "true")
    {
        return Ok(HtmlTemplate(miropencart_templates::AdminInboxBlock {
            threads,
            unread: query.unread,
        })
        .into_response());
    }
    Ok(HtmlTemplate(AdminInboxTemplate {
        lang,
        threads,
        unread: query.unread,
    })
    .into_response())
}

async fn summaries(
    state: &AppState,
    seller: Option<Uuid>,
    staff: Option<Uuid>,
    unread_only: bool,
) -> Result<Vec<ThreadSummary>, AppError> {
    let rows: Vec<(Uuid, String, String, String, String, String, bool)> = sqlx::query_as(
        "SELECT c.id, m.title, buyer.display_name, seller.display_name, left(latest.body, 160),
                to_char(c.updated_at AT TIME ZONE 'Europe/Moscow', 'DD.MM HH24:MI'),
                u.unread
         FROM conversations c JOIN modules m ON m.id=c.module_id
         JOIN users buyer ON buyer.id=c.buyer_id JOIN users seller ON seller.id=c.seller_id
         JOIN LATERAL (
            SELECT body FROM direct_messages WHERE conversation_id=c.id
            ORDER BY created_at DESC, id DESC LIMIT 1
         ) latest ON true
         LEFT JOIN staff_conversation_reads r ON r.conversation_id=c.id AND r.staff_id=$2
         CROSS JOIN LATERAL(SELECT CASE
             WHEN $2::uuid IS NOT NULL THEN EXISTS(
                 SELECT 1 FROM direct_messages m
                 WHERE m.conversation_id=c.id AND m.sender_id IN(c.buyer_id,c.seller_id)
                   AND (r.message_id IS NULL OR m.id>r.message_id)
             )
             WHEN $1::uuid IS NOT NULL THEN EXISTS(
                 SELECT 1 FROM direct_messages m
                 WHERE m.conversation_id=c.id AND m.sender_id<>$1 AND NOT m.is_read
             )
             ELSE false
         END AS unread) u
         WHERE ($1::uuid IS NULL OR c.seller_id=$1) AND (NOT $3 OR u.unread)
         ORDER BY c.updated_at DESC, c.id DESC LIMIT 100",
    )
    .bind(seller)
    .bind(staff)
    .bind(unread_only)
    .fetch_all(&state.db)
    .await?;
    Ok(rows
        .into_iter()
        .map(
            |(id, title, buyer, seller, excerpt, updated_at, unread)| ThreadSummary {
                unread,
                id: id.to_string(),
                title,
                buyer,
                seller,
                excerpt,
                updated_at,
            },
        )
        .collect())
}

pub async fn seller_inbox(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let seller = media::seller_id(&state, &headers).await?;
    let threads = summaries(&state, Some(seller), None, false).await?;
    Ok(visitor::no_store(HtmlTemplate(SellerInboxTemplate {
        lang,
        threads,
    })))
}

#[derive(sqlx::FromRow)]
struct SellerThreadMeta {
    module_id: Uuid,
    title: String,
    module_slug: String,
    buyer: String,
    version: String,
    builds: Vec<String>,
    php: Vec<String>,
    buyer_purchased: bool,
}

pub async fn seller_thread(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path(thread): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let seller = media::seller_id(&state, &headers).await?;
    let meta: SellerThreadMeta = sqlx::query_as(
        "SELECT c.module_id,
                m.title,
                m.slug AS module_slug,
                u.display_name AS buyer,
                m.current_version AS version,
                m.compatible_builds AS builds,
                m.compatible_php AS php,
                EXISTS(
                    SELECT 1
                    FROM orders o
                    JOIN order_items oi ON oi.order_id = o.id
                    WHERE o.buyer_id = c.buyer_id
                      AND oi.module_id = c.module_id
                      AND o.status = 'paid'
                ) AS buyer_purchased
         FROM conversations c
         JOIN modules m ON m.id = c.module_id
         JOIN users u ON u.id = c.buyer_id
         WHERE c.id = $1 AND c.seller_id = $2",
    )
    .bind(thread)
    .bind(seller)
    .fetch_optional(&state.db)
    .await?
    .ok_or(AppError::NotFound)?;

    mark_thread_read(&state, thread, seller).await;

    let docs_url = format!(
        "{}/{}",
        state.config.docs_origin.as_str().trim_end_matches('/'),
        meta.module_slug
    );
    let module_builds = format_list_or(&meta.builds, "OpenCart 3.x / ocStore 3.x");
    let module_php = format_list_or(&meta.php, "PHP 7.4–8.3");
    let tpl_ctx = ModuleTemplateCtx {
        title: meta.title.clone(),
        version: meta.version.clone(),
        builds: module_builds.clone(),
        php: module_php.clone(),
        docs_url: docs_url.clone(),
    };
    let (quick_templates, messages) = tokio::try_join!(
        async {
            load_seller_templates(&state, seller, &tpl_ctx)
                .await
                .map_err(AppError::from)
        },
        async { thread_messages(&state, thread, seller, &lang).await.map_err(AppError::from) },
    )?;

    Ok(thread_response(HtmlTemplate(ModuleThreadTemplate {
        screenshot: super::admin::screenshot_settings(&state).await?,
        lang,
        thread_id: Some(thread.to_string()),
        module_id: meta.module_id.to_string(),
        title: meta.title,
        module_slug: meta.module_slug,
        seller: meta.buyer,
        messages,
        staff: false,
        seller_view: true,
        assistant: writing::private_enabled(&state).await,
        copilot_enabled: true,
        buyer_purchased: meta.buyer_purchased,
        module_version: meta.version,
        module_builds,
        module_php,
        docs_url,
        quick_templates,
        form_action: format!("/seller/messages/{thread}"),
    })))
}

pub async fn seller_reply(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path(thread): Path<Uuid>,
    headers: HeaderMap,
    Form(mut form): Form<DmForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let seller = media::seller_id(&state, &headers).await?;
    let attachment=form.prepare(&state).await?;
    let body = validated_body(&form.body)?;
    let mut tx = state.db.begin().await?;
    let updated =
        sqlx::query("UPDATE conversations SET updated_at=now() WHERE id=$1 AND seller_id=$2")
            .bind(thread)
            .bind(seller)
            .execute(&mut *tx)
            .await?;
    if updated.rows_affected() != 1 {
        return Err(AppError::NotFound);
    }
    let (reply_to_id, quoted_excerpt) = resolve_verified_quote(
        &mut tx,
        thread,
        &lang,
        form.reply_to_message_id.as_deref(),
        form.quoted_excerpt.as_deref(),
    )
    .await?;
    let msg_id = insert_message(
        &mut tx,
        thread,
        seller,
        &lang,
        body,
        reply_to_id,
        quoted_excerpt.as_deref(),
    )
    .await?;
    if let Some(file)=attachment{ file.save(&mut tx,msg_id,seller).await?; }
    tx.commit().await?;
    state
        .chat_hub
        .publish_thread_message(thread, msg_id, seller);
    let (_, _) = tokio::join!(
        dm_bridge::notify_dm_realtime(&state, thread, seller, body),
        dm_bridge::dispatch_dm_counterparty_notifications(
            &state.db,
            thread,
            msg_id,
            seller,
            dm_bridge::OriginChannel::Web,
            body,
        )
    );
    if headers.contains_key("hx-request") {
        let messages = thread_messages(&state, thread, seller, &lang).await?;
        return Ok(visitor::no_store(HtmlTemplate(
            ModuleThreadMessagesBlockTemplate {
                thread_id: Some(thread.to_string()),
                messages,
            },
        )));
    }
    Ok(visitor::no_store(Redirect::to(&format!(
        "/seller/messages/{thread}#messages"
    ))))
}

pub async fn seller_assist(
    State(state): State<AppState>,
    Path(thread): Path<Uuid>,
    headers: HeaderMap,
    Json(input): Json<writing::Input>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let seller = media::seller_id(&state, &headers).await?;
    let owned: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM conversations WHERE id=$1 AND seller_id=$2)",
    )
    .bind(thread)
    .bind(seller)
    .fetch_one(&state.db)
    .await?;
    if !owned {
        return Err(AppError::NotFound);
    }
    if input.is_seller_draft() || input.operation == writing::Operation::Complete {
        return writing::seller_reply(&state, seller, thread, input).await;
    }
    writing::conversation(&state, seller, thread, input).await
}

pub async fn buyer_assist(
    State(state): State<AppState>,
    Path(module): Path<Uuid>,
    headers: HeaderMap,
    Json(input): Json<writing::Input>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    if input.is_seller_draft() {
        return Err(AppError::Forbidden);
    }
    let buyer = customer::current(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    let contact = contact(&state, module).await?;
    let thread = sqlx::query_scalar(
        "SELECT id FROM conversations WHERE module_id=$1 AND buyer_id=$2 AND seller_id=$3",
    )
    .bind(module)
    .bind(buyer.id)
    .bind(contact.seller_id)
    .fetch_optional(&state.db)
    .await?;
    // A verified buyer can edit their draft before sending the first message.
    writing::conversation(&state, buyer.id, thread.unwrap_or(Uuid::nil()), input).await
}

pub async fn admin_thread(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Extension(admin): Extension<AdminSession>,
    Path(thread): Path<Uuid>,
) -> Result<impl IntoResponse, AppError> {
    let (module_id, title, module_slug, seller, version, builds, php): (
        Uuid,
        String,
        String,
        String,
        String,
        Vec<String>,
        Vec<String>,
    ) = sqlx::query_as(
        "SELECT c.module_id, m.title, m.slug, u.display_name, m.current_version, m.compatible_builds, m.compatible_php
         FROM conversations c JOIN modules m ON m.id=c.module_id
         JOIN users u ON u.id=c.seller_id WHERE c.id=$1",
    )
    .bind(thread)
    .fetch_optional(&state.db)
    .await?
    .ok_or(AppError::NotFound)?;
    sqlx::query("INSERT INTO staff_conversation_reads(staff_id,conversation_id,message_id)
        SELECT $1,$2,id FROM direct_messages WHERE conversation_id=$2 ORDER BY id DESC LIMIT 1
        ON CONFLICT(staff_id,conversation_id) DO UPDATE SET message_id=greatest(staff_conversation_reads.message_id,excluded.message_id)")
        .bind(admin.user_id).bind(thread).execute(&state.db).await?;
    let messages = thread_messages(&state, thread, admin.user_id, &lang).await?;
    let docs_url = format!(
        "{}/{}",
        state.config.docs_origin.as_str().trim_end_matches('/'),
        module_slug
    );
    Ok(thread_response(HtmlTemplate(ModuleThreadTemplate {
        screenshot: super::admin::screenshot_settings(&state).await?,
        lang,
        thread_id: Some(thread.to_string()),
        module_id: module_id.to_string(),
        title,
        module_slug,
        seller,
        staff: true,
        seller_view: false,
        assistant: false,
        copilot_enabled: false,
        buyer_purchased: false,
        module_version: version,
        module_builds: format_list_or(&builds, "OpenCart 3.x / ocStore 3.x"),
        module_php: format_list_or(&php, "PHP 7.4–8.3"),
        docs_url,
        quick_templates: Vec::new(),
        messages,
        form_action: format!("/admin/messages/{thread}"),
    })))
}

pub async fn reply(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Extension(admin): Extension<AdminSession>,
    Path(thread): Path<Uuid>,
    headers: HeaderMap,
    Form(mut form): Form<DmForm>,
) -> Result<Response, AppError> {
    let attachment=form.prepare(&state).await?;
    let body = validated_body(&form.body)?;
    let mut tx = state.db.begin().await?;
    let updated = sqlx::query("UPDATE conversations SET updated_at=now() WHERE id=$1")
        .bind(thread)
        .execute(&mut *tx)
        .await?;
    if updated.rows_affected() != 1 {
        return Err(AppError::NotFound);
    }
    let (reply_to_id, quoted_excerpt) = resolve_verified_quote(
        &mut tx,
        thread,
        &lang,
        form.reply_to_message_id.as_deref(),
        form.quoted_excerpt.as_deref(),
    )
    .await?;
    let msg_id = insert_message(
        &mut tx,
        thread,
        admin.user_id,
        &lang,
        body,
        reply_to_id,
        quoted_excerpt.as_deref(),
    )
    .await?;
    if let Some(file)=attachment{ file.save(&mut tx,msg_id,admin.user_id).await?; }
    tx.commit().await?;
    state
        .chat_hub
        .publish_thread_message(thread, msg_id, admin.user_id);
    let (_, _) = tokio::join!(
        dm_bridge::notify_dm_realtime(&state, thread, admin.user_id, body),
        dm_bridge::dispatch_dm_counterparty_notifications(
            &state.db,
            thread,
            msg_id,
            admin.user_id,
            dm_bridge::OriginChannel::Web,
            body,
        )
    );
    if headers.contains_key("hx-request") {
        let messages = thread_messages(&state, thread, admin.user_id, &lang).await?;
        return Ok(visitor::no_store(HtmlTemplate(
            ModuleThreadMessagesBlockTemplate {
                thread_id: Some(thread.to_string()),
                messages,
            },
        )));
    }
    Ok(Redirect::to(&format!("/admin/messages/{thread}#messages")).into_response())
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct ThreadWsQuery {
    after: Option<Uuid>,
}

#[derive(Serialize)]
struct WsThreadMessage {
    rendered: String,
    id: String,
    author: String,
    body: String,
    written_at: String,
    own: bool,
    is_read: bool,
    reply_to_id: Option<String>,
    reply_to_author: Option<String>,
    quoted_excerpt: Option<String>,
    origin_channel: String,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ThreadClientFrame {
    Typing,
    Read,
}

async fn resolve_thread_viewer(
    state: &AppState,
    thread: Uuid,
    headers: &HeaderMap,
) -> Result<(Uuid, String), AppError> {
    if let Some(admin) = admin_session(state, headers).await? {
        let exists: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM conversations WHERE id = $1)")
                .bind(thread)
                .fetch_one(&state.db)
                .await?;
        if exists {
            return Ok((admin.user_id, "Администрация".to_string()));
        }
        return Err(AppError::NotFound);
    }

    let viewer_id = if let Some(user) = customer::current(state, headers).await? {
        user.id
    } else if let Some(guest_id) = visitor::current(state, headers).await? {
        guest_id
    } else {
        return Err(AppError::Unauthorized);
    };

    let display_name: Option<String> = sqlx::query_scalar(
        "SELECT u.display_name
         FROM conversations c
         JOIN users u ON u.id = $2
         WHERE c.id = $1 AND (c.buyer_id = $2 OR c.seller_id = $2)",
    )
    .bind(thread)
    .bind(viewer_id)
    .fetch_optional(&state.db)
    .await?;

    match display_name {
        Some(name) => Ok((viewer_id, name)),
        None => Err(AppError::Forbidden),
    }
}

pub async fn ws_thread(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path(thread): Path<Uuid>,
    Query(query): Query<ThreadWsQuery>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let (viewer_id, viewer_name) = resolve_thread_viewer(&state, thread, &headers).await?;
    let permit = state.chat_hub.acquire_slot().ok_or(AppError::Classified(
        StatusCode::SERVICE_UNAVAILABLE,
        "Сервер перегружен, обновления диалога временно недоступны.",
        "thread_ws_capacity",
    ))?;
    Ok(ws.max_message_size(2 * 1024).on_upgrade(move |socket| {
        serve_thread_ws(
            socket,
            state,
            thread,
            viewer_id,
            viewer_name,
            lang,
            query.after,
            permit,
        )
    }))
}

#[allow(clippy::too_many_arguments)]
async fn serve_thread_ws(
    mut socket: WebSocket,
    state: AppState,
    thread: Uuid,
    viewer_id: Uuid,
    viewer_name: String,
    lang: String,
    after: Option<Uuid>,
    _permit: OwnedSemaphorePermit,
) {
    let mut sub = state.chat_hub.subscribe_thread(thread,viewer_id);
    if crate::i18n::is_supported(&lang) {
        let _=sqlx::query("INSERT INTO conversation_locale(thread_id,user_id,lang)
            SELECT id,$2,$3 FROM conversations WHERE id=$1 AND $2 IN (buyer_id,seller_id)
            ON CONFLICT(thread_id,user_id) DO UPDATE SET lang=excluded.lang WHERE conversation_locale.lang<>excluded.lang")
            .bind(thread).bind(viewer_id).bind(&lang).execute(&state.db).await;
    }
    mark_thread_read(&state, thread, viewer_id).await;
    state.chat_hub.publish_thread_presence(thread);

    if let Some(after_id) = after
        && let Ok(missed) = thread_messages_after(&state, thread, viewer_id, &lang, after_id).await
        && !missed.is_empty()
    {
        let payload = json!({ "type": "batch", "messages": missed });
        if socket
            .send(WsMessage::Text(payload.to_string().into()))
            .await
            .is_err()
        {
            return;
        }
    }

    let mut ping_ticker = tokio::time::interval(WS_PING_INTERVAL);
    ping_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ping_ticker.tick().await;
    let mut last_seen = tokio::time::Instant::now();
    let mut last_typing_sent = tokio::time::Instant::now() - std::time::Duration::from_secs(5);

    loop {
        tokio::select! {
            event = sub.recv() => {
                let outbound = match event {
                    Ok(ThreadEvent::Translated { id, lang:ref target }) if target==&lang => {
                        match thread_message_by_id(&state, thread, id, viewer_id, &lang).await {
                            Ok(Some(msg)) => Some(json!({ "type": "translated", "message": msg })),
                            _ => None,
                        }
                    }
                    Ok(ThreadEvent::Translated { .. }) => None,
                    Ok(ThreadEvent::NewMessage { id, .. }) => {
                        match thread_message_by_id(&state, thread, id, viewer_id, &lang).await {
                            Ok(Some(msg)) => Some(json!({ "type": "message", "message": msg })),
                            _ => None,
                        }
                    }
                    Ok(ThreadEvent::Typing { sender_id, author }) if sender_id != viewer_id => {
                        Some(json!({ "type": "typing", "author": author }))
                    }
                    Ok(ThreadEvent::Typing { .. }) => None,
                    Ok(ThreadEvent::Read { reader_id, read_at }) if reader_id != viewer_id => {
                        Some(json!({ "type": "read", "read_at": read_at }))
                    }
                    Ok(ThreadEvent::Read { .. }) => None,
                    Ok(ThreadEvent::Presence { viewers }) => {
                        Some(json!({ "type": "presence", "viewers": viewers }))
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
                    Some(Ok(WsMessage::Text(text))) => {
                        last_seen = tokio::time::Instant::now();
                        match serde_json::from_str::<ThreadClientFrame>(&text) {
                            Ok(ThreadClientFrame::Typing)
                                if last_typing_sent.elapsed() >= std::time::Duration::from_secs(2) =>
                            {
                                last_typing_sent = tokio::time::Instant::now();
                                state
                                    .chat_hub
                                    .publish_thread_typing(thread, viewer_id, viewer_name.clone());
                            }
                            Ok(ThreadClientFrame::Read) => {
                                mark_thread_read(&state, thread, viewer_id).await;
                            }
                            _ => {}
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

type ThreadMessageRow = (
    Uuid,
    String,
    String,
    String,
    bool,
    bool,
    Option<Uuid>,
    Option<String>,
    Option<String>,
    String,
);

async fn mark_thread_read(state: &AppState, thread: Uuid, viewer_id: Uuid) {
    let read_at: Option<String> = sqlx::query_scalar(
        "WITH updated AS (
            UPDATE direct_messages
            SET is_read = true,
                read_at = coalesce(read_at, now())
            WHERE conversation_id = $1
              AND sender_id <> $2
              AND NOT is_read
            RETURNING read_at
         )
         SELECT to_char(max(read_at) AT TIME ZONE 'Europe/Moscow', 'DD.MM HH24:MI')
         FROM updated",
    )
    .bind(thread)
    .bind(viewer_id)
    .fetch_optional(&state.db)
    .await
    .ok()
    .flatten()
    .flatten();

    if let Some(read_at) = read_at {
        state.chat_hub.publish_thread_read(thread, viewer_id, read_at);
        dm_bridge::push_user_unread_counters(state, viewer_id).await;
    }
}

async fn thread_message_by_id(
    state: &AppState,
    thread: Uuid,
    msg_id: Uuid,
    who: Uuid,
    lang: &str,
) -> sqlx::Result<Option<WsThreadMessage>> {
    let row: Option<ThreadMessageRow> = sqlx::query_as(
        "SELECT m.id,
                CASE WHEN m.sender_id = c.buyer_id OR m.sender_id = c.seller_id
                         THEN u.display_name ELSE 'Администрация' END,
                coalesce(t.translated_body, m.body),
                to_char(m.created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM HH24:MI'),
                m.sender_id = $3,
                m.is_read,
                m.reply_to_message_id,
                CASE WHEN pm.id IS NULL THEN NULL
                     WHEN pm.sender_id = c.buyer_id OR pm.sender_id = c.seller_id
                         THEN pu.display_name ELSE 'Администрация' END,
                coalesce(m.quoted_excerpt, left(pm.body, 240)),
                m.origin_channel
         FROM direct_messages m
         JOIN users u ON u.id = m.sender_id
         JOIN conversations c ON c.id = m.conversation_id
         LEFT JOIN direct_message_translations t ON t.message_id = m.id AND t.lang = $4
         LEFT JOIN direct_messages pm ON pm.id = m.reply_to_message_id AND pm.conversation_id = m.conversation_id
         LEFT JOIN users pu ON pu.id = pm.sender_id
         WHERE m.conversation_id = $1 AND m.id = $2",
    )
    .bind(thread)
    .bind(msg_id)
    .bind(who)
    .bind(lang)
    .fetch_optional(&state.db)
    .await?;
    Ok(row.map(
        |(
            id,
            author,
            body,
            written_at,
            own,
            is_read,
            reply_to_id,
            reply_to_author,
            quoted_excerpt,
            origin_channel,
        )| {
            WsThreadMessage {
                rendered: miropencart_templates::communication::render(&body),
                id: id.to_string(),
                author,
                body,
                written_at,
                own,
                is_read,
                reply_to_id: reply_to_id.map(|v| v.to_string()),
                reply_to_author,
                quoted_excerpt,
                origin_channel,
            }
        },
    ))
}

async fn thread_messages_after(
    state: &AppState,
    thread: Uuid,
    who: Uuid,
    lang: &str,
    after: Uuid,
) -> sqlx::Result<Vec<WsThreadMessage>> {
    let rows: Vec<ThreadMessageRow> = sqlx::query_as(
        "SELECT m.id,
                CASE WHEN m.sender_id = c.buyer_id OR m.sender_id = c.seller_id
                         THEN u.display_name ELSE 'Администрация' END,
                coalesce(t.translated_body, m.body),
                to_char(m.created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM HH24:MI'),
                m.sender_id = $2,
                m.is_read,
                m.reply_to_message_id,
                CASE WHEN pm.id IS NULL THEN NULL
                     WHEN pm.sender_id = c.buyer_id OR pm.sender_id = c.seller_id
                         THEN pu.display_name ELSE 'Администрация' END,
                coalesce(m.quoted_excerpt, left(pm.body, 240)),
                m.origin_channel
         FROM direct_messages m
         JOIN users u ON u.id = m.sender_id
         JOIN conversations c ON c.id = m.conversation_id
         LEFT JOIN direct_message_translations t ON t.message_id = m.id AND t.lang = $3
         LEFT JOIN direct_messages pm ON pm.id = m.reply_to_message_id AND pm.conversation_id = m.conversation_id
         LEFT JOIN users pu ON pu.id = pm.sender_id
         WHERE m.conversation_id = $1
           AND (m.created_at, m.id) > (
               SELECT created_at, id FROM direct_messages
               WHERE conversation_id = $1 AND id = $4
           )
         ORDER BY m.created_at ASC, m.id ASC LIMIT 100",
    )
    .bind(thread)
    .bind(who)
    .bind(lang)
    .bind(after)
    .fetch_all(&state.db)
    .await?;
    Ok(rows
        .into_iter()
        .map(
            |(
                id,
                author,
                body,
                written_at,
                own,
                is_read,
                reply_to_id,
                reply_to_author,
                quoted_excerpt,
                origin_channel,
            )| {
                WsThreadMessage {
                    rendered: miropencart_templates::communication::render(&body),
                    id: id.to_string(),
                    author,
                    body,
                    written_at,
                    own,
                    is_read,
                    reply_to_id: reply_to_id.map(|v| v.to_string()),
                    reply_to_author,
                    quoted_excerpt,
                    origin_channel,
                }
            },
        )
        .collect())
}

async fn thread_messages(
    state: &AppState,
    thread: Uuid,
    who: Uuid,
    lang: &str,
) -> sqlx::Result<Vec<ThreadMessage>> {
    let rows: Vec<ThreadMessageRow> = sqlx::query_as(
        "SELECT m.id,
                CASE WHEN m.sender_id = c.buyer_id OR m.sender_id = c.seller_id
                         THEN u.display_name ELSE 'Администрация' END,
                coalesce(t.translated_body, m.body),
                to_char(m.created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM HH24:MI'),
                m.sender_id = $2,
                m.is_read,
                m.reply_to_message_id,
                CASE WHEN pm.id IS NULL THEN NULL
                     WHEN pm.sender_id = c.buyer_id OR pm.sender_id = c.seller_id
                         THEN pu.display_name ELSE 'Администрация' END,
                coalesce(m.quoted_excerpt, left(pm.body, 240)),
                m.origin_channel
         FROM direct_messages m
         JOIN users u ON u.id = m.sender_id
         JOIN conversations c ON c.id = m.conversation_id
         LEFT JOIN direct_message_translations t ON t.message_id = m.id AND t.lang = $3
         LEFT JOIN direct_messages pm ON pm.id = m.reply_to_message_id AND pm.conversation_id = m.conversation_id
         LEFT JOIN users pu ON pu.id = pm.sender_id
         WHERE m.conversation_id = $1
         ORDER BY m.created_at DESC, m.id DESC LIMIT 100",
    )
    .bind(thread)
    .bind(who)
    .bind(lang)
    .fetch_all(&state.db)
    .await?;
    Ok(rows
        .into_iter()
        .rev()
        .map(
            |(
                id,
                author,
                body,
                written_at,
                own,
                is_read,
                reply_to_id,
                reply_to_author,
                quoted_excerpt,
                origin_channel,
            )| {
                ThreadMessage {
                    id: id.to_string(),
                    author,
                    body,
                    written_at,
                    own,
                    is_read,
                    reply_to_id: reply_to_id.map(|v| v.to_string()),
                    reply_to_author,
                    quoted_excerpt,
                    origin_channel,
                }
            },
        )
        .collect())
}

/// Validates that the quoted message belongs to the same conversation (prevents cross-thread IDOR)
/// and normalizes/clamps the quoted excerpt to <= 320 characters.
async fn resolve_verified_quote(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    thread: Uuid,
    lang:&str,
    reply_to_raw: Option<&str>,
    excerpt_raw: Option<&str>,
) -> sqlx::Result<(Option<Uuid>, Option<String>)> {
    let Some(raw_id) = reply_to_raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok((None, None));
    };
    let Ok(parent_id) = Uuid::parse_str(raw_id) else {
        return Ok((None, None));
    };
    let parent_body: Option<String> = sqlx::query_scalar(
        "SELECT coalesce(t.translated_body,m.body) FROM direct_messages m
         LEFT JOIN direct_message_translations t ON t.message_id=m.id AND t.lang=$3
         WHERE m.id = $1 AND m.conversation_id = $2",
    )
    .bind(parent_id)
    .bind(thread).bind(lang)
    .fetch_optional(&mut **tx)
    .await?;

    let Some(parent_body) = parent_body else {
        return Ok((None, None));
    };

    let rendered = miropencart_templates::communication::render(&parent_body);
    let doc = dom_query::Document::from(rendered.as_str());
    let visible = doc.select("body").text();
    let clean = verified_excerpt(&visible, excerpt_raw);
    Ok((Some(parent_id), (!clean.is_empty()).then_some(clean)))
}

// The browser may quote a selection but cannot attribute arbitrary text to a peer.
fn verified_excerpt(visible: &str, requested: Option<&str>) -> String {
    let source = sanitize_quote_excerpt(visible, usize::MAX);
    if let Some(text) = requested {
        let clean = sanitize_quote_excerpt(text, 320);
        let fragment = clean.strip_suffix('…').unwrap_or(&clean);
        if !fragment.is_empty() && source.contains(fragment) {
            return clean;
        }
    }
    sanitize_quote_excerpt(&source, 320)
}

#[test]
fn quote_matches_displayed_message() {
    assert_eq!(verified_excerpt("Два   слова", Some("слова")), "слова");
    assert_eq!(verified_excerpt("Два слова", Some("не писал")), "Два слова");
    assert_eq!(verified_excerpt("Два слова", Some("Два…")), "Два…");
}

fn sanitize_quote_excerpt(raw: &str, max_chars: usize) -> String {
    let collapsed: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if collapsed.chars().count() <= max_chars {
        return collapsed;
    }
    let mut truncated: String = collapsed.chars().take(max_chars.saturating_sub(1)).collect();
    truncated.push('…');
    truncated
}

async fn insert_message(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    thread: Uuid,
    sender: Uuid,
    lang: &str,
    body: &str,
    reply_to_message_id: Option<Uuid>,
    quoted_excerpt: Option<&str>,
) -> sqlx::Result<Uuid> {
    sqlx::query_scalar(
        "INSERT INTO direct_messages
             (conversation_id, sender_id, source_lang, body, reply_to_message_id, quoted_excerpt)
         VALUES ($1, $2, $3, $4, $5, $6)
         RETURNING id",
    )
    .bind(thread)
    .bind(sender)
    .bind(lang)
    .bind(body)
    .bind(reply_to_message_id)
    .bind(quoted_excerpt)
    .fetch_one(&mut **tx)
    .await
}

fn validated_body(body: &str) -> Result<&str, AppError> {
    let body = body.trim();
    if body.is_empty() || body.chars().count() > 2_000 {
        return Err(AppError::BadRequest(
            "Сообщение должно содержать от 1 до 2000 символов".into(),
        ));
    }
    Ok(body)
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct DocsSearchQuery {
    q: String,
}

async fn render_docs_search_cached(
    state: &AppState,
    module_id: Uuid,
    module_slug: &str,
    raw_query: &str,
) -> Result<Response, AppError> {
    let q = raw_query.trim().to_owned();
    let epoch = state.cache.catalog_epoch();
    let cache_key = format!("dm:docs:{module_id}:{epoch}:{}", q.to_lowercase());
    let db = state.db.clone();
    let docs_origin = state.config.docs_origin.as_str().trim_end_matches('/').to_owned();
    let slug_owned = module_slug.to_owned();

    let html_bytes = state
        .cache
        .get_or_load_search(cache_key, move || async move {
            let rows: Vec<(String, String, String)> = if q.is_empty() {
                sqlx::query_as(
                    "SELECT p.slug,
                            p.title,
                            left(regexp_replace(regexp_replace(p.content_html, '<[^>]*>', ' ', 'g'), E'[#*`>\\r\\n\\t]+', ' ', 'g'), 180)
                     FROM module_docs_pages p
                     WHERE p.module_id = $1 AND p.is_published
                     ORDER BY p.sort_order ASC, p.id ASC
                     LIMIT 6",
                )
                .bind(module_id)
                .fetch_all(&db)
                .await?
            } else {
                let pattern = format!("%{}%", q.replace('%', "\\%").replace('_', "\\_"));
                sqlx::query_as(
                    "SELECT p.slug,
                            p.title,
                            left(regexp_replace(regexp_replace(p.content_html, '<[^>]*>', ' ', 'g'), E'[#*`>\\r\\n\\t]+', ' ', 'g'), 180)
                     FROM module_docs_pages p
                     WHERE p.module_id = $1
                       AND p.is_published
                       AND (p.title ILIKE $2 OR regexp_replace(p.content_html, '<[^>]*>', ' ', 'g') ILIKE $2)
                     ORDER BY (p.title ILIKE $2) DESC, p.sort_order ASC
                     LIMIT 6",
                )
                .bind(module_id)
                .bind(pattern)
                .fetch_all(&db)
                .await?
            };

            let matches = rows
                .into_iter()
                .map(|(page_slug, title, snippet)| SellerDocMatchView {
                    url: format!("{docs_origin}/{slug_owned}/{page_slug}"),
                    slug: page_slug,
                    title,
                    snippet,
                })
                .collect();

            let rendered = SellerDocsSearchTemplate { query: q, matches }
                .render()
                .map_err(|err| AppError::Internal(err.into()))?;
            Ok(Bytes::from(rendered.into_bytes()))
        })
        .await?;

    let body = String::from_utf8(html_bytes.to_vec())
        .map_err(|err| AppError::Internal(err.into()))?;
    Ok(visitor::no_store(Html(body)))
}

pub async fn seller_docs_search(
    State(state): State<AppState>,
    Path(thread): Path<Uuid>,
    Query(query): Query<DocsSearchQuery>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let seller = media::seller_id(&state, &headers).await?;
    let meta: (Uuid, String) = sqlx::query_as(
        "SELECT c.module_id, m.slug
         FROM conversations c
         JOIN modules m ON m.id = c.module_id
         WHERE c.id = $1 AND c.seller_id = $2",
    )
    .bind(thread)
    .bind(seller)
    .fetch_optional(&state.db)
    .await?
    .ok_or(AppError::NotFound)?;
    render_docs_search_cached(&state, meta.0, &meta.1, &query.q).await
}

pub async fn module_docs_search(
    State(state): State<AppState>,
    Path(module_id): Path<Uuid>,
    Query(query): Query<DocsSearchQuery>,
) -> Result<Response, AppError> {
    let module = contact(&state, module_id).await?;
    render_docs_search_cached(&state, module_id, &module.slug, &query.q).await
}

pub async fn live_ws(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let user = customer::current(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    let permit = state.chat_hub.acquire_slot().ok_or(AppError::Classified(
        StatusCode::SERVICE_UNAVAILABLE,
        "Сервер перегружен, живые уведомления временно недоступны.",
        "live_ws_capacity",
    ))?;
    Ok(ws.max_message_size(1024).on_upgrade(move |socket| {
        serve_live_ws(socket, state, user.id, permit)
    }))
}

async fn serve_live_ws(
    mut socket: WebSocket,
    state: AppState,
    user_id: Uuid,
    _permit: OwnedSemaphorePermit,
) {
    let mut sub = state.chat_hub.subscribe_user_live(user_id);

    if let Ok(counters) = dm_bridge::load_user_unread_counters(&state, user_id).await {
        let initial = crate::services::chat_hub::UserLiveEvent::UnreadSync {
            dm_unread: counters.dm_unread,
            forum_unread: counters.forum_unread,
            exchange_active: counters.exchange_active,
            inbox_unread: counters.inbox_unread,
        };
        if let Ok(text) = serde_json::to_string(&initial)
            && socket.send(WsMessage::Text(text.into())).await.is_err()
        {
            return;
        }
    }

    let mut ping_ticker = tokio::time::interval(WS_PING_INTERVAL);
    ping_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ping_ticker.tick().await;
    let mut last_seen = tokio::time::Instant::now();

    loop {
        tokio::select! {
            event = sub.recv() => {
                let text = match event {
                    Ok(ref ev) => serde_json::to_string(ev).ok(),
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        dm_bridge::load_user_unread_counters(&state, user_id)
                            .await
                            .ok()
                            .and_then(|c| {
                                serde_json::to_string(&crate::services::chat_hub::UserLiveEvent::UnreadSync {
                                    dm_unread: c.dm_unread,
                                    forum_unread: c.forum_unread,
                                    exchange_active: c.exchange_active,
                                    inbox_unread: c.inbox_unread,
                                }).ok()
                            })
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                };
                if let Some(payload) = text
                    && socket.send(WsMessage::Text(payload.into())).await.is_err()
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

struct Attachment {
    id: Uuid,
    image: bool,
    bytes: Vec<u8>,
}
impl Attachment {
    async fn save(
        self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        message: Uuid,
        sender: Uuid,
    ) -> Result<(), AppError> {
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 147))")
            .bind(sender.to_string())
            .execute(&mut **tx)
            .await?;
        let recent:i64=sqlx::query_scalar("SELECT count(*) FROM dm_files WHERE sender_id=$1 AND created_at>now()-interval '1 hour'")
            .bind(sender).fetch_one(&mut **tx).await?;
        if recent >= 30 {
            return Err(AppError::BadRequest(
                "До 30 вложений в час. Повторите отправку позже.".into(),
            ));
        }
        sqlx::query("INSERT INTO dm_files(id,message_id,is_image,payload,sender_id) VALUES ($1,$2,$3,$4,$5)")
            .bind(self.id).bind(message).bind(self.image).bind(self.bytes).bind(sender).execute(&mut **tx).await?;
        Ok(())
    }
}
impl DmForm {
    async fn prepare(&mut self, state: &AppState) -> Result<Option<Attachment>, AppError> {
        if self.attachment.is_empty() {
            return Ok(None);
        }
        use base64::{Engine, engine::general_purpose::STANDARD};
        let invalid = || AppError::BadRequest("Проверьте размер и формат вложения".into());
        let (kind, data) = self.attachment.split_once(',').ok_or_else(invalid)?;
        let mut bytes = STANDARD.decode(data).map_err(|_| invalid())?;
        if bytes.is_empty() || bytes.len() > 1048576 {
            return Err(invalid());
        }
        let image = match kind {
            "image" => {
                bytes = crate::services::media::private_screenshot(bytes)
                    .await
                    .map_err(|_| invalid())?;
                true
            }
            "log"
                if bytes.len() <= 131072
                    && !bytes.contains(&0)
                    && std::str::from_utf8(&bytes).is_ok() =>
            {
                false
            }
            _ => return Err(invalid()),
        };
        if bytes.len() > 1048576 {
            return Err(invalid());
        }
        let id = Uuid::new_v4();
        let label = if image { "Screenshot.avif" } else { "Log.txt" };
        let link=format!("[📎 {label}]({}messages/file/{id})",state.config.primary_origin);
        if image && !self.screen_id.is_empty() {
            let draft=Uuid::parse_str(&self.screen_id).map_err(|_|invalid())?;
            let marker=format!("[[screen-{draft}]]");
            if self.body.matches(&marker).count()!=1{return Err(invalid())}
            self.body=self.body.replacen(&marker,&link,1);
        } else {
            self.body.push_str("\n\n");
            self.body.push_str(&link);
        }
        Ok(Some(Attachment { id, image, bytes }))
    }
}

pub async fn file(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let thread:Uuid=sqlx::query_scalar("SELECT m.conversation_id FROM dm_files f JOIN direct_messages m ON m.id=f.message_id WHERE f.id=$1").bind(id).fetch_optional(&state.db).await?.ok_or(AppError::NotFound)?;
    resolve_thread_viewer(&state, thread, &headers).await?;
    let (image, data): (bool, Vec<u8>) =
        sqlx::query_as("SELECT is_image,payload FROM dm_files WHERE id=$1")
            .bind(id)
            .fetch_one(&state.db)
            .await?;
    Ok(visitor::no_store((
        [
            (
                "content-type",
                if image {
                    "image/avif"
                } else {
                    "text/plain; charset=utf-8"
                },
            ),
            (
                "content-disposition",
                if image {
                    "inline; filename=screen.avif"
                } else {
                    "attachment; filename=log.txt"
                },
            ),
            ("cross-origin-resource-policy", "same-origin"),
            ("x-content-type-options", "nosniff"),
        ],
        data,
    )))
}

pub async fn panel(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<Panel>,
) -> Result<Response, AppError> {
    let admin = admin_session(&state, &headers).await?;
    let id = if query.staff {
        admin.as_ref().ok_or(AppError::Forbidden)?.user_id
    } else if query.seller {
        media::seller_id(&state, &headers).await?
    } else if let Some(user) = customer::current(&state, &headers).await? {
        user.id
    } else if let Some(id) = visitor::current(&state, &headers).await? {
        id
    } else {
        return Ok(visitor::no_store(Json(Vec::<serde_json::Value>::new())));
    };
    let staff = query.staff;
    let rows:Vec<serde_json::Value>=sqlx::query_scalar(
      "WITH recent AS (
         SELECT c.* FROM conversations c WHERE $2 OR c.buyer_id=$1 OR
            (c.seller_id=$1 AND EXISTS(SELECT 1 FROM users WHERE id=$1 AND is_seller AND seller_status='approved' AND NOT is_anonymized))
         ORDER BY c.updated_at DESC,c.id DESC LIMIT 100
       )
       SELECT jsonb_build_object('id',c.id,'module',m.id,'name',u.display_name,'photo',u.photo_id,
        'role',CASE WHEN $2 THEN 'staff' WHEN c.buyer_id=$1 THEN 'seller' ELSE 'buyer' END,
        'support',EXISTS(SELECT 1 FROM dm_support_messages z WHERE z.conversation_id=c.id),
        'muted',EXISTS(SELECT 1 FROM dm_mutes WHERE conversation_id=c.id AND user_id=$1),
        'verified',u.seller_status='approved','title',m.title,'excerpt',left(latest.body,120),
        'time',to_char(c.updated_at AT TIME ZONE 'Europe/Moscow','DD.MM HH24:MI'),
        'unread',(SELECT count(*) FROM direct_messages d WHERE d.conversation_id=c.id AND d.sender_id<>$1 AND
        CASE WHEN $2 THEN r.message_id IS NULL OR d.id>r.message_id ELSE NOT d.is_read END))
       FROM recent c JOIN modules m ON m.id=c.module_id
       JOIN users u ON u.id=CASE WHEN $2 OR c.seller_id=$1 THEN c.buyer_id ELSE c.seller_id END
       JOIN LATERAL(SELECT body,sender_id FROM direct_messages WHERE conversation_id=c.id ORDER BY created_at DESC,id DESC LIMIT 1) latest ON true
       LEFT JOIN staff_conversation_reads r ON $2 AND r.conversation_id=c.id AND r.staff_id=$1
       ORDER BY c.updated_at DESC,c.id DESC")
       .bind(id).bind(staff).fetch_all(&state.db).await?;
    Ok(visitor::no_store(Json(rows)))
}
#[derive(Deserialize, Default)]
#[serde(default)]
pub struct Panel {
    seller: bool,
    staff: bool,
}

#[derive(Deserialize)]
pub struct Mute {
    muted: bool,
    seller: bool,
}
pub async fn mute(
    State(state): State<AppState>,
    Path(thread): Path<Uuid>,
    headers: HeaderMap,
    Json(q): Json<Mute>,
) -> Result<StatusCode, AppError> {
    require_same_origin(&state, &headers)?;
    let user = if q.seller {
        media::seller_id(&state, &headers).await?
    } else if let Some(user) = customer::current(&state, &headers).await? {
        user.id
    } else {
        visitor::current(&state, &headers)
            .await?
            .ok_or(AppError::Unauthorized)?
    };
    if q.muted {
        sqlx::query("INSERT INTO dm_mutes SELECT id,$2 FROM conversations WHERE id=$1 AND $2 IN (buyer_id,seller_id) ON CONFLICT DO NOTHING").bind(thread).bind(user).execute(&state.db).await?;
    } else {
        sqlx::query("DELETE FROM dm_mutes WHERE conversation_id=$1 AND user_id=$2")
            .bind(thread)
            .bind(user)
            .execute(&state.db)
            .await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

// Shared WebAssembly memory is scoped to the three conversation documents.
// Leave login, payment windows and unrelated pages in their original browsing groups.
fn thread_response(page: impl IntoResponse) -> Response {
    let mut response = visitor::no_store(page);
    let headers = response.headers_mut();
    headers.insert("cross-origin-opener-policy", axum::http::HeaderValue::from_static("same-origin"));
    headers.insert("cross-origin-embedder-policy", axum::http::HeaderValue::from_static("require-corp"));
    response
}
