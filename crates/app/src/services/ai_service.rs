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
    let url = format!(
        "{}/chat/completions",
        state.config.ai_base_url.trim_end_matches('/')
    );
    let body = OpenAiChatRequest {
        model: model.to_string(),
        temperature,
        messages: vec![
            OpenAiMessage {
                role: "system".into(),
                content: system_prompt.into(),
            },
            OpenAiMessage {
                role: "user".into(),
                content: user_prompt.into(),
            },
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
async fn translate_text(
    state: &AppState,
    job: Uuid,
    part: &str,
    source: &str,
    target: &str,
    text: &str,
) -> anyhow::Result<String> {
    if source == target {
        return Ok(text.to_owned());
    }
    let system = format!(
        "Technical translation from {source} to {target}. Preserve all HTML, code blocks, filenames, PHP identifiers and product names. Return only the translation."
    );
    if super::ai_provider::stored(state).await?.is_some() {
        let provider = super::ai_provider::Provider::load(state).await?;
        anyhow::ensure!(provider.settings.translation, "Перевод ИИ выключен");
        anyhow::ensure!(
            super::ai_provider::reserve(
                state,
                &provider.settings,
                None,
                text.len() as i64 + i64::from(provider.settings.output_tokens) + 300
            )
            .await?,
            "Достигнут дневной лимит ИИ"
        );
        provider
            .complete(&format!("{job}:{part}"), &system, text)
            .await
    } else {
        anyhow::ensure!(
            !state.config.ai_api_key.is_empty(),
            "Перевод ИИ не настроен"
        );
        call_openai_compatible(state, &state.config.ai_translate_model, &system, text, 0.2).await
    }
}

/// Постановка статьи блога в очередь автоперевода на все остальные 11 языков сайта
pub async fn enqueue_blog_translations(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    post_id: Uuid,
    source_lang: &str,
) -> sqlx::Result<()> {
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
            "INSERT INTO background_jobs (job_type, payload) VALUES ('translate_blog_post', $1)",
        )
        .bind(payload)
        .execute(&mut **tx)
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
    let job: Option<(Uuid, String, serde_json::Value, i32)> = sqlx::query_as(
        "SELECT id, job_type, payload, attempts FROM background_jobs \
         WHERE (status = 'queued' AND run_after <= now()) OR (status = 'running' AND lease_until < now() AND attempts < 3) \
         ORDER BY created_at ASC \
         FOR UPDATE SKIP LOCKED LIMIT 1",
    )
    .fetch_optional(&mut *tx)
    .await?;

    let Some((job_id, job_type, payload, attempts)) = job else {
        return Ok(());
    };

    sqlx::query(
        "UPDATE background_jobs SET status = 'running', attempts = attempts + 1, lease_until = now()+interval '10 minutes' WHERE id = $1",
    )
    .bind(job_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    let result: anyhow::Result<()> = match job_type.as_str() {
        "translate_blog_post" => handle_blog_translation(state, job_id, &payload).await,
        "translate_public_locale" => super::public_locales::translate(state, job_id, &payload).await,
        "translate_dm" => handle_dm_translation(state, job_id, &payload).await,
        "ai_blog_draft" => super::blog_drafts::generate(state, job_id, &payload).await,
        "index_catalog" => super::catalog_ai::index(state, job_id).await,
        "index_docs" => super::docs_ai::index(state,job_id,&payload).await,
        _ => Ok(()),
    };

    match result {
        Ok(()) => {
            sqlx::query("UPDATE background_jobs SET status = 'done', lease_until=NULL WHERE id = $1 AND attempts=$2")
                .bind(job_id).bind(attempts+1)
                .execute(&state.db)
                .await?;
        }
        Err(e) => {
            tracing::warn!(job = %job_id, kind = %job_type, "Запрос ИИ завершился ошибкой");
            let retry = attempts < 2
                && e.chain().any(|cause| {
                    cause
                        .downcast_ref::<reqwest::Error>()
                        .is_some_and(|error| error.is_connect() || error.is_timeout())
                });
            let mut finalize = state.db.begin().await?;
            let changed = sqlx::query("UPDATE background_jobs
                SET status=CASE WHEN $3 THEN 'queued' ELSE 'failed' END,
                    run_after=now()+ interval '45 seconds', lease_until=NULL, last_error='Ошибка выполнения задачи'
                WHERE id=$1 AND attempts=$2")
                .bind(job_id).bind(attempts+1).bind(retry).execute(&mut *finalize).await?;
            if !retry
                && changed.rows_affected() != 0
                && job_type == "ai_blog_draft"
                && let Some(id) = payload["draft"]
                    .as_str()
                    .and_then(|value| Uuid::parse_str(value).ok())
            {
                sqlx::query(
                    "UPDATE ai_blog_drafts SET status='failed' WHERE id=$1 AND status='queued'",
                )
                .bind(id)
                .execute(&mut *finalize)
                .await?;
            }
            finalize.commit().await?;
        }
    }
    Ok(())
}

async fn handle_blog_translation(
    state: &AppState,
    job: Uuid,
    payload: &serde_json::Value,
) -> anyhow::Result<()> {
    let post_id: Uuid = serde_json::from_value(payload["post_id"].clone())?;
    let source_lang = payload["source_lang"].as_str().unwrap_or("ru");
    let target_lang = payload["target_lang"].as_str().unwrap_or("en");

    let row: (String, String, String, i64) = sqlx::query_as(
        "SELECT t.title,t.excerpt,t.content_html,(extract(epoch FROM p.updated_at)*1000000)::bigint
         FROM blog_post_translations t JOIN blog_posts p ON p.id=t.post_id
         WHERE t.post_id=$1 AND t.lang=$2"
    )
    .bind(post_id)
    .bind(source_lang)
    .fetch_one(&state.db)
    .await?;

    let t_title = translate_text(state, job, "title", source_lang, target_lang, &row.0).await?;
    let t_excerpt = translate_text(state, job, "excerpt", source_lang, target_lang, &row.1).await?;
    let t_html = ammonia::clean(
        &translate_text(state, job, "article", source_lang, target_lang, &row.2).await?,
    );

    let mut tx = state.db.begin().await?;
    let current: Option<i64> = sqlx::query_scalar(
        "SELECT (extract(epoch FROM updated_at)*1000000)::bigint FROM blog_posts WHERE id=$1 FOR SHARE"
    ).bind(post_id).fetch_optional(&mut *tx).await?;
    if current != Some(row.3) { return Ok(()); }
    sqlx::query(
        "INSERT INTO blog_post_translations (post_id, lang, title, excerpt, content_html, is_ai_translated) \
         VALUES ($1, $2, $3, $4, $5, true) \
         ON CONFLICT (post_id, lang) DO UPDATE SET title = EXCLUDED.title, excerpt = EXCLUDED.excerpt, \
         content_html = EXCLUDED.content_html, updated_at = now()
         WHERE blog_post_translations.is_ai_translated"
    )
    .bind(post_id)
    .bind(target_lang)
    .bind(t_title)
    .bind(t_excerpt)
    .bind(t_html)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn handle_dm_translation(
    state: &AppState,
    job: Uuid,
    payload: &serde_json::Value,
) -> anyhow::Result<()> {
    let msg_id: Uuid = serde_json::from_value(payload["message_id"].clone())?;
    let source_lang = payload["source_lang"].as_str().unwrap_or("ru");
    let target_lang = payload["target_lang"].as_str().unwrap_or("en");
    let body = payload["body"].as_str().unwrap_or_default();

    let translated = translate_text(state, job, "message", source_lang, target_lang, body).await?;
    sqlx::query(
        "INSERT INTO direct_message_translations (message_id, lang, translated_body) \
         VALUES ($1, $2, $3) ON CONFLICT (message_id, lang) DO NOTHING",
    )
    .bind(msg_id)
    .bind(target_lang)
    .bind(translated)
    .execute(&state.db)
    .await?;
    Ok(())
}
