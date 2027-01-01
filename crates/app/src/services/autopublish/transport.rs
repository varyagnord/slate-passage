use super::*;
use crate::services::video_gateway::{VK_API, VK_API_VERSION};

#[derive(Debug, PartialEq)]
pub(super) enum Failure {
    Rejected(String),
    Uncertain,
    Retry(u64),
}

impl Failure {
    pub(super) fn disposition(self, attempt: i32) -> (&'static str, String, f64) {
        match self {
            Self::Rejected(msg) => ("failed", msg, 0.),
            Self::Uncertain => (
                "unknown",
                "Проверьте канал вручную. Автоповтор остановлен.".into(),
                0.,
            ),
            Self::Retry(wait) if attempt < 4 && wait <= 86400 => {
                let delay = wait.max(match attempt {
                    1 => 60,
                    2 => 300,
                    _ => 900,
                });
                (
                    "queued",
                    "Временный отказ. Повтор запланирован.".into(),
                    delay as f64,
                )
            }
            Self::Retry(_) => (
                "failed",
                "Автоповторы исчерпаны или ожидание больше суток.".into(),
                0.,
            ),
        }
    }
}

fn classify(
    provider: &str,
    target: &str,
    status: u16,
    wait: u64,
    data: &Value,
) -> Result<(String, String), Failure> {
    if status == 429 {
        return Err(Failure::Retry(
            wait.max(
                data["parameters"]["retry_after"]
                    .as_u64()
                    .unwrap_or_default(),
            ),
        ));
    }
    if status == 408 || status >= 500 || status < 200 || (300..400).contains(&status) {
        return Err(Failure::Uncertain);
    }
    if provider == "max" && status == 400 && data["code"] == "attachment.not.ready" {
        return Err(Failure::Retry(15));
    }
    if status >= 400 {
        return Err(Failure::Rejected(format!(
            "HTTP {status}. Проверьте права, адресат и формат сообщения."
        )));
    }
    let id = match provider {
        "vk" => {
            if let Some(code) = data["error"]["error_code"].as_i64() {
                return Err(match code {
                    6 => Failure::Retry(wait),
                    1 | 10 => Failure::Uncertain,
                    _ => Failure::Rejected(format!(
                        "VK API, код {code}. Проверьте права и параметры."
                    )),
                });
            }
            data["response"]["post_id"]
                .as_i64()
                .filter(|id| *id > 0)
                .map(|id| id.to_string())
        }
        "max" => data["message"]["body"]["mid"]
            .as_str()
            .filter(|id| !id.trim().is_empty() && id.len() <= 256)
            .map(str::to_owned),
        "telegram" if data["ok"] == true => data["result"]["message_id"]
            .as_i64()
            .filter(|id| *id > 0)
            .map(|id| id.to_string()),
        _ => None,
    }
    .ok_or(Failure::Uncertain)?;
    let link = match provider {
        "vk" => format!("https://vk.com/wall-{target}_{id}"),
        "telegram" if target.starts_with('@') => format!("https://t.me/{}/{id}", &target[1..]),
        "telegram" => {
            if let Some(user) = data
                .pointer("/result/chat/username")
                .and_then(Value::as_str)
                .filter(|s| {
                    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                })
            {
                format!("https://t.me/{user}/{id}")
            } else if let Some(chat) = target
                .strip_prefix("-100")
                .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            {
                format!("https://t.me/c/{chat}/{id}")
            } else {
                String::new()
            }
        }
        "max" => data
            .pointer("/message/url")
            .and_then(Value::as_str)
            .and_then(|u| dispatch::report::safe_url("max", u))
            .unwrap_or_default()
            .into(),
        _ => String::new(),
    };
    Ok((id, link))
}

async fn send(
    req: reqwest::RequestBuilder,
    provider: &str,
    target: &str,
    expect_photo: bool,
) -> Result<(String, String), Failure> {
    // Never log a provider response or reqwest error containing credentials or the request URL.
    let mut resp = req.send().await.map_err(|e| {
        if e.is_connect() {
            Failure::Retry(0)
        } else {
            Failure::Uncertain
        }
    })?;
    let status = resp.status().as_u16();
    let wait = resp
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.parse().unwrap_or(u64::MAX))
        .unwrap_or(0);
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|_| Failure::Uncertain)? {
        if body.len() + chunk.len() > 262144 {
            return Err(Failure::Uncertain);
        }
        body.extend_from_slice(&chunk);
    }
    let data = serde_json::from_slice(&body).unwrap_or_default();
    let result = classify(provider, target, status, wait, &data)?;
    if expect_photo && !has_photo(provider, &data) {
        // A message id means the platform may have published it. Never send it twice.
        return Err(Failure::Uncertain);
    }
    Ok(result)
}

