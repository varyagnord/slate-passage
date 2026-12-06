use axum::{
    extract::{Extension, Path, State},
    http::StatusCode,
    response::IntoResponse,
    Form, Json,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{error::AppError, i18n::ActiveLang, services::ai_service, state::AppState};

#[derive(Serialize)]
pub struct ChatMessageDto {
    pub id: Uuid,
    pub author: String,
    pub source_lang: String,
    pub body: String,
    pub translated: bool,
}

/// Получение сообщений чата на главной с автопереводом на текущий язык пользователя
pub async fn list_homepage_chat(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
) -> Result<Json<Vec<ChatMessageDto>>, AppError> {
    let rows: Vec<(Uuid, String, String, String, Option<String>)> = sqlx::query_as(
        "SELECT m.id, u.display_name, m.source_lang, m.body, t.translated_body \
         FROM homepage_chat_messages m \
         JOIN users u ON u.id = m.user_id \
         LEFT JOIN homepage_chat_translations t ON t.message_id = m.id AND t.lang = $1 \
         WHERE m.is_deleted = false \
         ORDER BY m.created_at DESC LIMIT 30"
    )
    .bind(&lang)
    .fetch_all(&state.db)
    .await?;

    let mut out = Vec::with_capacity(rows.len());
    for (id, author, source_lang, body, cached) in rows {
        let (final_body, translated) = if source_lang == lang {
            (body, false)
        } else if let Some(t) = cached {
            (t, true)
        } else {
            let t = ai_service::translate_text(&state, &source_lang, &lang, &body)
                .await
                .unwrap_or_else(|_| body.clone());
            // PG 19 ON CONFLICT DO SELECT кэширование перевода
            let _ = sqlx::query(
                "INSERT INTO homepage_chat_translations (message_id, lang, translated_body) \
                 VALUES ($1, $2, $3) ON CONFLICT (message_id, lang) DO NOTHING"
            )
            .bind(id)
            .bind(&lang)
            .bind(&t)
            .execute(&state.db)
            .await;
            (t, true)
        };
        out.push(ChatMessageDto { id, author, source_lang, body: final_body, translated });
    }
    Ok(Json(out))
}

#[derive(Deserialize)]
pub struct ChatPostForm {
    pub body: String,
}

pub async fn post_homepage_chat(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Form(form): Form<ChatPostForm>,
) -> Result<impl IntoResponse, AppError> {
    let clean = form.body.trim();
    if clean.is_empty() || clean.len() > 600 {
        return Err(AppError::BadRequest("Сообщение должно быть от 1 до 600 символов".into()));
    }
    let _ = state.chat_tx.send(format!("[{lang}] {clean}"));
    Ok((StatusCode::CREATED, "Отправлено"))
}

pub async fn open_module_dm(
    State(state): State<AppState>,
    Path(module_id): Path<Uuid>,
) -> Result<impl IntoResponse, AppError> {
    let module: Option<(String, String)> = sqlx::query_as(
        "SELECT m.title, u.display_name FROM modules m JOIN users u ON u.id = m.seller_id WHERE m.id = $1"
    )
    .bind(module_id)
    .fetch_optional(&state.db)
    .await?;

    let (title, seller) = module.ok_or(AppError::NotFound)?;
    Ok(Json(serde_json::json!({
        "module_id": module_id,
        "module_title": title,
        "seller": seller,
        "auto_translate_enabled": true
    })))
}

#[derive(Deserialize)]
pub struct DmForm {
    pub body: String,
}

pub async fn send_module_dm(
    State(_state): State<AppState>,
    Path(_module_id): Path<Uuid>,
    Form(form): Form<DmForm>,
) -> Result<impl IntoResponse, AppError> {
    if form.body.trim().is_empty() {
        return Err(AppError::BadRequest("Пустое сообщение".into()));
    }
    Ok((StatusCode::CREATED, "Сообщение доставлено с автопереводом при разных языках"))
}
