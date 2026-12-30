//! One private MAX message per release. No external API calls while holding SQL locks.
use super::*;
use crate::services::{
    ai_provider,
    author_notifications::open_token,
    messenger_buttons::{IncomingCallback, InlineButton, encode_keyboard_payload},
    newsroom::mail_max,
};

#[derive(sqlx::FromRow)]
struct Recipient {
    secret: Vec<u8>,
    user_id: i64,
    mid: Option<String>,
    preview: bool,
    show: bool,
    retry: bool,
    kind: String,
    source_id: Uuid,
    nonce: Uuid,
    adapt: String,
    channels: Vec<String>,
    dzen: String,
    photo: Option<Vec<u8>>,
    dzen_enabled: bool,
}

#[derive(sqlx::FromRow)]
struct Entry {
    provider: String,
    status: String,
    external_url: String,
    last_error: String,
}

pub(crate) fn safe_url<'a>(provider: &str, url: &'a str) -> Option<&'a str> {
    let u = Url::parse(url).ok()?;
    (u.scheme() == "https"
        && u.username().is_empty()
        && u.password().is_none()
        && u.port().is_none()
        && u.path().len() > 1
        && matches!(
            (provider, u.host_str()?),
            ("telegram", "t.me") | ("vk", "vk.com") | ("max", "max.ru")
        )
        && url.len() <= 1024)
        .then_some(url)
}

fn name(key: &str) -> &'static str {
    match key {
        "max" => "MAX",
        "telegram" => "Telegram",
        "vk" => "VK",
        _ => "Канал",
    }
}

fn render(r: &Recipient, article: &Story, entries: &[Entry], origin: &Url) -> Value {
    let section = if r.kind == "blog" { "blog" } else { "news" };
    let mut text = String::from("<b>Выпуск редакции</b>\n✅ Материал на сайте");
    if r.show {
        text.push_str(&format!(
            "\n\n<b>{}</b>",
            escape_html(&clean(&article.title, 155))
        ))
    }
    let mut buttons = vec![vec![InlineButton::Link {
        text: "Читать на сайте".into(),
        url: format!(
            "{}/{section}/{}",
            origin.as_str().trim_end_matches('/'),
            article.slug
        ),
    }]];
    let mut links = vec![];
    let mut retry = false;
    text.push('\n');
    for key in &r.channels {
        let mut matched = false;
        for e in entries.iter().filter(|e| e.provider == *key) {
            matched = true;
            let (icon, status) = match e.status.as_str() {
                "published" => ("✅", "опубликовано"),
                "failed" => {
                    retry = true;
                    ("⚠️", "ошибка отправки")
                }
                "unknown" => ("🔎", "проверьте канал вручную"),
                "skipped" => ("⚠️", "пропущено, проверьте настройки"),
                "cancelled" => ("⏸", "отменено"),
                "sending" => ("⏳", "отправляем"),
                _ => ("🕓", "в очереди"),
            };
            let label = name(key);
            text.push_str(&format!("\n{icon} <b>{label}</b> · {status}"));
            if e.status == "published"
                && let Some(url) = safe_url(key, &e.external_url)
            {
                if links.len() < 3 {
                    links.push(InlineButton::Link {
                        text: label.into(),
                        url: url.into(),
                    })
                } else {
                    text.push_str(&format!(" · <a href=\"{}\">Открыть</a>", escape_html(url)))
                }
            }
            if e.status == "failed" && !e.last_error.is_empty() {
                text.push_str(&format!("\n{}", escape_html(&clean(&e.last_error, 95))));
            }
        }
        if !matched {
            text.push_str(&format!(
                "\n⚠️ <b>{}</b> · проверьте канал и правила отправки",
                name(key)
            ))
        }
    }
    if r.dzen != "off" {
        text.push_str(if !r.dzen_enabled {
            "\n⚠️ <b>Дзен</b> · лента выключена"
        } else if r.dzen == "publish" {
            "\n📰 <b>Дзен</b> · выбрана публикация через RSS"
        } else {
            "\n📝 <b>Дзен</b> · выбран черновик через RSS"
        });
        if r.dzen_enabled {
            text.push_str("\n<i>Импорт проверяйте в Студии Дзена.</i>")
        }
    }
    if !links.is_empty() {
        buttons.push(links)
    }
    if retry && r.retry {
        buttons.push(vec![InlineButton::Callback {
            text: "Повторить неудачные отправки".into(),
            payload: format!("letter:retry:{}", r.nonce),
            intent: "positive",
        }])
    }
    if r.adapt == "fallback" {
        text.push_str("\n\nДля одного или нескольких каналов взяли анонс из статьи.")
    }
    if r.adapt == "ready" {
        text.push_str("\n\nАнонсы подготовлены с ИИ.")
    }
    if text.encode_utf16().count() > 3900 {
        text = "Выпуск редакции. Подробный отчёт доступен в очереди отправок.".to_owned();
    }
    json!({"text":text,"format":"html","attachments":encode_keyboard_payload("max",&buttons)})
}