fn has_photo(provider: &str, data: &Value) -> bool {
    match provider {
        "telegram" => data
            .pointer("/result/photo")
            .and_then(Value::as_array)
            .is_some_and(|photos| !photos.is_empty()),
        "max" => data
            .pointer("/message/body/attachments")
            .and_then(Value::as_array)
            .is_some_and(|items| items.iter().any(|i| i["type"] == "image")),
        _ => false,
    }
}
fn max_body(text: &str, photo: Option<&str>, button: bool, url: &str, label: &str) -> Value {
    let mut body = json!({"text":text,"notify":true});
    let mut attachments = Vec::new();
    if let Some(token) = photo {
        attachments.push(json!({"type":"image","payload":{"token":token}}));
    }
    if button && !url.is_empty() {
        attachments.push(json!({"type":"inline_keyboard","payload":{"buttons":[[{"type":"link","text":label,"url":url}]]}}));
    }
    if !attachments.is_empty() {
        body["attachments"] = Value::Array(attachments);
    }
    body
}

pub(super) fn telegram_caption(text: &str, payload: &Value, button: bool) -> String {
    let url = payload["url"].as_str().unwrap_or_default();
    let has_link = button || url.is_empty() || text.contains(&escape_html(url));
    if has_link && text.encode_utf16().count() <= 1000 {
        return text.to_owned();
    }
    // Our renderer emits one complete block per line. Drop the quote, then
    // individual points, never slice through a tag, an entity or a Unicode scalar.
    if has_link && payload["rich"] == true {
        let (mut main, footer) = if let Some((main, link)) = text.rsplit_once("\n\n<a href=") {
            (main, format!("\n\n<a href={link}"))
        } else {
            (text, String::new())
        };
        while let Some((prefix, _)) = main.rsplit_once('\n') {
            main = prefix.trim_end();
            if !main.is_empty()
                && main.encode_utf16().count() + footer.encode_utf16().count() <= 1000
            {
                return format!("{main}{footer}");
            }
        }
    }
    // Custom or legacy templates can span multiple lines. Rebuild safe HTML.
    let mut result = String::new();
    for (field, limit) in [("title", 150), ("excerpt", 200)] {
        let value = payload[field].as_str().unwrap_or_default();
        let mut part = String::new();
        for c in value.chars().take(limit) {
            let item = escape_html(&c.to_string());
            if part.len() + item.len() > 380 {
                part.push('…');
                break;
            }
            part.push_str(&item);
        }
        if field == "title" {
            result = format!(
                "<b>{}</b>",
                if part.is_empty() {
                    "Мир OpenCart"
                } else {
                    &part
                }
            );
        } else if !part.is_empty() {
            result.push_str("\n\n");
            result.push_str(&part);
        }
    }
    if !button && !url.is_empty() {
        result.push_str(&format!(
            "\n\n<a href=\"{}\">Читать на сайте →</a>",
            escape_html(url).replace('"', "&quot;")
        ));
    }
    result
}

#[test]
fn photo_caption_preserves_markup_and_destination() {
    let meta = json!({"rich":true,"url":"https://example.org","title":"A & B","excerpt":"Текст"});
    let text = format!(
        "<b>A &amp; B</b>\n\nТекст\n\n• Первый\n• {}\n\n<blockquote>Цитата</blockquote>\n\n<a href=\"https://example.org\">На сайт</a>",
        "📦".repeat(600)
    );
    let caption = telegram_caption(&text, &meta, false);
    assert_eq!(
        caption,
        "<b>A &amp; B</b>\n\nТекст\n\n• Первый\n\n<a href=\"https://example.org\">На сайт</a>"
    );
    assert!(telegram_caption("нет ссылки", &meta, false).starts_with("<b>A &amp; B</b>"));
}

