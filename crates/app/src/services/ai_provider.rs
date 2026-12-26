use std::{sync::OnceLock, time::Duration};

use aes_gcm::{
    Aes256Gcm, KeyInit, Nonce,
    aead::{Aead, Payload},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{error::AppError, state::AppState};

pub const ORIGIN: &str = "https://api.easytokens.ru/v1";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DocsVoiceMode {
    #[default]
    Instant,
    Dictate,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub advisor: bool,
    pub docs: bool,
    pub docs_voice: bool,
    pub docs_voice_streaming: bool,
    pub docs_voice_mode: DocsVoiceMode,
    pub audio_model: String,
    pub audio_realtime_model: String,
    pub drafts: bool,
    pub writing: bool,
    pub translation: bool,
    pub forum_translation: bool,
    pub exchange_translation: bool,
    pub vector: bool,
    pub model: String,
    pub embedding_model: String,
    pub daily_requests: i32,
    pub daily_tokens: i64,
    pub output_tokens: i32,
}

/// The provider chooses the output length when the store has no configured ceiling.
pub(crate) fn with_output_limit(mut body: Value, limit: impl Into<i64>) -> Value {
    let limit = limit.into();
    if limit != 0 {
        body["max_tokens"] = Value::from(limit);
    }
    body
}

impl Settings {
    /// Estimate for admission accounting only. Never sent to the model as a cap.
    pub fn output_reserve(&self) -> i64 {
        if self.output_tokens == 0 { 1300 } else { i64::from(self.output_tokens) }
    }

    pub fn request_limits_enabled(&self) -> bool {
        self.daily_requests > 0
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            advisor: false,
            docs: false,
            docs_voice: false,
            docs_voice_streaming: false,
            docs_voice_mode: DocsVoiceMode::default(),
            audio_model: "gigaam_v3_transcribe".into(),
            audio_realtime_model: "gpt-live-transcribe".into(),
            drafts: false,
            writing: false,
            translation: false,
            forum_translation: true,
            exchange_translation: true,
            vector: false,
            model: String::new(),
            embedding_model: String::new(),
            daily_requests: 80,
            daily_tokens: 80_000,
            output_tokens: 1300,
        }
    }
}

pub struct Provider {
    pub(super) external: Option<(reqwest::Client,super::text_routes::External)>,
    pub settings: Settings,
    key: String,
    client: reqwest::Client,
    origin: String,
}

pub async fn stored(
    state: &AppState,
) -> sqlx::Result<Option<(sqlx::types::Json<Settings>, Option<Vec<u8>>)>> {
    sqlx::query_as("SELECT settings,secret_ciphertext FROM ai_settings")
        .fetch_optional(&state.db)
        .await
}

/// Moka L1 cached AI feature flags and key presence (`secret_ciphertext` is never cached).
pub async fn public_settings(state: &AppState) -> Result<Option<(Settings, bool)>, AppError> {
    let key = format!("ai:public_settings:{}", state.cache.ai_growth_epoch());
    let db = state.db.clone();
    let cached = state
        .cache
        .get_or_load::<Option<(Settings, bool)>, _, _>(
            key,
            |_| 512,
            move || async move {
                let row: Option<(sqlx::types::Json<Settings>, bool)> = sqlx::query_as(
                    "SELECT settings, secret_ciphertext IS NOT NULL FROM ai_settings",
                )
                .fetch_optional(&db)
                .await?;
                Ok(row.map(|(s, has_key)| (s.0, has_key)))
            },
        )
        .await?;
    Ok((*cached).clone())
}

pub async fn settings(state: &AppState) -> sqlx::Result<Settings> {
    if let Ok(opt) = public_settings(state).await {
        return Ok(opt.map(|(cfg, _)| cfg).unwrap_or_default());
    }
    Ok(stored(state)
        .await?
        .map(|(settings, _)| settings.0)
        .unwrap_or_default())
}

