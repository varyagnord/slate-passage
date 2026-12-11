use axum::{
    Form, Json,
    extract::{Extension, Path, State},
    http::HeaderMap,
    response::{IntoResponse, Redirect, Response},
};
use miropencart_templates::{
    AdminInboxTemplate, ModuleThreadMessagesBlockTemplate, ModuleThreadTemplate, SellerInboxTemplate,
    ThreadMessage, ThreadSummary,
};
use serde::Deserialize;
use uuid::Uuid;

use super::{
    auth::{AdminSession, require_same_origin},
    customer, media, visitor, writing,
};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    state::AppState,
};

#[derive(sqlx::FromRow)]
struct ModuleContact {
    title: String,
    slug: String,
    seller_id: Uuid,
    seller: String,
}

async fn contact(state: &AppState, id: Uuid) -> Result<ModuleContact, AppError> {
    sqlx::query_as(
        "SELECT m.title, m.slug, m.seller_id, u.display_name AS seller
         FROM modules m JOIN users u ON u.id = m.seller_id
         WHERE m.id = $1 AND m.status = 'published' AND NOT u.is_anonymized",
    )
    .bind(id)
    .fetch_optional(&state.db)
    .await?
    .ok_or(AppError::NotFound)
}

pub async fn open_module_dm(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path(module_id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let module = contact(&state, module_id).await?;
    let session = customer::current(&state, &headers).await?;
    let visitor = if let Some(customer) = &session {
        Some(customer.id)
    } else {
        visitor::current(&state, &headers).await?
    };
    let mut messages = Vec::new();
    if let Some(buyer) = visitor
        && let Some(thread) = sqlx::query_scalar(
            "SELECT id FROM conversations WHERE module_id = $1 AND buyer_id = $2 AND seller_id = $3",
        )
        .bind(module_id)
        .bind(buyer)
        .bind(module.seller_id)
        .fetch_optional(&state.db)
        .await?
    {
        messages = thread_messages(&state, thread, buyer, &lang).await?;
    }
    Ok(visitor::no_store(HtmlTemplate(ModuleThreadTemplate {
        lang,
        title: module.title,
        module_slug: module.slug,
        seller: module.seller,
        form_action: format!("/messages/module/{module_id}"),
        staff: false,
        seller_view: false,
        assistant: session.is_some() && writing::private_enabled(),
        messages,
    })))
}

#[derive(Deserialize)]
pub struct DmForm {
    body: String,
}

pub async fn send_module_dm(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path(module_id): Path<Uuid>,
    headers: HeaderMap,
    Form(form): Form<DmForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let body = validated_body(&form.body)?;
    let module = contact(&state, module_id).await?;
    let session = customer::current(&state, &headers).await?;
    let guest = if session.is_none() { Some(visitor::get_or_create(&state, &headers).await?) } else { None };
    let author = session.as_ref().map(|user| user.id).or_else(|| guest.as_ref().map(|visitor| visitor.id))
        .ok_or(AppError::Unauthorized)?;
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
    insert_message(&mut tx, thread, author, &lang, body).await?;
    tx.commit().await?;
    if headers.contains_key("hx-request") {
        let messages = thread_messages(&state, thread, author, &lang).await?;
        let fragment = HtmlTemplate(ModuleThreadMessagesBlockTemplate { messages });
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
pub struct InboxQuery { unread: bool }

pub async fn inbox(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Extension(staff): Extension<AdminSession>,
    headers: HeaderMap,
    axum::extract::Query(query): axum::extract::Query<InboxQuery>,
) -> Result<Response, AppError> {
    let threads = summaries(&state, None, Some(staff.user_id), query.unread).await?;
    if headers.get("hx-request").is_some_and(|v| v=="true")
        && !headers.get("hx-history-restore-request").is_some_and(|v| v=="true") {
        return Ok(HtmlTemplate(miropencart_templates::AdminInboxBlock { threads, unread: query.unread }).into_response());
    }
    Ok(HtmlTemplate(AdminInboxTemplate { lang, threads, unread: query.unread }).into_response())
}

async fn summaries(state: &AppState, seller: Option<Uuid>, staff: Option<Uuid>, unread_only: bool) -> Result<Vec<ThreadSummary>, AppError> {
    let rows: Vec<(Uuid, String, String, String, String, String, bool)> = sqlx::query_as(
        "SELECT c.id, m.title, buyer.display_name, seller.display_name, left(latest.body, 160),
                to_char(c.updated_at AT TIME ZONE 'Europe/Moscow', 'DD.MM HH24:MI')
         FROM conversations c JOIN modules m ON m.id=c.module_id
         JOIN users buyer ON buyer.id=c.buyer_id JOIN users seller ON seller.id=c.seller_id
         JOIN LATERAL (
            SELECT body FROM direct_messages WHERE conversation_id=c.id
            ORDER BY created_at DESC, id DESC LIMIT 1
         ) latest ON true
         LEFT JOIN staff_conversation_reads r ON r.conversation_id=c.id AND r.staff_id=$2
         CROSS JOIN LATERAL(SELECT $2::uuid IS NOT NULL AND EXISTS(
             SELECT FROM direct_messages m WHERE m.conversation_id=c.id AND m.sender_id IN(c.buyer_id,c.seller_id)
             AND (r.message_id IS NULL OR m.id>r.message_id)) AS unread) u
         WHERE ($1::uuid IS NULL OR c.seller_id=$1) AND (NOT $3 OR u.unread)
         ORDER BY c.updated_at DESC, c.id DESC LIMIT 100",
    )
    .bind(seller).bind(staff).bind(unread_only)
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
    Ok(visitor::no_store(HtmlTemplate(SellerInboxTemplate { lang, threads })))
}

pub async fn seller_thread(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path(thread): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let seller = media::seller_id(&state, &headers).await?;
    let (title, module_slug, buyer): (String, String, String) = sqlx::query_as(
        "SELECT m.title,m.slug,u.display_name FROM conversations c JOIN modules m ON m.id=c.module_id
         JOIN users u ON u.id=c.buyer_id WHERE c.id=$1 AND c.seller_id=$2"
    ).bind(thread).bind(seller).fetch_optional(&state.db).await?.ok_or(AppError::NotFound)?;
    let messages = thread_messages(&state, thread, seller, &lang).await?;
    Ok(visitor::no_store(HtmlTemplate(ModuleThreadTemplate {
        lang, title, module_slug, seller: buyer, messages, staff: false, seller_view: true,
        assistant: writing::private_enabled(), form_action: format!("/seller/messages/{thread}"),
    })))
}

pub async fn seller_reply(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path(thread): Path<Uuid>,
    headers: HeaderMap,
    Form(form): Form<DmForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let seller = media::seller_id(&state, &headers).await?;
    let body = validated_body(&form.body)?;
    let mut tx = state.db.begin().await?;
    let updated = sqlx::query("UPDATE conversations SET updated_at=now() WHERE id=$1 AND seller_id=$2")
        .bind(thread).bind(seller).execute(&mut *tx).await?;
    if updated.rows_affected() != 1 { return Err(AppError::NotFound); }
    insert_message(&mut tx, thread, seller, &lang, body).await?;
    tx.commit().await?;
    if headers.contains_key("hx-request") {
        let messages = thread_messages(&state, thread, seller, &lang).await?;
        return Ok(visitor::no_store(HtmlTemplate(ModuleThreadMessagesBlockTemplate { messages })));
    }
    Ok(visitor::no_store(Redirect::to(&format!("/seller/messages/{thread}#messages"))))
}

pub async fn seller_assist(
    State(state): State<AppState>,
    Path(thread): Path<Uuid>,
    headers: HeaderMap,
    Json(input): Json<writing::Input>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let seller = media::seller_id(&state, &headers).await?;
    let owned: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM conversations WHERE id=$1 AND seller_id=$2)")
        .bind(thread).bind(seller).fetch_one(&state.db).await?;
    if !owned { return Err(AppError::NotFound); }
    writing::conversation(&state, seller, thread, input).await
}

pub async fn buyer_assist(
    State(state): State<AppState>,
    Path(module): Path<Uuid>,
    headers: HeaderMap,
    Json(input): Json<writing::Input>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let buyer = customer::current(&state, &headers).await?.ok_or(AppError::Unauthorized)?;
    let contact = contact(&state, module).await?;
    let thread = sqlx::query_scalar("SELECT id FROM conversations WHERE module_id=$1 AND buyer_id=$2 AND seller_id=$3")
        .bind(module).bind(buyer.id).bind(contact.seller_id).fetch_optional(&state.db).await?;
    // A verified buyer can edit their draft before sending the first message.
    writing::conversation(&state, buyer.id, thread.unwrap_or(Uuid::nil()), input).await
}

pub async fn admin_thread(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Extension(admin): Extension<AdminSession>,
    Path(thread): Path<Uuid>,
) -> Result<impl IntoResponse, AppError> {
    let (title, module_slug, seller): (String, String, String) = sqlx::query_as(
        "SELECT m.title, m.slug, u.display_name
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
    Ok(HtmlTemplate(ModuleThreadTemplate {
        lang,
        title,
        module_slug,
        seller,
        staff: true,
        seller_view: false,
        assistant: false,
        messages,
        form_action: format!("/admin/messages/{thread}"),
    }))
}

pub async fn reply(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Extension(admin): Extension<AdminSession>,
    Path(thread): Path<Uuid>,
    headers: HeaderMap,
    Form(form): Form<DmForm>,
) -> Result<Response, AppError> {
    let body = validated_body(&form.body)?;
    let mut tx = state.db.begin().await?;
    let updated = sqlx::query("UPDATE conversations SET updated_at=now() WHERE id=$1")
        .bind(thread)
        .execute(&mut *tx)
        .await?;
    if updated.rows_affected() != 1 {
        return Err(AppError::NotFound);
    }
    insert_message(&mut tx, thread, admin.user_id, &lang, body).await?;
    tx.commit().await?;
    if headers.contains_key("hx-request") {
        let messages = thread_messages(&state, thread, admin.user_id, &lang).await?;
        return Ok(visitor::no_store(HtmlTemplate(ModuleThreadMessagesBlockTemplate { messages })));
    }
    Ok(Redirect::to(&format!("/admin/messages/{thread}#messages")).into_response())
}

async fn thread_messages(
    state: &AppState,
    thread: Uuid,
    who: Uuid,
    lang: &str,
) -> sqlx::Result<Vec<ThreadMessage>> {
    let rows: Vec<(String, String, String, bool)> = sqlx::query_as(
        "SELECT CASE WHEN m.sender_id = c.buyer_id OR m.sender_id = c.seller_id
                         THEN u.display_name ELSE 'Администрация' END,
                coalesce(t.translated_body, m.body),
                to_char(m.created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM HH24:MI'),
                m.sender_id = $2
         FROM direct_messages m JOIN users u ON u.id=m.sender_id
         JOIN conversations c ON c.id=m.conversation_id
         LEFT JOIN direct_message_translations t ON t.message_id=m.id AND t.lang=$3
         WHERE m.conversation_id=$1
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
        .map(|(author, body, written_at, own)| ThreadMessage {
            author,
            body,
            written_at,
            own,
        })
        .collect())
}

async fn insert_message(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    thread: Uuid,
    sender: Uuid,
    lang: &str,
    body: &str,
) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO direct_messages (conversation_id, sender_id, source_lang, body) VALUES ($1,$2,$3,$4)")
        .bind(thread)
        .bind(sender)
        .bind(lang)
        .bind(body)
        .execute(&mut **tx)
        .await?;
    Ok(())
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
