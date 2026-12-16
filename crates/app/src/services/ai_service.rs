use serde::{Deserialize, Serialize};
use sqlx::postgres::PgListener;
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
        let provider = if matches!(part, "title" | "excerpt" | "article") {
            super::ai_provider::Provider::for_task(state, super::text_routes::Task::Translations).await?
        } else {
            super::ai_provider::Provider::load(state).await?
        };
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

const JOB_CHANNEL: &str = "miropencart_background_jobs";
const MAX_ATTEMPTS: i32 = 3;
const SAFETY_POLL: Duration = Duration::from_secs(30);

/// Listen before checking for work. The database remains the source of truth
/// when notifications are coalesced, lost during reconnect, or arrive early.
pub async fn run_background_worker(state: AppState) {
    let mut listener = None;
    loop {
        if listener.is_none() {
            let subscribe = async {
                let mut connection = PgListener::connect(&state.config.database_url).await?;
                connection.eager_reconnect(false);
                connection.listen(JOB_CHANNEL).await?;
                Ok::<_, sqlx::Error>(connection)
            };
            match tokio::time::timeout(Duration::from_secs(2), subscribe).await {
                Ok(Ok(connection)) => listener = Some(connection),
                _ => tracing::warn!("Background jobs listening is unavailable"),
            }
        }

        let wait = match process_next_job(&state).await {
            Ok(true) => continue,
            Ok(false) => match next_job_deadline(&state).await {
                Ok(delay) => delay,
                Err(err) => {
                    tracing::warn!(error = ?err, "Background job deadline check failed");
                    SAFETY_POLL
                }
            },
            Err(err) => {
                tracing::warn!(error = ?err, "Background job processing failed");
                SAFETY_POLL
            }
        };
        match &mut listener {
            Some(connection) => {
                if let Ok(Ok(None) | Err(_)) = tokio::time::timeout(wait, connection.try_recv()).await {
                    listener = None;
                }
            }
            None => tokio::time::sleep(wait).await,
        }
    }
}

async fn next_job_deadline(state: &AppState) -> sqlx::Result<Duration> {
    let seconds: Option<f64> = sqlx::query_scalar(
        "WITH expired AS (
            SELECT id FROM background_jobs
            WHERE status='running' AND lease_until <= now() AND attempts >= $1
            FOR UPDATE SKIP LOCKED
         ), failed AS (
            UPDATE background_jobs j SET status='failed', lease_until=NULL, last_error='Истёк срок выполнения задачи'
            FROM expired WHERE j.id=expired.id
            RETURNING j.job_type, j.payload
         ), failed_drafts AS (
            UPDATE ai_blog_drafts d SET status='failed'
            FROM failed f
            WHERE f.job_type='ai_blog_draft' AND d.status='queued'
              AND d.id=CASE WHEN pg_input_is_valid(f.payload->>'draft', 'uuid')
                            THEN (f.payload->>'draft')::uuid END
         )
         SELECT extract(epoch FROM least(
            (SELECT min(run_after) FROM background_jobs WHERE status='queued'),
            (SELECT min(lease_until) FROM background_jobs
             WHERE status='running' AND (attempts < $1 OR lease_until > now()))
         ) - now())::float8",
    )
    .bind(MAX_ATTEMPTS)
    .fetch_one(&state.db)
    .await?;
    Ok(seconds.map_or(SAFETY_POLL, |seconds| {
        Duration::from_secs_f64(seconds.clamp(0.25, SAFETY_POLL.as_secs_f64()))
    }))
}

async fn process_next_job(state: &AppState) -> anyhow::Result<bool> {
    let job: Option<(Uuid, String, serde_json::Value, i32)> = sqlx::query_as(
        "WITH next AS (
            SELECT id FROM background_jobs
            WHERE (status='queued' AND run_after <= now())
               OR (status='running' AND lease_until <= now() AND attempts < $1)
            ORDER BY created_at, id
            FOR UPDATE SKIP LOCKED LIMIT 1
         )
         UPDATE background_jobs j SET status='running', attempts=j.attempts+1, lease_until=now()+interval '10 minutes'
         FROM next WHERE j.id=next.id
         RETURNING j.id,j.job_type,j.payload,j.attempts",
    )
    .bind(MAX_ATTEMPTS)
    .fetch_optional(&state.db)
    .await?;
    let Some((job_id, job_type, payload, attempts)) = job else {
        return Ok(false);
    };

    let result: anyhow::Result<()> = match job_type.as_str() {
        "translate_blog_post" => handle_blog_translation(state, job_id, &payload).await,
        "translate_public_locale" => super::public_locales::translate(state, job_id, &payload).await,
        "translate_dm" => handle_dm_translation(state, job_id, &payload).await,
        "ai_blog_draft" => super::blog_drafts::generate(state, job_id, &payload).await,
        "index_catalog" => super::catalog_ai::index(state, job_id).await,
        "editorial_index" => super::editorial::index(state,job_id).await,
        "archive_comparisons" => super::archive_comparison::refresh(state,job_id).await,
        "index_docs" => super::docs_ai::index(state,job_id,&payload).await,
        _ => Ok(()),
    };

    match result {
        Ok(()) => {
            sqlx::query("UPDATE background_jobs SET status = 'done', lease_until=NULL WHERE id = $1 AND attempts=$2 AND status='running'")
                .bind(job_id).bind(attempts)
                .execute(&state.db)
                .await?;
        }
        Err(e) => {
            tracing::warn!(job = %job_id, kind = %job_type, "Запрос ИИ завершился ошибкой");
            let retry = attempts < MAX_ATTEMPTS
                && e.chain().any(|cause| {
                    cause
                        .downcast_ref::<reqwest::Error>()
                        .is_some_and(|error| error.is_connect() || error.is_timeout())
                });
            let mut finalize = state.db.begin().await?;
            let changed = sqlx::query("UPDATE background_jobs
                SET status=CASE WHEN $3 THEN 'queued' ELSE 'failed' END,
                    run_after=now()+ interval '45 seconds', lease_until=NULL, last_error='Ошибка выполнения задачи'
                WHERE id=$1 AND attempts=$2 AND status='running'")
                .bind(job_id).bind(attempts).bind(retry).execute(&mut *finalize).await?;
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
    Ok(true)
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