pub async fn configured_translation(state: &AppState) -> sqlx::Result<bool> {
    if let Ok(opt) = public_settings(state).await {
        return Ok(opt.map_or(!state.config.ai_api_key.is_empty(), |(cfg, has_key)| {
            cfg.translation && has_key
        }));
    }
    Ok(stored(state)
        .await?
        .map_or(!state.config.ai_api_key.is_empty(), |(s, key)| {
            s.0.translation && key.is_some()
        }))
}

fn cipher() -> anyhow::Result<Aes256Gcm> {
    let encoded = std::env::var("AI_SETTINGS_KEY")
        .map_err(|_| anyhow::anyhow!("AI_SETTINGS_KEY is missing"))?;
    let key = URL_SAFE_NO_PAD
        .decode(encoded.trim())
        .map_err(|_| anyhow::anyhow!("Invalid AI_SETTINGS_KEY"))?;
    Aes256Gcm::new_from_slice(&key).map_err(|_| anyhow::anyhow!("Invalid AI_SETTINGS_KEY"))
}

fn secret_payload(data: &[u8]) -> Payload<'_, '_> {
    Payload {
        msg: data,
        aad: b"miropencart/easytokens/api-key/v1",
    }
}

pub fn seal(value: &str) -> anyhow::Result<Vec<u8>> {
    let mut nonce = [0; 12];
    getrandom::fill(&mut nonce).map_err(|_| anyhow::anyhow!("Unable to generate key nonce"))?;
    let bytes = cipher()?
        .encrypt(
            Nonce::from(nonce).as_ref(),
            secret_payload(value.as_bytes()),
        )
        .map_err(|_| anyhow::anyhow!("Unable to encrypt API key"))?;
    Ok([nonce.as_slice(), &bytes].concat())
}

pub(super) fn unseal(value: &[u8]) -> anyhow::Result<String> {
    let (nonce, bytes) = value
        .split_at_checked(12)
        .ok_or_else(|| anyhow::anyhow!("Invalid API key ciphertext"))?;
    let nonce: [u8; 12] = nonce.try_into()?;
    let decrypted = cipher()?
        .decrypt(Nonce::from(nonce).as_ref(), secret_payload(bytes))
        .map_err(|_| anyhow::anyhow!("Unable to read API key"))?;
    Ok(String::from_utf8(decrypted)?)
}

// The gateway rejects keys over 128 bytes. Keep existing short keys stable.
fn embedding_key(key: &str) -> String {
    if key.len() <= 128 {
        key.to_owned()
    } else {
        format!("sha256:{}", super::signature_crypto::sha256(key.as_bytes()))
    }
}

#[test]
fn embedding_keys_fit_gateway_even_for_full_batches() {
    let short = "a".repeat(128);
    assert_eq!(embedding_key(&short), short);
    let batch = format!("blog-{}-{}", Uuid::now_v7(), "b".repeat(4 * 32));
    let key = embedding_key(&batch);
    assert!(key.is_ascii() && key.len() <= 128);
    assert_eq!(key, embedding_key(&batch));
    assert_ne!(key, embedding_key(&(batch + "c")));
}

impl Provider {
    pub async fn load(state: &AppState) -> anyhow::Result<Self> {
        let (settings, encrypted) = stored(state)
            .await?
            .ok_or_else(|| anyhow::anyhow!("Configure EasyTokens first"))?;
        let key =
            unseal(&encrypted.ok_or_else(|| anyhow::anyhow!("EasyTokens API key is missing"))?)?;
        Ok(Self {
            settings: settings.0,
            key,
            client: state.ai_http.clone(),
            external: None,
            origin: ORIGIN.into(),
        })
    }

    pub fn from_key(state: &AppState, settings: Settings, key: String) -> Self {
        Self {
            settings,
            key,
            client: state.ai_http.clone(),
            external: None,
            origin: ORIGIN.into(),
        }
    }

    pub(crate) fn api_key(&self) -> &str {
        &self.key
    }

