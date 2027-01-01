//! A short-lived preview is bound to the editor, exact copy and live channel
//! configuration. It never grants permission to publish or selects recipients.
use super::*;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use time::OffsetDateTime;

const MAX_TICKET: usize = 32000;
type Approved = BTreeMap<Uuid, String>;

fn context(
    admin: Uuid,
    body: &str,
    input: &EnqueueInput,
    graph: &AutopublishGraphSnapshot,
    d: &DispatchOptions,
) -> String {
    let routes: Vec<_> = targets(graph, input)
        .into_iter()
        .map(|(c, _)| {
            json!([
                c.id,
                c.provider,
                c.target_ref,
                c.template_body,
                c.utm_source,
                c.attach_cover,
                c.include_link_button,
                c.button_label
            ])
        })
        .collect();
    let data = json!([
        admin,
        input.source_kind,
        input.title,
        input.excerpt,
        input.cover_url,
        input.canonical_url,
        body.replace("\r\n", "\n"),
        graph.settings.enabled,
        graph.settings.default_utm_campaign,
        routes,
        d
    ]);
    format!(
        "blog-sample-v1:{}",
        URL_SAFE_NO_PAD.encode(Sha256::digest(data.to_string().as_bytes()))
    )
}

pub(in crate::services::autopublish) fn verify(
    admin: Uuid,
    body: &str,
    ticket: &str,
    input: &EnqueueInput,
    graph: &AutopublishGraphSnapshot,
    d: &DispatchOptions,
) -> Result<Approved, AppError> {
    let stale = || {
        AppError::BadRequest("Анонсы устарели. Проверьте текст и настройки каналов, затем откройте предпросмотр заново.".into())
    };
    if ticket.len() > MAX_TICKET {
        return Err(stale());
    }
    let bytes = URL_SAFE_NO_PAD.decode(ticket).map_err(|_| stale())?;
    let data =
        oauth_secret::open(&bytes, &context(admin, body, input, graph, d)).map_err(|_| stale())?;
    let (until, messages): (i64, Approved) = serde_json::from_slice(&data).map_err(|_| stale())?;
    if until <= OffsetDateTime::now_utc().unix_timestamp() {
        return Err(stale());
    }
    Ok(messages)
}

pub(crate) async fn blog(
    state: &AppState,
    admin: Uuid,
    body: &str,
    input: &EnqueueInput,
    ai: bool,
    valid: bool,
) -> Result<Value, AppError> {
    let graph = load_graph_cached(state).await?;
    let d = options(&state.db).await?;
    let origin = state.config.primary_origin.as_str().trim_end_matches('/');
    let enabled = |provider: &str| {
        graph.settings.enabled
            && match provider {
                "telegram" => d.blog_tg,
                "max" => d.blog_max,
                "vk" => d.blog_vk,
                _ => false,
            }
    };
    let routes = targets(&graph, input);
    let mut active = Vec::new();
    for (c, _) in &routes {
        if enabled(&c.provider)
            && is_generic_template(&c.template_body)
            && !active.contains(&c.provider)
        {
            active.push(c.provider.clone());
        }
    }
    let use_ai = ai && valid && d.adapt && !active.is_empty();
    let reply = if use_ai {
        let article = Story {
            title: input.title.clone(),
            excerpt: input.excerpt.clone(),
            body: body.into(),
            slug: String::new(),
            cover: input.cover_url.clone(),
        };
        match tokio::time::timeout(
            Duration::from_secs(d.timeout.clamp(15, 180) as u64),
            adapt(state, Uuid::now_v7(), &article, &active, &d),
        )
        .await
        {
            Ok(Ok(reply)) => reply,
            _ => Value::Null,
        }
    } else {
        Value::Null
    };
    let facts = format!("{} {} {}", input.title, input.excerpt, body).to_lowercase();
    let mut messages = Approved::new();
    let mut samples = Vec::new();
    for provider in ["telegram", "max", "vk"] {
        let mut channels: Vec<_> = routes
            .iter()
            .filter(|(c, _)| c.provider == provider)
            .map(|(c, _)| *c)
            .collect();
        let demo = CachedChannelNode {
            id: Uuid::nil(),
            provider: provider.into(),
            label: String::new(),
            target_ref: String::new(),
            template_body: String::new(),
            utm_source: provider.into(),
            attach_cover: true,
            include_link_button: false,
            button_label: String::new(),
        };
        if channels.is_empty() {
            channels.push(&demo);
        }
        for c in channels {
            let on = !c.id.is_nil() && enabled(provider);
            let generic = is_generic_template(&c.template_body);
            let url = append_utm(
                &input.canonical_url,
                &c.utm_source,
                provider,
                &graph.settings.default_utm_campaign,
            );
            let button = c.include_link_button && provider != "vk";
            let copy = if on && generic {
                layout::Copy::checked(&reply[provider], &facts, body)
            } else {
                None
            };
            let text = match &copy {
                Some(t) => layout::render(provider, &input.title, t, &url, button, &d),
                None => base_text(c, input, &url, true, &d),
            };
            let shown = if c.attach_cover && provider == "telegram" {
                transport::telegram_caption(
                    &text,
                    &json!({"url":url,"title":input.title,"excerpt":input.excerpt,"rich":generic}),
                    button,
                )
            } else {
                text.clone()
            };
            // Custom templates remain plain text in the browser unless rendered
            // by the sanitizing, allowlisted Telegram formatter on the client.
            let source = if !on {
                "Канал отключён или не подключён"
            } else if !generic {
                "Шаблон канала"
            } else if copy.is_some() {
                "Подготовлено ИИ"
            } else if use_ai {
                "Резервный текст из анонса"
            } else {
                "Из анонса статьи"
            };
            let label = if !button {
                ""
            } else if c.button_label.trim().is_empty() {
                "Открыть на сайте"
            } else {
                &c.button_label
            };
            samples.push(json!({"provider":provider,"channel":c.label,"on":on,"source":source,
                "rich":provider=="telegram" || (provider=="max" && generic),"text":shown,"shortened":shown!=text,
                "url":url,"button":label,"cover":if c.attach_cover{covers::path(&input.cover_url,origin,&input.title)}else{String::new()}}));
            if on {
                messages.insert(c.id, shown);
            }
        }
    }
    let ai_available = d.adapt && !active.is_empty();
    let mut ticket = String::new();
    let minutes = d.sample_minutes.clamp(5,180);
    if valid && !messages.is_empty() && oauth_secret::configured() {
        let expiry = OffsetDateTime::now_utc().unix_timestamp() + i64::from(minutes) * 60;
        let sealed = oauth_secret::seal(
            json!([expiry, messages]).to_string().as_bytes(),
            &context(admin, body, input, &graph, &d),
        )?;
        let encoded = URL_SAFE_NO_PAD.encode(sealed);
        if encoded.len() <= MAX_TICKET {
            ticket = encoded;
        }
    }
    Ok(json!({"minutes":minutes,"samples":samples,"ticket":ticket,"ai":ai_available,"valid":valid}))
}
