use serde::{Deserialize, Serialize};
use std::time::Duration;
use uuid::Uuid;

use crate::{i18n::SUPPORTED_LANGS, state::AppState};

#[derive(Serialize)]
struct OpenAiChatRequest {
    model: String,
    temperature: f32,
    messages: Vec<OpenAiMessage>,
}

#[derive(Serialize, Deserialize)]
struct OpenAiMessage {
    role: String,
    content: String,
}

#[derive(Deserialize)]
struct OpenAiChatResponse {
    choices: Vec<OpenAiChoice>,
}

#[derive(Deserialize)]
struct OpenAiChoice {
    message: OpenAiMessage,
}

/// Вызов кастомного OpenAI-совместимого эндпоинта владельца
pub async fn call_openai_compatible(
    state: &AppState,
    model: &str,
    system_prompt: &str,
    user_prompt: &str,
    temperature: f32,
) -> anyhow::Result<String> {
    let url = format!("{}/chat/completions", state.config.ai_base_url.trim_end_matches('/'));
    let body = OpenAiChatRequest {
        model: model.to_string(),
        temperature,
        messages: vec![
            OpenAiMessage { role: "system".into(), content: system_prompt.into() },
            OpenAiMessage { role: "user".into(), content: user_prompt.into() },
        ],
    };

    let resp: OpenAiChatResponse = state
        .http
        .post(url)
        .bearer_auth(&state.config.ai_api_key)
        .json(&body)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    resp.choices
        .into_iter()
        .next()
        .map(|c| c.message.content.trim().to_string())
        .ok_or_else(|| anyhow::anyhow!("Empty AI completion"))
}

/// Качественный технический перевод текста/HTML с защитой кода и терминов OpenCart
pub async fn translate_text(
    state: &AppState,
    source_lang: &str,
    target_lang: &str,
    text: &str,
) -> anyhow::Result<String> {
    if source_lang == target_lang || state.config.ai_api_key.is_empty() {
        return Ok(text.to_string());
    }
    let system = format!(
        "You are a senior technical translator for an OpenCart module marketplace. \
         Translate accurately from '{source_lang}' to '{target_lang}'. \
         STRICTLY preserve all HTML tags, <code>/<pre> blocks, file names (.ocmod.zip, install.xml), \
         OpenCart paths, PHP identifiers, and product names. Return ONLY the translated content."
    );
    call_openai_compatible(state, &state.config.ai_translate_model, &system, text, 0.2).await
}

/// Постановка статьи блога в очередь автоперевода на все остальные 11 языков сайта
pub async fn enqueue_blog_translations(state: &AppState, post_id: Uuid, source_lang: &str) -> sqlx::Result<()> {
    for (lang, _) in SUPPORTED_LANGS {
        if *lang == source_lang {
            continue;
        }
        let payload = serde_json::json!({
            "post_id": post_id,
            "source_lang": source_lang,
            "target_lang": lang
        });
        sqlx::query(
            "INSERT INTO background_jobs (job_type, payload) VALUES ('translate_blog_post', $1)"
        )
        .bind(payload)
        .execute(&state.db)
        .await?;
    }
    Ok(())
}

/// Фоновый воркер поверх PostgreSQL SKIP LOCKED (без Redis/RabbitMQ)
pub async fn run_background_worker(state: AppState) {
    let mut tick = tokio::time::interval(Duration::from_secs(5));
    loop {
        tick.tick().await;
        if let Err(err) = process_next_job(&state).await {
            tracing::warn!(error = ?err, "Background job tick warning");
        }
    }
}

async fn process_next_job(state: &AppState) -> anyhow::Result<()> {
    let mut tx = state.db.begin().await?;
    let job: Option<(Uuid, String, serde_json::Value)> = sqlx::query_as(
        "SELECT id, job_type, payload FROM background_jobs \
         WHERE status = 'queued' AND run_after <= now() \
         ORDER BY created_at ASC \
         FOR UPDATE SKIP LOCKED LIMIT 1"
    )
    .fetch_optional(&mut *tx)
    .await?;

    let Some((job_id, job_type, payload)) = job else {
        return Ok(());
    };

    sqlx::query("UPDATE background_jobs SET status = 'running', attempts = attempts + 1 WHERE id = $1")
        .bind(job_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;

    let result: anyhow::Result<()> = match job_type.as_str() {
        "translate_blog_post" => handle_blog_translation(state, &payload).await,
        "translate_dm" => handle_dm_translation(state, &payload).await,
        _ => Ok(()),
    };

    match result {
        Ok(()) => {
            sqlx::query("UPDATE background_jobs SET status = 'done' WHERE id = $1")
                .bind(job_id)
                .execute(&state.db)
                .await?;
        }
        Err(e) => {
            sqlx::query("UPDATE background_jobs SET status = 'failed', last_error = $2 WHERE id = $1")
                .bind(job_id)
                .bind(e.to_string())
                .execute(&state.db)
                .await?;
        }
    }
    Ok(())
}

async fn handle_blog_translation(state: &AppState, payload: &serde_json::Value) -> anyhow::Result<()> {
    let post_id: Uuid = serde_json::from_value(payload["post_id"].clone())?;
    let source_lang = payload["source_lang"].as_str().unwrap_or("ru");
    let target_lang = payload["target_lang"].as_str().unwrap_or("en");

    let row: (String, String, String) = sqlx::query_as(
        "SELECT title, excerpt, content_html FROM blog_post_translations WHERE post_id = $1 AND lang = $2"
    )
    .bind(post_id)
    .bind(source_lang)
    .fetch_one(&state.db)
    .await?;

    let t_title = translate_text(state, source_lang, target_lang, &row.0).await?;
    let t_excerpt = translate_text(state, source_lang, target_lang, &row.1).await?;
    let t_html = ammonia::clean(&translate_text(state, source_lang, target_lang, &row.2).await?);

    sqlx::query(
        "INSERT INTO blog_post_translations (post_id, lang, title, excerpt, content_html, is_ai_translated) \
         VALUES ($1, $2, $3, $4, $5, true) \
         ON CONFLICT (post_id, lang) DO UPDATE SET title = EXCLUDED.title, excerpt = EXCLUDED.excerpt, \
         content_html = EXCLUDED.content_html, updated_at = now()"
    )
    .bind(post_id)
    .bind(target_lang)
    .bind(t_title)
    .bind(t_excerpt)
    .bind(t_html)
    .execute(&state.db)
    .await?;
    Ok(())
}

async fn handle_dm_translation(state: &AppState, payload: &serde_json::Value) -> anyhow::Result<()> {
    let msg_id: Uuid = serde_json::from_value(payload["message_id"].clone())?;
    let source_lang = payload["source_lang"].as_str().unwrap_or("ru");
    let target_lang = payload["target_lang"].as_str().unwrap_or("en");
    let body = payload["body"].as_str().unwrap_or_default();

    let translated = translate_text(state, source_lang, target_lang, body).await?;
    sqlx::query(
        "INSERT INTO direct_message_translations (message_id, lang, translated_body) \
         VALUES ($1, $2, $3) ON CONFLICT (message_id, lang) DO NOTHING"
    )
    .bind(msg_id)
    .bind(target_lang)
    .bind(translated)
    .execute(&state.db)
    .await?;
    Ok(())
}