    pub(crate) fn realtime_ws_url(&self) -> String {
        let base = if let Some(rest) = self.origin.strip_prefix("https://") {
            format!("wss://{rest}")
        } else if let Some(rest) = self.origin.strip_prefix("http://") {
            format!("ws://{rest}")
        } else {
            self.origin.clone()
        };
        format!("{}/realtime?intent=transcription", base.trim_end_matches('/'))
    }

    pub async fn models(&self) -> anyhow::Result<Vec<String>> {
        let response = self
            .client
            .get(format!("{}/models", self.origin))
            .bearer_auth(&self.key)
            .send()
            .await?;
        let payload = Self::response(response).await?;
        Ok(payload["data"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|row| row["external"].as_bool() == Some(false) || row["provider"] == "local")
            .filter_map(|row| row["id"].as_str().map(str::to_owned))
            .collect())
    }

    pub(super) async fn response(mut response: reqwest::Response) -> anyhow::Result<Value> {
        let status = response.status();
        anyhow::ensure!(status.is_success(), "EasyTokens HTTP {}", status.as_u16());
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            anyhow::ensure!(
                bytes.len() + chunk.len() <= 2 * 1024 * 1024,
                "EasyTokens response exceeds limit"
            );
            bytes.extend_from_slice(&chunk);
        }
        Ok(serde_json::from_slice(&bytes)?)
    }

    pub async fn complete(&self, key: &str, system: &str, input: &str) -> anyhow::Result<String> {
        if let Some((client,external)) = &self.external {
            return external.complete(client, system, input, self.settings.output_tokens).await;
        }
        let url = format!("{}/chat/completions", self.origin);
        let response = self.client.post(url).bearer_auth(&self.key).header("Idempotency-Key", key)
            .json(&with_output_limit(json!({"model": self.settings.model, "temperature": 0.2,
                "messages": [{"role":"system","content":system},{"role":"user","content":input}]}), self.settings.output_tokens))
            .send().await?;
        let payload = Self::response(response).await?;
        anyhow::ensure!(
            payload["choices"][0]["finish_reason"] != "length",
            "EasyTokens output reached token limit"
        );
        Ok(payload["choices"][0]["message"]["content"]
            .as_str()
            .filter(|text| !text.trim().is_empty())
            .ok_or_else(|| anyhow::anyhow!("Empty EasyTokens response"))?
            .trim()
            .to_owned())
    }

    pub async fn embeddings(&self, key: &str, inputs: &[String]) -> anyhow::Result<Vec<Vec<f32>>> {
        anyhow::ensure!(
            !self.settings.embedding_model.is_empty(),
            "Choose an embedding model"
        );
        let response = self
            .client
            .post(format!("{}/embeddings", self.origin))
            .bearer_auth(&self.key)
            .header("Idempotency-Key", embedding_key(key))
            .json(&json!({"model":self.settings.embedding_model,"input":inputs}))
            .send()
            .await?;
        let response = Self::response(response).await?;
        let mut indexed = response["data"]
            .as_array()
            .ok_or_else(|| anyhow::anyhow!("Invalid embeddings"))?
            .iter()
            .map(|row| -> anyhow::Result<(u64, Vec<f32>)> {
                let index = row["index"]
                    .as_u64()
                    .ok_or_else(|| anyhow::anyhow!("Invalid embedding index"))?;
                let vector = serde_json::from_value::<Vec<f32>>(row["embedding"].clone())?;
                anyhow::ensure!(
                    !vector.is_empty()
                        && vector.len() <= 4096
                        && vector.iter().all(|v| v.is_finite())
                        && vector.iter().any(|v| *v != 0.0),
                    "Invalid vector"
                );
                Ok((index, vector))
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        indexed.sort_by_key(|row| row.0);
        anyhow::ensure!(
            indexed.len() == inputs.len()
                && indexed.iter().enumerate().all(|(i, row)| row.0 == i as u64),
            "Unexpected embedding count"
        );
        Ok(indexed.into_iter().map(|(_, v)| v).collect())
    }
}

static SHARED_AI_HTTP: OnceLock<reqwest::Client> = OnceLock::new();

pub fn client() -> reqwest::Result<reqwest::Client> {
    if let Some(existing) = SHARED_AI_HTTP.get() {
        return Ok(existing.clone());
    }
    let built = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(45))
        .pool_idle_timeout(Duration::from_secs(90))
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let _ = SHARED_AI_HTTP.set(built.clone());
    Ok(built)
}

