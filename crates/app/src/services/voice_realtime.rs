use std::time::Duration;

use axum::extract::ws::{Message as ClientMsg, WebSocket};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::OwnedSemaphorePermit;
use tokio_tungstenite::{
    connect_async,
    tungstenite::{Message as UpstreamMsg, client::IntoClientRequest, http::HeaderValue},
};

use super::ai_provider::Provider;

pub const REALTIME_SAMPLE_RATE: u32 = 24_000;
pub const MAX_RECORDING_SECS: u64 = 60;
pub const MAX_AUDIO_BYTES: usize = (MAX_RECORDING_SECS as usize) * (REALTIME_SAMPLE_RATE as usize) * 2;
pub const MAX_CHUNK_BYTES: usize = 64 * 1024;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(8);
const IDLE_TIMEOUT: Duration = Duration::from_secs(25);
const SESSION_TIMEOUT: Duration = Duration::from_secs(MAX_RECORDING_SECS + 10);
const MAX_TRANSCRIPT_CHARS: usize = 600;

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ClientControl {
    Commit,
    Cancel,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum UpstreamEvent {
    SessionCreated,
    SessionUpdated,
    Delta(String),
    Completed(String),
    Error,
    Ignored,
}

pub(crate) fn session_update_payload(model: &str) -> Value {
    json!({
        "type": "session.update",
        "session": {
            "type": "transcription",
            "audio": {
                "input": {
                    "format": {
                        "type": "audio/pcm",
                        "rate": REALTIME_SAMPLE_RATE
                    },
                    "transcription": {
                        "model": model
                    },
                    "turn_detection": Value::Null
                }
            }
        }
    })
}

pub(crate) fn audio_append_payload(pcm_chunk: &[u8]) -> Value {
    json!({
        "type": "input_audio_buffer.append",
        "audio": BASE64.encode(pcm_chunk)
    })
}

pub(crate) fn parse_upstream_event(raw: &str) -> UpstreamEvent {
    let Ok(value) = serde_json::from_str::<Value>(raw) else {
        return UpstreamEvent::Ignored;
    };
    match value["type"].as_str().unwrap_or_default() {
        "session.created" => UpstreamEvent::SessionCreated,
        "session.updated" => UpstreamEvent::SessionUpdated,
        "conversation.item.input_audio_transcription.delta" => value["delta"]
            .as_str()
            .filter(|text| !text.is_empty())
            .map(|text| UpstreamEvent::Delta(text.to_owned()))
            .unwrap_or(UpstreamEvent::Ignored),
        "conversation.item.input_audio_transcription.completed" => {
            let transcript: String = value["transcript"]
                .as_str()
                .unwrap_or_default()
                .trim()
                .chars()
                .take(MAX_TRANSCRIPT_CHARS)
                .collect();
            UpstreamEvent::Completed(transcript)
        }
        "error" => UpstreamEvent::Error,
        _ => UpstreamEvent::Ignored,
    }
}

async fn send_client_json(socket: &mut WebSocket, value: Value) -> bool {
    socket.send(ClientMsg::Text(value.to_string().into())).await.is_ok()
}

pub async fn bridge(
    mut client: WebSocket,
    provider: Provider,
    lang: String,
    _permit: OwnedSemaphorePermit,
) {
    let tr = |message| miropencart_templates::locale::translate(&lang, message);
    let url = provider.realtime_ws_url();
    let Ok(mut req) = url.into_client_request() else {
        let _ = send_client_json(&mut client, json!({"type":"error","message":tr("Распознавание временно недоступно. Введите вопрос текстом.")})).await;
        return;
    };
    let Ok(auth) = HeaderValue::from_str(&format!("Bearer {}", provider.api_key())) else {
        let _ = send_client_json(&mut client, json!({"type":"error","message":tr("Распознавание временно недоступно. Введите вопрос текстом.")})).await;
        return;
    };
    req.headers_mut().insert("authorization", auth);

    let Ok(Ok((upstream, _))) = tokio::time::timeout(HANDSHAKE_TIMEOUT, connect_async(req)).await
    else {
        let _ = send_client_json(&mut client, json!({"type":"error","message":tr("Распознавание временно недоступно. Введите вопрос текстом.")})).await;
        return;
    };
    let (mut up_tx, mut up_rx) = upstream.split();

    // Step 1: Wait for EasyTokens `session.created`
    let created = tokio::time::timeout(HANDSHAKE_TIMEOUT, async {
        while let Some(Ok(msg)) = up_rx.next().await {
            if let UpstreamMsg::Text(text) = msg {
                match parse_upstream_event(&text) {
                    UpstreamEvent::SessionCreated => return Ok(()),
                    UpstreamEvent::Error => return Err(()),
                    _ => {}
                }
            }
        }
        Err(())
    })
    .await;
    if !matches!(created, Ok(Ok(()))) {
        let _ = send_client_json(&mut client, json!({"type":"error","message":tr("Распознавание временно недоступно. Введите вопрос текстом.")})).await;
        return;
    }

    // Step 2: Send `session.update` for 24 kHz mono PCM16 transcription
    let update = session_update_payload(&provider.settings.audio_realtime_model);
    if up_tx
        .send(UpstreamMsg::Text(update.to_string().into()))
        .await
        .is_err()
    {
        let _ = send_client_json(&mut client, json!({"type":"error","message":tr("Распознавание временно недоступно. Введите вопрос текстом.")})).await;
        return;
    }

    // Step 3: Wait for `session.updated`
    let updated = tokio::time::timeout(HANDSHAKE_TIMEOUT, async {
        while let Some(Ok(msg)) = up_rx.next().await {
            if let UpstreamMsg::Text(text) = msg {
                match parse_upstream_event(&text) {
                    UpstreamEvent::SessionUpdated => return Ok(()),
                    UpstreamEvent::Error => return Err(()),
                    _ => {}
                }
            }
        }
        Err(())
    })
    .await;
    if !matches!(updated, Ok(Ok(()))) {
        let _ = send_client_json(&mut client, json!({"type":"error","message":tr("Распознавание временно недоступно. Введите вопрос текстом.")})).await;
        return;
    }

    if !send_client_json(
        &mut client,
        json!({"type":"ready","rate":REALTIME_SAMPLE_RATE,"max_seconds":MAX_RECORDING_SECS}),
    )
    .await
    {
        return;
    }

    let deadline = tokio::time::Instant::now() + SESSION_TIMEOUT;
    let mut idle_sleep = Box::pin(tokio::time::sleep(IDLE_TIMEOUT));
    let mut sent_bytes: usize = 0;
    let mut committed = false;
    let mut delta_chars: usize = 0;

    loop {
        tokio::select! {
            _ = tokio::time::sleep_until(deadline) => {
                if !committed && sent_bytes > 0 {
                    committed = true;
                    let _ = up_tx.send(UpstreamMsg::Text(json!({"type":"input_audio_buffer.commit"}).to_string().into())).await;
                } else {
                    break;
                }
            }
            _ = &mut idle_sleep => {
                break;
            }
            incoming = client.recv() => {
                idle_sleep.as_mut().reset(tokio::time::Instant::now() + IDLE_TIMEOUT);
                match incoming {
                    Some(Ok(ClientMsg::Binary(bytes))) => {
                        if committed || bytes.is_empty() {
                            continue;
                        }
                        if bytes.len() > MAX_CHUNK_BYTES || sent_bytes.saturating_add(bytes.len()) > MAX_AUDIO_BYTES {
                            committed = true;
                            let _ = up_tx.send(UpstreamMsg::Text(json!({"type":"input_audio_buffer.commit"}).to_string().into())).await;
                            continue;
                        }
                        sent_bytes += bytes.len();
                        let payload = audio_append_payload(&bytes);
                        if up_tx.send(UpstreamMsg::Text(payload.to_string().into())).await.is_err() {
                            let _ = send_client_json(&mut client, json!({"type":"error","message":tr("Распознавание временно недоступно. Введите вопрос текстом.")})).await;
                            break;
                        }
                    }
                    Some(Ok(ClientMsg::Text(text))) => {
                        match serde_json::from_str::<ClientControl>(&text) {
                            Ok(ClientControl::Commit) if !committed => {
                                committed = true;
                                if sent_bytes == 0 {
                                    let _ = send_client_json(&mut client, json!({"type":"completed","transcript":""})).await;
                                    break;
                                }
                                if up_tx.send(UpstreamMsg::Text(json!({"type":"input_audio_buffer.commit"}).to_string().into())).await.is_err() {
                                    let _ = send_client_json(&mut client, json!({"type":"error","message":tr("Распознавание временно недоступно. Введите вопрос текстом.")})).await;
                                    break;
                                }
                            }
                            Ok(ClientControl::Cancel) => {
                                let _ = up_tx.send(UpstreamMsg::Text(json!({"type":"input_audio_buffer.clear"}).to_string().into())).await;
                                break;
                            }
                            _ => {}
                        }
                    }
                    Some(Ok(ClientMsg::Ping(data))) => {
                        let _ = client.send(ClientMsg::Pong(data)).await;
                    }
                    Some(Ok(ClientMsg::Pong(_))) => {}
                    Some(Ok(ClientMsg::Close(_))) | Some(Err(_)) | None => {
                        if !committed {
                            let _ = up_tx.send(UpstreamMsg::Text(json!({"type":"input_audio_buffer.clear"}).to_string().into())).await;
                        }
                        break;
                    }
                }
            }
            upstream_msg = up_rx.next() => {
                idle_sleep.as_mut().reset(tokio::time::Instant::now() + IDLE_TIMEOUT);
                match upstream_msg {
                    Some(Ok(UpstreamMsg::Text(text))) => {
                        match parse_upstream_event(&text) {
                            UpstreamEvent::Delta(delta) => {
                                let remaining = MAX_TRANSCRIPT_CHARS.saturating_sub(delta_chars);
                                if remaining > 0 {
                                    let clipped: String = delta.chars().take(remaining).collect();
                                    delta_chars += clipped.chars().count();
                                    if !send_client_json(&mut client, json!({"type":"delta","delta":clipped})).await {
                                        break;
                                    }
                                }
                            }
                            UpstreamEvent::Completed(transcript) => {
                                let _ = send_client_json(&mut client, json!({"type":"completed","transcript":transcript})).await;
                                break;
                            }
                            UpstreamEvent::Error => {
                                let _ = send_client_json(&mut client, json!({"type":"error","message":tr("Распознавание временно недоступно. Введите вопрос текстом.")})).await;
                                break;
                            }
                            _ => {}
                        }
                    }
                    Some(Ok(UpstreamMsg::Ping(data))) => {
                        let _ = up_tx.send(UpstreamMsg::Pong(data)).await;
                    }
                    Some(Ok(UpstreamMsg::Close(_))) | Some(Err(_)) | None => {
                        break;
                    }
                    _ => {}
                }
            }
        }
    }

    let _ = up_tx.send(UpstreamMsg::Close(None)).await;
    let _ = client.send(ClientMsg::Close(None)).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_easytokens_session_update_with_24khz_pcm() {
        let payload = session_update_payload("gpt-live-transcribe");
        assert_eq!(payload["type"], "session.update");
        assert_eq!(payload["session"]["type"], "transcription");
        assert_eq!(payload["session"]["audio"]["input"]["format"]["type"], "audio/pcm");
        assert_eq!(payload["session"]["audio"]["input"]["format"]["rate"], 24000);
        assert_eq!(
            payload["session"]["audio"]["input"]["transcription"]["model"],
            "gpt-live-transcribe"
        );
        assert!(payload["session"]["audio"]["input"]["turn_detection"].is_null());
    }

    #[test]
    fn encodes_pcm_chunks_and_parses_realtime_events() {
        let append = audio_append_payload(&[0x01, 0x02, 0x03, 0x04]);
        assert_eq!(append["type"], "input_audio_buffer.append");
        assert_eq!(append["audio"], "AQIDBA==");

        assert_eq!(
            parse_upstream_event(r#"{"type":"session.created"}"#),
            UpstreamEvent::SessionCreated
        );
        assert_eq!(
            parse_upstream_event(r#"{"type":"session.updated"}"#),
            UpstreamEvent::SessionUpdated
        );
        assert_eq!(
            parse_upstream_event(
                r#"{"type":"conversation.item.input_audio_transcription.delta","delta":"Как настроить "}"#
            ),
            UpstreamEvent::Delta("Как настроить ".into())
        );
        assert_eq!(
            parse_upstream_event(
                r#"{"type":"conversation.item.input_audio_transcription.completed","transcript":"  Как настроить модуль?  "}"#
            ),
            UpstreamEvent::Completed("Как настроить модуль?".into())
        );
        assert_eq!(
            parse_upstream_event(r#"{"type":"error","error":{"message":"bad"}}"#),
            UpstreamEvent::Error
        );
    }
}