async fn deliver(state: &AppState, id: Uuid) -> Result<Option<(String, i64)>> {
    let recipient=sqlx::query_as::<_,Recipient>(
     "SELECT a.token_cipher AS secret,p.max_user_id AS user_id,
        CASE WHEN b.target=p.max_user_id THEN b.mid END AS mid,
        coalesce((m.settings->>'max_cover')::bool,true) AS preview,
        coalesce((m.settings->>'show_subject')::bool,false) AS show,
        coalesce((m.settings#>>'{distribution,retry}')::bool,true)
        AND b.created_at>now()-make_interval(days=>coalesce((m.settings#>>'{distribution,retry_days}')::int,7)) AS retry,
        b.kind,b.source_id,b.nonce,b.adapt,b.channels,b.dzen,b.photo,s.dzen_feed_enabled AS dzen_enabled
      FROM editorial_dispatch b JOIN editorial_mailbox m ON m.owner_id=b.owner_id
      JOIN users u ON u.id=b.owner_id AND u.role_code='superadmin' AND NOT u.is_anonymized
      JOIN author_notification_prefs p ON p.seller_id=u.id AND p.max_enabled AND p.max_user_id>0 AND p.max_linked_at IS NOT NULL AND p.max_linked_at<=b.created_at
      JOIN author_notify_channels a ON a.provider='max' AND a.enabled AND a.token_cipher IS NOT NULL
      CROSS JOIN autopublish_settings s
      WHERE b.id=$1 AND (b.kind='blog' OR m.settings->>'enabled'='true') AND m.settings->>'max_enabled'='true' AND coalesce(m.settings->>'max_result','true')='true'
      AND coalesce(m.settings#>>'{distribution,report}','true')='true'")
      .bind(id).fetch_optional(&state.db).await?;
    let Some(r) = recipient else { return Ok(None) };
    let article = story(state, &r.kind, r.source_id).await?;
    let rows=sqlx::query_as::<_,Entry>("SELECT c.provider,o.status,coalesce(o.external_url,'') external_url,coalesce(o.last_error,'') last_error
        FROM autopublish_outbox o JOIN autopublish_channels c ON c.id=o.channel_id
        WHERE o.source_kind=$1 AND o.source_id=$2 AND NOT c.is_test_channel ORDER BY o.id")
        .bind(&r.kind).bind(r.source_id).fetch_all(&state.db).await?;
    let mut body = render(&r, &article, &rows, &state.config.primary_origin);
    let token = open_token("max", &r.secret)?;
    let client = build_http_client(state, "max").await?;
    if r.preview {
        let cached = r.photo.as_ref().and_then(|b| ai_provider::unseal(b).ok());
        let photo = if let Some(token) = cached {
            Some(token)
        } else {
            let upload = async {
                let b = covers::png(state, &article.cover, &article.title)
                    .await
                    .ok_or_else(|| anyhow::anyhow!("preview"))?;
                mail_max::upload_png(&client, &token, b).await
            };
            upload.await.ok()
        };
        if let Some(photo) = photo {
            sqlx::query("UPDATE editorial_dispatch SET photo=$2 WHERE id=$1 AND photo IS NULL")
                .bind(id)
                .bind(ai_provider::seal(&photo)?)
                .execute(&state.db)
                .await?;
            body["attachments"]
                .as_array_mut()
                .ok_or_else(|| anyhow::anyhow!("keyboard"))?
                .insert(0, json!({"type":"image","payload":{"token":photo}}));
        }
    }
    let url = format!("{MAX_API}/messages");
    let req = match &r.mid {
        Some(m) => client.put(&url).query(&[("message_id", m)]),
        None => client.post(&url).query(&[("user_id", r.user_id)]),
    };
    let res = req
        .header("Authorization", token)
        .json(&body)
        .send()
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    let mid = if let Some(m) = r.mid {
        ensure!(res["success"] == true, "edit");
        m
    } else {
        res.pointer("/message/body/mid")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow::anyhow!("message"))?
            .to_owned()
    };
    Ok(Some((mid, r.user_id)))
}

async fn tick(state: &AppState) -> Result<bool> {
    let row=sqlx::query_as::<_,(Uuid,i64,i16)>(
        "UPDATE editorial_dispatch SET report_due=now()+interval '3 minutes',report_attempts=report_attempts+1
         WHERE id=(SELECT id FROM editorial_dispatch WHERE report_due<=now() AND report_attempts<4
         AND (adapt NOT IN ('working','pending') OR deadline<=now()) ORDER BY report_due LIMIT 1 FOR UPDATE SKIP LOCKED)
         RETURNING id,generation,report_attempts").fetch_optional(&state.db).await?;
    let Some((id, generation, attempt)) = row else {
        return Ok(false);
    };
    match deliver(state, id).await {
        Ok(result) => {
            let (mid, target) = result.unzip();
            sqlx::query("UPDATE editorial_dispatch SET mid=coalesce($2,mid),target=coalesce($3,target),
                report_due=CASE WHEN generation<>$4 THEN now()+interval '2 seconds' END,report_attempts=0 WHERE id=$1")
                .bind(id).bind(mid).bind(target).bind(generation).execute(&state.db).await?;
        }
        Err(_) => {
            sqlx::query("UPDATE editorial_dispatch SET photo=NULL,report_due=CASE WHEN report_attempts<4 THEN now()+make_interval(secs=>$2) END WHERE id=$1 AND generation=$3")
                .bind(id).bind(15.*f64::from(attempt).powi(2)).bind(generation).execute(&state.db).await?;
            tracing::warn!("private editorial receipt deferred");
        }
    }
    Ok(true)
}

pub(crate) async fn retry(
    state: &AppState,
    nonce: Uuid,
    cb: &IncomingCallback,
    sender: i64,
) -> Result<String> {
    let mut tx = state.db.begin().await?;
    let (kind,id)=sqlx::query_as::<_,(String,Uuid)>(
        "SELECT b.kind,b.source_id FROM editorial_dispatch b
        JOIN editorial_mailbox m ON m.owner_id=b.owner_id
        JOIN users u ON u.id=m.owner_id AND u.role_code='superadmin' AND NOT u.is_anonymized
        JOIN author_notification_prefs p ON p.seller_id=u.id AND p.max_enabled AND p.max_linked_at<=b.created_at
        WHERE b.nonce=$1 AND (b.kind='blog' OR m.settings->>'enabled'='true') AND b.mid=$2 AND b.target=$3 AND p.max_user_id=$3 AND p.max_chat_id=$4
        AND m.settings->>'max_enabled'='true' AND coalesce(m.settings->>'max_result','true')='true'
        AND coalesce(m.settings#>>'{distribution,report}','true')='true'
        AND coalesce(m.settings#>>'{distribution,retry}','true')='true'
        AND b.created_at>now()-make_interval(days=>coalesce((m.settings#>>'{distribution,retry_days}')::int,7)) FOR UPDATE OF b FOR SHARE OF m,u,p")
        .bind(nonce).bind(cb.message_id.as_deref()).bind(sender).bind(cb.chat_id).fetch_one(&mut *tx).await?;
    let count=sqlx::query("UPDATE autopublish_outbox o SET status='queued',attempts=0,next_run_at=now(),last_error='',updated_at=now()
      FROM autopublish_channels c WHERE c.id=o.channel_id AND c.enabled AND NOT c.is_test_channel AND c.target_ref=o.payload_json->>'target'
      AND o.source_kind=$1 AND o.source_id=$2 AND o.status='failed' AND coalesce(o.external_message_id,'')='' AND o.verified_at IS NULL
      AND EXISTS(SELECT FROM autopublish_settings WHERE enabled)
      AND EXISTS(SELECT FROM editorial_dispatch ed WHERE ed.kind=o.source_kind AND ed.source_id=o.source_id AND c.provider=ANY(ed.channels))
      AND ((o.source_kind='blog' AND EXISTS (SELECT FROM blog_posts p WHERE p.id=o.source_id AND p.is_published AND p.published_at<=now()
              AND to_jsonb(extract(epoch FROM p.updated_at))=o.payload_json->'version'))
       OR (o.source_kind='news' AND EXISTS (SELECT FROM site_news n WHERE n.id=o.source_id AND n.published_at<=now()
              AND to_jsonb(extract(epoch FROM n.updated_at))=o.payload_json->'version'
              AND CASE c.provider WHEN 'max' THEN n.publish_max WHEN 'vk' THEN n.publish_vk WHEN 'telegram' THEN n.publish_tg ELSE false END)))
      AND EXISTS(SELECT FROM autopublish_route_graph r WHERE r.channel_id=c.id AND r.source_kind=o.source_kind AND r.auto_publish AND r.enabled
        AND (r.category_slug='' OR r.category_slug=o.payload_json->>'category'))")
        .bind(kind).bind(id).execute(&mut *tx).await?.rows_affected();
    tx.commit().await?;
    Ok(if count == 0 {
        "Нет доступных повторов. Проверьте настройки каналов.".into()
    } else {
        format!("Повторно в очереди — {count}. Обновим этот отчёт.")
    })
}

pub(crate) async fn worker(state: &AppState) {
    loop {
        match tick(state).await {
            Ok(true) => continue,
            Ok(false) => {}
            Err(_) => tracing::warn!("private editorial report queue deferred"),
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reports_only_link_to_expected_providers() {
        for u in [
            "http://max.ru/m",
            "https://max.ru.evil.org/m",
            "https://test@max.ru/m",
            "https://max.ru:444/m",
            "https://t.me/m",
        ] {
            assert!(safe_url("max", u).is_none());
        }
        assert!(safe_url("max", "https://max.ru/name/45").is_some());
    }
    #[test]
    fn ambiguous_delivery_is_never_retried() {
        let mut r = Recipient {
            secret: vec![],
            user_id: 1,
            mid: None,
            preview: true,
            show: false,
            retry: true,
            kind: "blog".into(),
            source_id: Uuid::nil(),
            nonce: Uuid::nil(),
            adapt: "fallback".into(),
            channels: vec!["telegram".into(), "vk".into(), "max".into()],
            dzen: "publish".into(),
            photo: None,
            dzen_enabled: true,
        };
        let article = Story {
            title: "PRIVATE".into(),
            slug: "story".into(),
            body: String::new(),
            excerpt: String::new(),
            cover: String::new(),
        };
        let check = |r: &Recipient, status: &str| {
            render(
                r,
                &article,
                &[Entry {
                    provider: "vk".into(),
                    status: status.into(),
                    external_url: "https://bad.org/secret".into(),
                    last_error: "<err>".into(),
                }],
                &Url::parse("https://example.org/").unwrap(),
            )
            .to_string()
        };
        let body = check(&r, "unknown");
        assert!(
            !body.contains("PRIVATE")
                && !body.contains("letter:retry")
                && body.contains("вручную")
                && body.contains("RSS")
        );
        assert!(!check(&r, "published").contains("bad.org"));
        assert!(
            check(&r, "failed").contains("letter:retry:")
                && check(&r, "failed").contains("&lt;err&gt;")
        );
        r.retry = false;
        assert!(!check(&r, "failed").contains("letter:retry:"));
    }
}