pub async fn reserve(
    state: &AppState,
    settings: &Settings,
    who: Option<Uuid>,
    cost: i64,
) -> Result<bool, AppError> {
    let mut tx = state.db.begin().await?;
    let scopes = [
        Some(("global".into(), settings.daily_requests)),
        who.map(|id| (id.to_string(), 8)),
    ];
    for (scope, request_limit) in scopes.into_iter().flatten() {
        let count = sqlx::query(
            "INSERT INTO ai_daily_usage (day,scope,requests,token_budget)
             SELECT (now() AT TIME ZONE 'Europe/Moscow')::date,$1,1,$3 WHERE ($4::bigint=0 OR $3::bigint<=$4::bigint)
             ON CONFLICT (day,scope) DO UPDATE SET requests=ai_daily_usage.requests+1,
                 token_budget=ai_daily_usage.token_budget+excluded.token_budget
             WHERE ($2::int IS NULL OR ai_daily_usage.requests < $2)
               AND ($4=0 OR ai_daily_usage.token_budget+excluded.token_budget <= $4)"
        ).bind(scope).bind(settings.request_limits_enabled().then_some(request_limit)).bind(cost).bind(settings.daily_tokens).execute(&mut *tx).await?.rows_affected();
        if count == 0 {
            return Ok(false);
        }
    }
    tx.commit().await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use axum::{
        Json, Router,
        http::HeaderMap,
        routing::{get, post},
    };
    use serde_json::Value;

    use super::*;

    #[tokio::test]
    #[ignore = "requires PostgreSQL; uses only a connection-local temporary table"]
    async fn unlimited_requests_still_enforce_the_shared_token_budget() {
        dotenvy::dotenv().ok();
        let config = crate::config::AppConfig::from_env().unwrap();
        let db = sqlx::postgres::PgPoolOptions::new().max_connections(1)
            .connect(&config.database_url).await.unwrap();
        sqlx::query("CREATE TEMP TABLE ai_daily_usage (
            day date, scope text, requests int NOT NULL, token_budget bigint NOT NULL,
            PRIMARY KEY(day,scope))").execute(&db).await.unwrap();
        let state = AppState::new(db, config).unwrap();
        let visitor = Uuid::now_v7();
        let mut settings = Settings { daily_tokens: 10_000_000, ..Settings::default() };
        sqlx::query("INSERT INTO ai_daily_usage SELECT (now() AT TIME ZONE 'Europe/Moscow')::date,
            scope, count, 9999998 FROM (VALUES ('global',80),($1,8)) AS previous(scope,count)")
            .bind(visitor.to_string()).execute(&state.db).await.unwrap();
        assert!(!reserve(&state, &settings, Some(visitor), 1).await.unwrap());
        settings.daily_requests = 0;
        assert!(reserve(&state, &settings, Some(visitor), 2).await.unwrap());
        assert!(!reserve(&state, &settings, Some(Uuid::now_v7()), 1).await.unwrap());
        let rows: Vec<(i32,i64)> = sqlx::query_as(
            "SELECT requests, token_budget FROM ai_daily_usage ORDER BY requests")
            .fetch_all(&state.db).await.unwrap();
        assert_eq!(rows, vec![(9, 10_000_000), (81, 10_000_000)]);

        // Unlimited tokens must still account for both scopes and respect request caps.
        settings.daily_tokens = 0;
        assert!(reserve(&state, &settings, Some(visitor), 5100).await.unwrap());
        assert!(reserve(&state, &settings, Some(Uuid::now_v7()), 5100).await.unwrap());
        settings.daily_requests = 100;
        assert!(!reserve(&state, &settings, Some(visitor), 5100).await.unwrap());
        let usage: (i32,i64) = sqlx::query_as(
            "SELECT requests,token_budget FROM ai_daily_usage WHERE scope='global'")
            .fetch_one(&state.db).await.unwrap();
        assert_eq!(usage, (83, 10_010_200));
        settings.daily_tokens = 10_000_000;
        assert!(!reserve(&state, &settings, None, 1).await.unwrap());
    }

    #[test]
    fn zero_omits_output_limit_and_stream_respects_explicit_limits() {
        let mut provider = Provider {
            settings: Settings::default(),
            client: reqwest::Client::new(),
            key: "test".into(),
            origin: "http://127.0.0.1".into(),
            external: None,
        };
        for limit in [0, 256, 1300, 4000] {
            provider.settings.output_tokens = limit;
            let request = provider.stream_request("test", "system", "question").build().unwrap();
            let body: Value = serde_json::from_slice(request.body().unwrap().as_bytes().unwrap()).unwrap();
            assert_eq!(body["stream"], true);
            assert_eq!(body.get("max_tokens").cloned(), (limit != 0).then(|| json!(limit)));
            assert_eq!(provider.settings.output_reserve(), if limit == 0 { 1300 } else { i64::from(limit) });
        }
    }

    #[tokio::test]
    async fn verifies_local_model_and_sends_one_idempotent_request() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = Router::new()
            .route("/v1/models",get(|headers: HeaderMap| async move {
                assert_eq!(headers["authorization"],"Bearer isolated-test");
                Json(json!({"data":[{"id":"local-model","external":false},{"id":"outbound","external":true}]}))
            }))
            .route("/v1/chat/completions",post(|headers: HeaderMap,Json(body): Json<Value>| async move {
                assert_eq!(headers["idempotency-key"],"one-request");
                assert_eq!(headers["authorization"],"Bearer isolated-test");
                assert_eq!(body["model"],"local-model");
                assert_eq!(body["max_tokens"],1300);
                Json(json!({"choices":[{"finish_reason":"stop","message":{"content":"Готово"}}]}))
            }))
            .route("/v1/embeddings",post(|headers: HeaderMap,Json(body): Json<Value>| async move {
                assert_eq!(headers["idempotency-key"],"one-embedding");
                assert_eq!(body["model"],"search-model");
                Json(json!({"data":[{"index":1,"embedding":[0.0,1.0]},{"index":0,"embedding":[1.0,0.0]}]}))
            }));
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let provider = Provider {
            settings: Settings {
                model: "local-model".into(),
                embedding_model: "search-model".into(),
                ..Settings::default()
            },
            key: "isolated-test".into(),
            client: client().unwrap(),
            external: None,
            origin: format!("http://{address}/v1"),
        };
        assert_eq!(provider.models().await.unwrap(), vec!["local-model"]);
        assert_eq!(
            provider
                .complete("one-request", "system", "question")
                .await
                .unwrap(),
            "Готово"
        );
        assert_eq!(
            provider
                .embeddings("one-embedding", &["first".into(), "second".into()])
                .await
                .unwrap(),
            vec![vec![1.0, 0.0], vec![0.0, 1.0]]
        );
        server.abort();
    }

    #[tokio::test]
    async fn transcribes_voice_and_streams_answer_fragments() {
        use axum::{extract::Multipart, http::header, response::IntoResponse};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = Router::new()
            .route("/v1/audio/transcriptions", post(|headers: HeaderMap, mut form: Multipart| async move {
                assert_eq!(headers["authorization"],"Bearer isolated-test");
                assert_eq!(headers["idempotency-key"],"question-audio");
                let mut seen = 0;
                while let Some(field) = form.next_field().await.unwrap() {
                    match field.name() {
                        Some("model") => assert_eq!(field.text().await.unwrap(),"gigaam_v3_transcribe"),
                        Some("response_format") => assert_eq!(field.text().await.unwrap(),"json"),
                        Some("file") => {
                            assert_eq!(field.file_name(),Some("question.webm"));
                            assert_eq!(field.bytes().await.unwrap().as_ref(),b"local-fixture");
                        }
                        value => panic!("unexpected field: {value:?}"),
                    }
                    seen += 1;
                }
                assert_eq!(seen,3);
                Json(json!({"text":"Сколько стоит этот модуль?"}))
            }))
            .route("/v1/chat/completions",post(|Json(body):Json<Value>| async move {
                assert_eq!(body["stream"],true);
                ([(header::CONTENT_TYPE,"text/event-stream")],
                 "data: {\"choices\":[{\"delta\":{\"content\":\"490 \"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"₽\"}}]}\n\ndata: [DONE]\n\n").into_response()
            }));
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let provider = Provider {
            settings: Settings {
                model: "local-model".into(),
                ..Settings::default()
            },
            key: "isolated-test".into(),
            client: client().unwrap(),
            external: None,
            origin: format!("http://{address}/v1"),
        };
        let question = provider
            .transcribe(
                "question-audio",
                b"local-fixture".to_vec(),
                "audio/webm",
                "webm",
            )
            .await
            .unwrap();
        assert_eq!(question, "Сколько стоит этот модуль?");
        let mut answer = String::new();
        provider
            .stream_answer("question-text", "system", &question, |delta| {
                answer.push_str(&delta);
                std::future::ready(Ok(()))
            })
            .await
            .unwrap();
        assert_eq!(answer, "490 ₽");
        server.abort();
    }
}