pub(super) async fn deliver_one(
    job_id: Uuid,
    state: &AppState,
    provider: &str,
    target_ref: &str,
    token: &str,
    rendered_text: &str,
    payload: &Value,
) -> Result<(String, String), Failure> {
    let client = build_http_client(state, provider)
        .await
        .map_err(|_| Failure::Rejected("Ошибка настройки HTTPS-клиента".into()))?;
    if !valid_target_ref(provider, target_ref) {
        return Err(Failure::Rejected("Проверьте идентификатор канала".into()));
    }

    let post_url = payload["url"].as_str().unwrap_or_default();
    let cover_url = payload["cover_url"].as_str().unwrap_or_default();
    let resolved = if payload["attach_cover"]
        .as_bool()
        .unwrap_or(!cover_url.is_empty())
    {
        Some(
            covers::resolve(
                state,
                cover_url,
                payload["title"].as_str().unwrap_or_default(),
            )
            .await
            .ok_or(Failure::Retry(60))?,
        )
    } else {
        None
    };
    let photo_url = resolved.as_ref().map(|(url, _)| url.as_str());
    let include_btn = payload["include_link_button"].as_bool().unwrap_or(true);
    let button_label = payload["button_label"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("Открыть на сайте");

    match provider {
        "telegram" => {
            let reply_markup = if include_btn && !post_url.is_empty() {
                Some(json!({
                    "inline_keyboard": [[{
                        "text": button_label,
                        "url": post_url
                    }]]
                }))
            } else {
                None
            };

            let (method, body) = if let Some(photo) = photo_url {
                let caption = telegram_caption(rendered_text, payload, include_btn);
                let mut obj = json!({
                    "chat_id": target_ref,
                    "photo": photo,
                    "caption": caption,
                    "parse_mode": "HTML",
                });
                if let Some(rm) = reply_markup {
                    obj["reply_markup"] = rm;
                }
                ("sendPhoto", obj)
            } else {
                let mut obj = json!({
                    "chat_id": target_ref,
                    "text": rendered_text,
                    "parse_mode": "HTML",
                    "disable_web_page_preview": false,
                });
                if let Some(rm) = reply_markup {
                    obj["reply_markup"] = rm;
                }
                ("sendMessage", obj)
            };

            let post = client.post(format!("{TG_API}/bot{token}/{method}"));
            let req = if let Some(url) = photo_url {
                let bytes = covers::png(state, url, "")
                    .await
                    .ok_or(Failure::Retry(60))?;
                let part = reqwest::multipart::Part::bytes(bytes)
                    .file_name("cover.png")
                    .mime_str("image/png")
                    .map_err(|_| Failure::Retry(60))?;
                let mut form = reqwest::multipart::Form::new()
                    .text("chat_id", target_ref.to_owned())
                    .text("parse_mode", "HTML")
                    .text(
                        "caption",
                        body["caption"].as_str().unwrap_or_default().to_owned(),
                    )
                    .part("photo", part);
                if body["reply_markup"].is_object() {
                    form = form.text("reply_markup", body["reply_markup"].to_string())
                }
                post.multipart(form)
            } else {
                post.json(&body)
            };
            send(req, provider, target_ref, photo_url.is_some()).await
        }
        "vk" => {
            let attachment = match photo_url {
                Some(url) => Some(covers::vk_photo(state, &client, token, target_ref, url).await?),
                None => None,
            };
            let owner = format!("-{target_ref}");
            let guid = job_id.simple().to_string();
            let mut form = vec![
                ("access_token", token),
                ("v", VK_API_VERSION),
                ("from_group", "1"),
                ("owner_id", owner.as_str()),
                ("message", rendered_text),
                ("guid", guid.as_str()),
            ];
            if let Some(photo) = attachment.as_deref() {
                form.push(("attachments", photo));
            }
            send(
                client.post(format!("{VK_API}/wall.post")).form(&form),
                provider,
                target_ref,
                false,
            )
            .await
        }
        "max" => {
            let photo_token = if let Some(url) = photo_url {
                let bytes = covers::png(state, url, "")
                    .await
                    .ok_or(Failure::Retry(60))?;
                Some(
                    crate::services::newsroom::mail_max::upload_png(&client, token, bytes)
                        .await
                        .map_err(|_| Failure::Retry(30))?,
                )
            } else {
                None
            };
            let mut body = max_body(
                rendered_text,
                photo_token.as_deref(),
                include_btn,
                post_url,
                button_label,
            );
            if payload["rich"] == true {
                body["format"] = json!("html")
            }
            send(
                client
                    .post(format!("{MAX_API}/messages"))
                    .header("Authorization", token)
                    .query(&[("chat_id", target_ref)])
                    .json(&body),
                provider,
                target_ref,
                photo_token.is_some(),
            )
            .await
        }
        _ => Err(Failure::Rejected("Неизвестный провайдер".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn platform_must_confirm_the_photo() {
        assert!(has_photo(
            "telegram",
            &json!({"result":{"photo":[{"file_id":"x"}]}})
        ));
        assert!(!has_photo("telegram", &json!({"result":{"photo":[]}})));
        assert!(has_photo(
            "max",
            &json!({"message":{"body":{"attachments":[{"type":"image"}]}}})
        ));
        assert!(!has_photo(
            "max",
            &json!({"message":{"body":{"attachments":[{"type":"inline_keyboard"}]}}})
        ));
        assert_eq!(
            classify("max", "-3", 400, 0, &json!({"code":"attachment.not.ready"})),
            Err(Failure::Retry(15))
        );
        assert_eq!(
            classify(
                "telegram",
                "-100123",
                200,
                0,
                &json!({"ok":true,"result":{"message_id":7}})
            )
            .unwrap()
            .1,
            "https://t.me/c/123/7"
        );
    }

    #[test]
    fn image_and_button_coexist() {
        let body = max_body(
            "hello",
            Some("https://example.org/a.jpg"),
            true,
            "https://example.org",
            "Open",
        );
        assert_eq!(body["attachments"][0]["type"], "image");
        assert_eq!(body["attachments"][1]["type"], "inline_keyboard");
        assert!(
            max_body("text", None, false, "", "")
                .get("attachments")
                .is_none()
        );
        let data =
            json!({"title":"<title>","excerpt":"💡".repeat(2000),"url":"https://example.org"});
        let caption = telegram_caption(&"x".repeat(1300), &data, false);
        assert!(caption.encode_utf16().count() <= 1024);
        assert!(caption.contains("&lt;title&gt;") && caption.ends_with("</a>"));
    }

    #[test]
    fn requires_positive_ack() {
        for value in [
            Value::Null,
            json!({}),
            json!({"message":{"body":{"mid":""}}}),
        ] {
            assert_eq!(
                classify("max", "-1", 200, 0, &value),
                Err(Failure::Uncertain)
            );
        }
        assert_eq!(
            classify(
                "max",
                "-1",
                200,
                0,
                &json!({"message":{"body":{"mid":"mid.abc"}}})
            )
            .unwrap()
            .0,
            "mid.abc"
        );
        assert_eq!(
            classify("vk", "123", 200, 0, &json!({"response":{"post_id":45}}))
                .unwrap()
                .1,
            "https://vk.com/wall-123_45"
        );
        assert!(valid_target_ref("vk", "123"));
        for bad in ["-123", "0", "01", "@foo", "+123"] {
            assert!(!valid_target_ref("vk", bad))
        }
    }
    #[test]
    fn retries_are_bounded_and_do_not_leak() {
        for code in [408, 500, 502, 504, 307] {
            assert_eq!(
                classify("max", "-1", code, 0, &Value::Null),
                Err(Failure::Uncertain)
            );
        }
        for code in [400, 401, 403] {
            let (status, msg, _) = classify("max", "-1", code, 0, &json!({"message":"SECRET"}))
                .unwrap_err()
                .disposition(1);
            assert_eq!(status, "failed");
            assert!(!msg.contains("SECRET"));
        }
        assert_eq!(
            classify("vk", "1", 200, 0, &json!({"error":{"error_code":6}})),
            Err(Failure::Retry(0))
        );
        assert_eq!(
            classify("max", "-1", 429, 610, &Value::Null)
                .unwrap_err()
                .disposition(1)
                .2,
            610.
        );
        assert_eq!(Failure::Retry(0).disposition(4).0, "failed");
        assert_eq!(Failure::Uncertain.disposition(1).0, "unknown");
    }
}