impl Provider {
    pub async fn transcribe(
        &self,
        key: &str,
        data: Vec<u8>,
        kind: &str,
        extension: &str,
    ) -> anyhow::Result<String> {
        let file = reqwest::multipart::Part::bytes(data)
            .mime_str(kind)?
            .file_name(format!("question.{extension}"));
        let form = reqwest::multipart::Form::new()
            .text("model", self.settings.audio_model.clone())
            .text("response_format", "json")
            .part("file", file);
        let response = self
            .client
            .post(format!("{}/audio/transcriptions", self.origin))
            .bearer_auth(&self.key)
            .header("Idempotency-Key", key)
            .multipart(form)
            .send()
            .await?;
        let payload = Self::response(response).await?;
        Ok(payload["text"]
            .as_str()
            .unwrap_or("")
            .trim()
            .chars()
            .take(600)
            .collect())
    }

    pub async fn transcribe_stream<F, R>(
        &self,
        key: &str,
        data: Vec<u8>,
        kind: &str,
        extension: &str,
        mut emit: F,
    ) -> anyhow::Result<String>
    where
        F: FnMut(String) -> R,
        R: std::future::Future<Output = anyhow::Result<()>>,
    {
        let file = reqwest::multipart::Part::bytes(data)
            .mime_str(kind)?
            .file_name(format!("question.{extension}"));
        let form = reqwest::multipart::Form::new()
            .text("model", self.settings.audio_model.clone())
            .text("response_format", "json")
            .text("stream", "true")
            .part("file", file);
        let mut response = self
            .client
            .post(format!("{}/audio/transcriptions", self.origin))
            .bearer_auth(&self.key)
            .header("Idempotency-Key", key)
            .multipart(form)
            .send()
            .await?
            .error_for_status()?;
        let is_sse = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ct| ct.contains("text/event-stream"));
        if !is_sse {
            let payload = Self::response(response).await?;
            return Ok(payload["text"]
                .as_str()
                .unwrap_or("")
                .trim()
                .chars()
                .take(600)
                .collect());
        }
        let mut pending = Vec::new();
        let mut limit = 0usize;
        let mut transcript = String::new();
        let mut final_text: Option<String> = None;
        while let Some(bytes) = response.chunk().await? {
            limit += bytes.len();
            anyhow::ensure!(limit <= 256 * 1024, "EasyTokens transcription stream exceeds limit");
            pending.extend_from_slice(&bytes);
            while let Some(end) = pending.iter().position(|byte| *byte == b'\n') {
                let line: Vec<u8> = pending.drain(..=end).collect();
                let text = std::str::from_utf8(&line)?.trim();
                let Some(data) = text.strip_prefix("data:").map(str::trim) else {
                    continue;
                };
                if data == "[DONE]" {
                    let result = final_text.unwrap_or(transcript);
                    return Ok(result.trim().chars().take(600).collect());
                }
                let row: Value = serde_json::from_str(data)?;
                anyhow::ensure!(
                    row.get("error").is_none() && row["type"] != "error",
                    "EasyTokens transcription stream failed"
                );
                match row["type"].as_str().unwrap_or_default() {
                    "transcript.text.delta" => {
                        if let Some(delta) = row["delta"].as_str().filter(|v| !v.is_empty()) {
                            transcript.push_str(delta);
                            emit(delta.into()).await?;
                        }
                    }
                    "transcript.text.done" => {
                        if let Some(done) = row["text"].as_str() {
                            final_text = Some(done.to_owned());
                        }
                    }
                    _ => {}
                }
            }
        }
        let result = final_text.unwrap_or(transcript);
        Ok(result.trim().chars().take(600).collect())
    }

    pub async fn stream_answer<F, R>(
        &self,
        key: &str,
        system: &str,
        input: &str,
        emit: F,
    ) -> anyhow::Result<String>
    where
        F: FnMut(String) -> R,
        R: std::future::Future<Output = anyhow::Result<()>>,
    {
        Self::read_stream(self.stream_request(key,system,input),emit).await
    }

    pub(crate) fn writing_stream(&self,system:&str,input:&str)->Option<reqwest::RequestBuilder>{
        // Never silently switch to a different editorial provider.
        (self.external.is_none() && self.settings.writing).then(||
            self.stream_request(&format!("compose:{}",uuid::Uuid::now_v7()),system,input))
    }

    fn stream_request(&self,key:&str,system:&str,input:&str)->reqwest::RequestBuilder {
        self.client.post(format!("{}/chat/completions",self.origin))
            .bearer_auth(&self.key).header("Idempotency-Key",key)
            .json(&with_output_limit(json!({"model":self.settings.model,
                "temperature":0.1,"stream":true,
                "messages":[{"role":"system","content":system},{"role":"user","content":input}]}), self.settings.output_tokens))
    }

    pub(crate) async fn read_stream<F,R>(request:reqwest::RequestBuilder,mut emit:F)->anyhow::Result<String>
    where F: FnMut(String)->R, R: std::future::Future<Output=anyhow::Result<()>> {
        let mut response=request.send().await?.error_for_status()?;
        let mut pending = Vec::new();
        let mut limit = 0;
        let mut answer = String::new();
        while let Some(bytes) = response.chunk().await? {
            limit += bytes.len();
            anyhow::ensure!(limit <= 512 * 1024, "EasyTokens stream exceeds limit");
            pending.extend_from_slice(&bytes);
            while let Some(end) = pending.iter().position(|byte| *byte == b'\n') {
                let line: Vec<u8> = pending.drain(..=end).collect();
                let text = std::str::from_utf8(&line)?.trim();
                let Some(data) = text.strip_prefix("data:").map(str::trim) else {
                    continue;
                };
                if data == "[DONE]" {
                    anyhow::ensure!(!answer.is_empty(), "EasyTokens returned an empty answer");
                    return Ok(answer);
                }
                let row: Value = serde_json::from_str(data)?;
                anyhow::ensure!(row.get("error").is_none(), "EasyTokens stream failed");
                if let Some(delta) = row["choices"][0]["delta"]["content"]
                    .as_str()
                    .filter(|v| !v.is_empty())
                {
                    answer.push_str(delta);
                    emit(delta.into()).await?;
                }
            }
        }
        anyhow::bail!("EasyTokens stream ended early")
    }
}
