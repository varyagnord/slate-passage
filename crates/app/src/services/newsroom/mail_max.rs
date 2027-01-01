pub(crate) mod actions;
use super::*;
use crate::services::{
    author_notifications::{MAX_API, build_http_client, open_token},
    messenger_buttons::{InlineButton, encode_keyboard_payload},
};

fn html(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(180)
        .collect::<String>()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn card(
    origin: &url::Url,
    id: Uuid,
    draft: Option<Uuid>,
    v: &Value,
    status: &str,
    note: &str,
    time: &str,
    show: bool,
) -> Result<Value> {
    let (heading, action) = match status {
        "done" => ("✅ Черновик готов", "Проверьте текст перед публикацией."),
        "waiting" => (
            "📨 Письмо получено",
            "Откройте письмо и подтвердите подготовку.",
        ),
        "failed" => ("⚠️ Нужна проверка", "Откройте письмо, чтобы разобраться."),
        "source" => ("📚 Источник добавлен", "Редакция учтёт ссылки при подборе."),
        _ => (
            "📨 Письмо получено",
            "Готовим черновик. Результат появится здесь.",
        ),
    };
    let format = match v["kind"].as_str() {
        Some("copy") => "Без правок",
        Some("news") => "Новость",
        Some("edit") => "Корректура",
        Some("guide") => "Инструкция",
        Some("review") => "Обзор",
        Some("article") => "Статья",
        Some("source") => "Источник",
        _ => "Автовыбор",
    };
    let mut text = format!("<b>{heading}</b>\nМир OpenCart · {time} МСК\n");
    if show && let Some(s) = v["subject"].as_str().filter(|s| !s.is_empty()) {
        text += &format!("\n<b>{}</b>\n", html(s))
    }
    let blog = super::inbox::destination(v) == "blog";
    if v["kind"] != "source" {
        text += if blog {
            "\n<b>Раздел</b> · Блог"
        } else {
            "\n<b>Раздел</b> · Новости"
        };
    }
    let files = v["files"].as_array().map_or(0, Vec::len);
    let links = v["links"].as_array().map_or(0, Vec::len);
    text +=
        &format!("\n<b>Формат</b> · {format}\n📎 Вложений — {files}  ·  🔗 Ссылок — {links}\n\n");
    if !note.is_empty() {
        text += &format!("{}\n", html(note))
    }
    text += action;
    text += "\n<i>Автопубликации нет.</i>";
    let link = |label: &str, path: &str| -> Result<InlineButton> {
        Ok(InlineButton::Link {
            text: label.into(),
            url: origin.join(path)?.to_string(),
        })
    };
    let buttons = if let Some(d) = draft {
        vec![vec![link(
            "📝 Открыть черновик",
            &super::inbox::editor_path(blog, id, d),
        )?]]
    } else if matches!(status, "waiting" | "failed") {
        vec![vec![link(
            "Проверить задание",
            &format!("/admin/newsroom/mail?open={id}"),
        )?]]
    } else {
        vec![]
    };
    let attachments = if buttons.is_empty() {
        json!([])
    } else {
        encode_keyboard_payload("max", &buttons)
    };
    Ok(json!({"text":text,"format":"html","attachments":attachments}))
}

fn upload_url(raw: &str) -> Result<url::Url> {
    let url = url::Url::parse(raw)?;
    ensure!(
        url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && url.port().is_none()
            && matches!(url.host_str(), Some("iu.oneme.ru" | "iu.max.ru")),
        "image host"
    );
    Ok(url)
}

async fn upload_photo(
    state: &AppState,
    client: &reqwest::Client,
    token: &str,
    path: &str,
) -> Result<String> {
    let png = crate::services::media::letter::max_preview(state, path).await?;
    upload_png(client, token, png).await
}

pub(crate) async fn upload_png(
    client: &reqwest::Client,
    token: &str,
    png: Vec<u8>,
) -> Result<String> {
    let upload: Value = client
        .post(format!("{MAX_API}/uploads?type=image"))
        .header("Authorization", token)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let url = upload_url(upload["url"].as_str().unwrap_or_default())?;
    // The delegated upload URL never receives the bot credential.
    let part = reqwest::multipart::Part::bytes(png)
        .file_name("cover.png")
        .mime_str("image/png")?;
    let result: Value = client
        .post(url)
        .multipart(reqwest::multipart::Form::new().part("data", part))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    result["photos"]
        .as_object()
        .and_then(|photos| photos.values().next())
        .and_then(|v| v["token"].as_str())
        .or_else(|| result["token"].as_str())
        .filter(|s| !s.is_empty() && s.len() <= 4096)
        .map(String::from)
        .ok_or_else(|| anyhow::anyhow!("preview rejected"))
}

fn with_photo(body: &mut Value, photo: &str) -> Result<()> {
    body["attachments"]
        .as_array_mut()
        .ok_or_else(|| anyhow::anyhow!("attachments"))?
        .insert(0, json!({"type":"image","payload":{"token":photo}}));
    Ok(())
}

async fn decorate(
    state: &AppState,
    id: Uuid,
    client: &reqwest::Client,
    token: &str,
    body: &mut Value,
) -> Result<()> {
    let Some((nonce,status,path,cached,preview,redraw,publish,previous,reverted,deadline,published))=sqlx::query_as::<_,(Uuid,String,String,Option<Vec<u8>>,bool,bool,bool,bool,bool,String,bool)>(
        "SELECT l.art_nonce,l.art_state,d.cover_url,l.max_photo,
          coalesce(m.settings->>'max_cover','true')='true',
          coalesce(m.settings->>'max_result','true')='true' AND coalesce(m.settings->>'covers','true')='true' AND coalesce((SELECT config->>'covers' FROM newsroom),'true')='true',
          coalesce(m.settings->>'max_publish','false')='true',l.art_previous<>'',l.art_reverted,
          coalesce(to_char(l.art_until AT TIME ZONE 'Europe/Moscow','HH24:MI'),''),(l.released_news IS NOT NULL OR l.released_post IS NOT NULL)
         FROM editorial_letters l JOIN editorial_mailbox m ON m.owner_id=l.owner_id
         JOIN ai_blog_drafts d ON d.id=l.draft_id AND d.author_id=l.owner_id
         WHERE l.id=$1 AND l.status='done' AND l.art_base=d.cover_url AND l.copy_revision IS NULL
         AND ((d.status='ready' AND l.released_news IS NULL AND l.released_post IS NULL AND NOT EXISTS(SELECT FROM site_news n WHERE n.origin_letter=l.id OR n.slug='news-'||replace(l.id::text,'-','')))
           OR (d.status='published' AND (EXISTS(SELECT FROM site_news n WHERE n.id=l.released_news AND n.cover_url=d.cover_url AND n.published_at<=now())
           OR EXISTS(SELECT FROM blog_posts b WHERE b.id=l.released_post AND b.cover_url=d.cover_url AND b.is_published AND b.published_at<=now()))))")
        .bind(id).fetch_optional(&state.db).await? else{return Ok(())};
    if !published {
        controls(
            body,
            nonce,
            &status,
            !path.is_empty(),
            preview,
            redraw,
            publish,
            previous,
            reverted,
            &deadline,
        )?;
    }
    if preview && !path.is_empty() && status != "manual" {
        let photo = if let Some(cached) = cached {
            ai_provider::unseal(&cached)?
        } else {
            let value = upload_photo(state, client, token, &path).await?;
            let sealed = ai_provider::seal(&value)?;
            ensure!(sqlx::query("UPDATE editorial_letters SET max_photo=$3 WHERE id=$1 AND art_nonce=$2 AND encrypted IS NOT NULL")
               .bind(id).bind(nonce).bind(sealed).execute(&state.db).await?.rows_affected()==1,"stale cover");
            value
        };
        with_photo(body, &photo)?;
    }
    Ok(())
}

fn controls(
    body: &mut Value,
    nonce: Uuid,
    status: &str,
    has_cover: bool,
    preview: bool,
    redraw: bool,
    publish: bool,
    previous: bool,
    reverted: bool,
    deadline: &str,
) -> Result<()> {
    let button = |label: &str, cmd: &str| json!({"type":"callback","text":label,"payload":format!("letter:{cmd}:{nonce}"),"intent":if cmd=="read"{"positive"}else{"default"}});
    if !deadline.is_empty() {
        let header = body["text"]
            .as_str()
            .unwrap_or_default()
            .split("\n<b>Формат")
            .next()
            .unwrap_or_default()
            .trim();
        body["text"] = json!(format!(
            "{header}\n\n<b>Что изменить на обложке?</b>\nНапишите одним сообщением до {deadline} МСК. Например, «Сделай фургон оранжевым, сохрани фон».\n\nИли создайте другую обложку с нуля."
        ));
        body["attachments"][0]["payload"]["buttons"] =
            json!([[button("Создать заново", "art"), button("Отмена", "back")]]);
        return Ok(());
    }
    if status == "pending" {
        // Keep the draft link but remove the ready-to-publish language while RED works.
        let heading = if has_cover {
            "Готовим новый вариант обложки"
        } else {
            "Создаём обложку"
        };
        let details = if has_cover && preview {
            "Сейчас вы видите прежний вариант. Он останется в черновике, если правка не удастся."
        } else {
            "Текст уже можно проверить в черновике."
        };
        let next = match (preview, publish) {
            (true, true) => {
                "Когда обложка будет готова, здесь появятся изображение и кнопки правки и публикации."
            }
            (true, false) => {
                "После обработки здесь появятся изображение и кнопки управления обложкой."
            }
            (false, true) => "После обработки здесь появится кнопка публикации.",
            (false, false) => "Результат можно будет посмотреть в черновике.",
        };
        let text = body["text"].as_str().unwrap_or_default();
        let context = text
            .split("\n<b>Формат")
            .next()
            .unwrap_or_default()
            .split_once('\n')
            .map_or("", |(_, v)| v.trim());
        body["text"] = json!(format!(
            "🎨 <b>{heading}</b>\n{context}\n\n{details}\n\n{next}\n<i>Автопубликации нет.</i>"
        ));
        return Ok(());
    }
    let caption = match status {
        "failed" if !has_cover => "Не удалось создать обложку. Попробуйте ещё раз.",
        "failed" => "Не удалось обновить обложку. Оставили прежнюю.",
        "mail" => "Обложка из письма прикреплена.",
        "ready" if reverted => "Вернули прежнюю обложку. Новый вариант тоже сохранён.",
        "ready" => "Обложка создана и прикреплена.",
        _ => "",
    };
    if !caption.is_empty() {
        body["text"] = json!(format!(
            "{}\n\n{}",
            body["text"].as_str().unwrap_or_default(),
            caption
        ));
    }
    let buttons = body["attachments"][0]["payload"]["buttons"]
        .as_array_mut()
        .ok_or_else(|| anyhow::anyhow!("keyboard"))?;
    if preview && status != "manual" {
        let mut row = vec![];
        if redraw {
            row.push(if has_cover {
                button("Изменить обложку", "edit")
            } else {
                button("Создать обложку", "art")
            });
        }
        if has_cover && previous {
            row.push(button(
                if reverted {
                    "Вернуть новую"
                } else {
                    "Вернуть прежнюю"
                },
                "undo",
            ));
        }
        if !row.is_empty() {
            buttons.insert(0, json!(row))
        }
    }
    if publish && (status != "failed" || has_cover) {
        buttons.push(json!([button("Опубликовать на сайте", "read")]));
    }
    Ok(())
}

fn receipt(origin: &url::Url, path: &str, v: &Value, show: bool) -> Result<Value> {
    let mut text = String::from("<b>✅ Материал опубликован на сайте</b>");
    if show && let Some(s) = v["subject"].as_str() {
        text += &format!("\n{}", html(s))
    }
    let link = InlineButton::Link {
        text: "Читать материал".into(),
        url: origin.join(path)?.to_string(),
    };
    Ok(
        json!({"text":text,"format":"html","attachments":encode_keyboard_payload("max",&vec![vec![link]])}),
    )
}

async fn deliver(state: &AppState, id: Uuid) -> Result<(String, i64)> {
    let (secret,target,old_target,mid,raw,status,note,draft,time,show,published,waiting)=sqlx::query_as::<_,(Vec<u8>,i64,Option<i64>,Option<String>,Vec<u8>,String,String,Option<Uuid>,String,bool,Option<String>,bool)>(
 "SELECT a.token_cipher,p.max_user_id,l.max_target,l.max_mid,l.encrypted,l.status,l.note,l.draft_id,
 to_char(l.created_at AT TIME ZONE 'Europe/Moscow','DD.MM HH24:MI'),coalesce((m.settings->>'show_subject')::bool,false),
 coalesce((SELECT '/news/'||slug FROM site_news WHERE id=l.released_news AND published_at<=now()),
 (SELECT '/blog/'||slug FROM blog_posts WHERE id=l.released_post AND is_published AND published_at<=now())),l.copy_revision IS NOT NULL
 FROM editorial_letters l JOIN editorial_mailbox m ON m.owner_id=l.owner_id
 JOIN users u ON u.id=m.owner_id AND u.role_code='superadmin' AND NOT u.is_anonymized
 JOIN author_notification_prefs p ON p.seller_id=u.id AND p.max_enabled AND p.max_linked_at IS NOT NULL AND p.max_user_id>0
 JOIN author_notify_channels a ON a.provider='max' AND a.enabled AND a.token_cipher IS NOT NULL
 WHERE l.id=$1 AND m.settings->>'max_enabled'='true' AND m.settings->>'enabled'='true'")
 .bind(id).fetch_one(&state.db).await?;
    let data = serde_json::from_str(&ai_provider::unseal(&raw)?)?;
    let mut body = if let Some(path) = published {
        receipt(&state.config.primary_origin, &path, &data, show)?
    } else if waiting {
        json!({"text":super::mail_release::WAIT,"format":"html","attachments":[]})
    } else {
        card(
            &state.config.primary_origin,
            id,
            draft,
            &data,
            &status,
            &note,
            &time,
            show,
        )?
    };
    let token = open_token("max", &secret)?;
    let client = build_http_client(state, "max").await?;
    if status == "done" && draft.is_some() {
        decorate(state, id, &client, &token, &mut body).await?;
    }
    let url = format!("{MAX_API}/messages");
    let mid = mid.filter(|_| old_target == Some(target));
    let req = match &mid {
        Some(m) => client.put(&url).query(&[("message_id", m)]),
        None => client.post(&url).query(&[("user_id", target)]),
    };
    let response = req
        .header("Authorization", token)
        .json(&body)
        .send()
        .await?;
    ensure!(response.status().is_success(), "max");
    let result: Value = response.json().await?;
    if let Some(m) = mid {
        ensure!(result["success"] == true, "edit");
        return Ok((m, target));
    }
    Ok((
        result
            .pointer("/message/body/mid")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow::anyhow!("mid"))?
            .to_owned(),
        target,
    ))
}
async fn tick(state: &AppState) -> Result<()> {
    actions::expire(state).await?;
    let Some((id,attempt,version))=sqlx::query_as::<_,(Uuid,i16,String)>(
 "UPDATE editorial_letters SET max_attempts=max_attempts+1,max_due=now()+interval '60 seconds'
 WHERE id=(SELECT id FROM editorial_letters WHERE max_due<=now() AND max_attempts<4 ORDER BY max_due LIMIT 1 FOR UPDATE SKIP LOCKED)
 RETURNING id,max_attempts,status").fetch_optional(&state.db).await? else{return Ok(())};
    match deliver(state, id).await {
        Ok((mid, target)) => {
            sqlx::query("UPDATE editorial_letters SET max_mid=$2,max_target=$3,max_error=false,max_due=CASE WHEN max_attempts=$5 AND (status=$4 OR status='running' AND $4='queued') THEN NULL ELSE now() END WHERE id=$1").bind(id).bind(mid).bind(target).bind(version).bind(attempt).execute(&state.db).await?;
        }
        Err(_) => {
            sqlx::query("UPDATE editorial_letters SET max_error=true,max_photo=CASE WHEN max_attempts>=2 THEN NULL ELSE max_photo END,max_due=CASE WHEN max_attempts>=4 THEN NULL ELSE now()+make_interval(secs=>$2) END WHERE id=$1 AND max_attempts=$3").bind(id).bind(15.*f64::from(attempt).powi(2)).bind(attempt).execute(&state.db).await?;
        }
    }
    Ok(())
}
pub(super) async fn worker(state: &AppState) {
    loop {
        if tick(state).await.is_err() {
            tracing::warn!("mail notification queue unavailable")
        }
        sleep(Duration::from_secs(3)).await;
    }
}
#[test]
fn card_is_private_and_never_publishes() {
    let data = json!({"subject":"<b>Новость</b> & срок","body":"Нельзя передавать","files":[{"name":"внутреннее"}]});
    for show in [false, true] {
        let result = card(
            &"https://miropencart.ru".parse().unwrap(),
            Uuid::now_v7(),
            Some(Uuid::now_v7()),
            &data,
            "done",
            "",
            "10:12",
            show,
        )
        .unwrap();
        let text = result.to_string();
        assert_eq!(text.contains("&lt;b&gt;Новость"), show);
        assert!(
            !text.contains("Нельзя")
                && !text.contains("внутреннее")
                && !text.contains("publish")
                && !text.contains("callback")
        );
        assert_eq!(
            result["attachments"][0]["payload"]["buttons"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert!(
            !text.contains("Входящие")
                && !text.contains("Открыть как новость")
                && !text.contains("/admin/newsroom/mail")
        );
    }
}

use crate::services::messenger_buttons::IncomingCallback;

fn command(cb: &IncomingCallback, body: &Value) -> Result<(String, Uuid, i64)> {
    ensure!(
        body["message"]["recipient"]["chat_type"] == "dialog"
            && body["message"]["recipient"]["chat_id"].as_i64() == Some(cb.chat_id)
            && body["callback"]["user"]["is_bot"] != true,
        "private"
    );
    let sender = body["callback"]["user"]["user_id"]
        .as_i64()
        .filter(|x| *x > 0)
        .ok_or_else(|| anyhow::anyhow!("user"))?;
    let Some(("letter", action, key)) = cb
        .payload
        .split_once(':')
        .and_then(|(a, b)| b.split_once(':').map(|(x, y)| (a, x, y)))
    else {
        anyhow::bail!("payload")
    };
    ensure!(
        matches!(
            action,
            "retry" | "read" | "send" | "cancel" | "art" | "edit" | "back" | "undo"
        ),
        "action"
    );
    Ok((action.into(), key.parse()?, sender))
}

async fn decide(
    state: &AppState,
    cb: &IncomingCallback,
    body: &Value,
) -> Result<(String, Vec<Vec<InlineButton>>)> {
    let (action, key, sender) = command(cb, body)?;
    if action == "retry" {
        let result =
            crate::services::autopublish::dispatch::report::retry(state, key, cb, sender).await?;
        return Ok((result, vec![]));
    }
    use actions::Action;
    let cover_action = match action.as_str() {
        "art" => Some(Action::Redraw),
        "edit" => Some(Action::Ask),
        "undo" => Some(Action::Restore),
        "back" => Some(Action::Cancel),
        _ => None,
    };
    if let Some(request) = cover_action {
        let mid = cb
            .message_id
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("missing message"))?;
        let feedback = actions::change(state, key, mid, cb.chat_id, sender, request).await?;
        return Ok((feedback.into(), vec![]));
    }
    let mut tx = state.db.begin().await?;
    let (id,owner,draft,sqlx::types::Json(d),cover,revision,valid,action_id,blog)=sqlx::query_as::<_,(Uuid,Uuid,Uuid,sqlx::types::Json<DraftContent>,String,Vec<u8>,bool,Uuid,bool)>(
    "SELECT l.id,l.owner_id,d.id,d.content,d.cover_url,h.rev,
       coalesce(l.confirm_until>clock_timestamp() AND l.confirm_revision=h.rev,false),l.art_nonce,l.destination='blog'
     FROM editorial_letters l JOIN editorial_mailbox m ON m.owner_id=l.owner_id
     JOIN ai_blog_drafts d ON d.id=l.draft_id AND d.author_id=l.owner_id
     JOIN users u ON u.id=l.owner_id AND u.role_code='superadmin' AND NOT u.is_anonymized
     JOIN author_notification_prefs p ON p.seller_id=u.id AND p.max_enabled AND p.max_linked_at IS NOT NULL
     CROSS JOIN LATERAL (SELECT sha256(convert_to(jsonb_build_array(d.id,d.content,d.cover_url,l.destination,m.revision,p.max_linked_at)::text,'UTF8')) rev) h
     WHERE (($1 AND l.art_nonce=$2) OR (NOT $1 AND l.confirm_id=$2)) AND l.max_mid=$3
       AND p.max_chat_id=$4 AND p.max_user_id=$5 AND l.max_target=$5
       AND l.status='done' AND d.status='ready' AND m.settings->>'enabled'='true'
       AND l.art_until IS NULL AND l.art_state<>'pending' AND (l.art_state<>'failed' OR d.cover_url<>'') AND l.art_base=d.cover_url
       AND l.encrypted IS NOT NULL AND l.released_post IS NULL AND l.released_news IS NULL AND l.copy_revision IS NULL
       AND m.settings->>'max_enabled'='true' AND m.settings->>'max_publish'='true'
       AND NOT EXISTS(SELECT FROM site_news n WHERE n.origin_letter=l.id OR n.slug='news-'||replace(l.id::text,'-',''))
     FOR UPDATE OF l,d FOR SHARE OF p,u,m")
    .bind(action=="read").bind(key).bind(cb.message_id.as_deref()).bind(cb.chat_id).bind(sender).fetch_one(&mut *tx).await?;
    ensure!(d.valid() && cover.len() <= 400, "invalid");
    let link = |text: &str, path: String| -> Result<InlineButton> {
        Ok(InlineButton::Link {
            text: text.into(),
            url: state.config.primary_origin.join(&path)?.into(),
        })
    };
    let button = |label: &str, action: &str, id: Uuid| InlineButton::Callback {
        text: label.into(),
        payload: format!("letter:{action}:{id}"),
        intent: "default",
    };
    if action == "read" {
        let destinations = crate::services::autopublish::dispatch::options(&mut *tx)
            .await?
            .mail_summary(blog);
        let nonce:Uuid=sqlx::query_scalar("UPDATE editorial_letters SET confirm_id=gen_random_uuid(),confirm_until=now()+interval '2 minutes',confirm_revision=$2 WHERE id=$1 RETURNING confirm_id").bind(id).bind(revision).fetch_one(&mut *tx).await?;
        let image = if cover.is_empty() {
            "Без обложки"
        } else {
            "С обложкой"
        };
        let full = format!("{}\n\n{}\n\n{}", d.title, d.excerpt, d.content);
        let text = if full.chars().count() > 3600 {
            format!(
                "{}…\n\nПоказано начало. Полный текст по ссылке.",
                full.chars().take(3500).collect::<String>()
            )
        } else {
            full
        };
        tx.commit().await?;
        return Ok((
            format!(
                "Подтвердить выпуск? {image}\nПлощадки — {destinations}.\nПодтверждение действует 2 минуты.\n\n{text}"
            ),
            vec![
                vec![link(
                    "Открыть черновик",
                    super::inbox::editor_path(blog, id, draft),
                )?],
                vec![
                    button("Подтверждаю выпуск", "send", nonce),
                    button("Отмена", "cancel", nonce),
                ],
                vec![button("Обновить просмотр", "read", action_id)],
            ],
        ));
    }
    sqlx::query("UPDATE editorial_letters SET confirm_id=NULL,confirm_until=NULL,confirm_revision=NULL WHERE id=$1").bind(id).execute(&mut *tx).await?;
    if action == "cancel" || !valid {
        tx.commit().await?;
        let msg = if action == "cancel" {
            "Выпуск отменён."
        } else {
            "Время вышло или текст изменился. Проверьте его снова."
        };
        return Ok((
            format!("{msg}\n{}\nЧерновик сохранён.", d.title),
            vec![
                vec![button("Опубликовать на сайте", "read", action_id)],
                vec![link(
                    "Открыть черновик",
                    super::inbox::editor_path(blog, id, draft),
                )?],
            ],
        ));
    }
    let path = super::mail_release::publish(state, &mut tx, id, owner, draft, &d, &cover, false)
        .await?
        .ok_or_else(|| anyhow::anyhow!("duplicate or empty"))?;
    tx.commit().await?;
    super::mail_release::after(state, &path).await;
    Ok((
        format!("✅ Опубликовано на сайте\n{}", d.title),
        vec![vec![link("Читать материал", path)?]],
    ))
}

pub(crate) async fn callback(state: &AppState, token: &str, cb: &IncomingCallback, body: &Value) {
    let result = decide(state, cb, body).await;
    let mut response = match result {
        Ok((toast, buttons)) if buttons.is_empty() => json!({"notification":toast}),
        Ok((text, buttons)) => {
            json!({"notification":"Готово","message":{"text":text,"attachments":encode_keyboard_payload("max",&buttons)}})
        }
        Err(_) => json!({"notification":"Действие недоступно. Проверьте статус черновика."}),
    };
    if response["message"].is_object() {
        let saved=sqlx::query_as::<_,(Option<Vec<u8>>,Uuid,bool,bool,bool)>("SELECT l.max_photo,l.art_nonce,l.art_previous<>'',l.art_reverted,
            coalesce(m.settings->>'max_result','true')='true' AND coalesce(m.settings->>'covers','true')='true'
            AND coalesce((SELECT config->>'covers' FROM newsroom),'true')='true'
            AND d.status='ready' AND l.art_until IS NULL AND d.cover_url<>'' AND l.art_base=d.cover_url AND l.art_state NOT IN ('pending','manual')
            FROM editorial_letters l JOIN editorial_mailbox m ON m.owner_id=l.owner_id
            JOIN ai_blog_drafts d ON l.draft_id=d.id AND l.owner_id=d.author_id
            WHERE l.max_mid=$1 AND l.max_target=$2 AND coalesce(m.settings->>'max_cover','true')='true'")
            .bind(cb.message_id.as_deref()).bind(body["callback"]["user"]["user_id"].as_i64()).fetch_optional(&state.db).await;
        if let Ok(Some((sealed, nonce, previous, reverted, can_draw))) = saved {
            if can_draw
                && let Some(rows) =
                    response["message"]["attachments"][0]["payload"]["buttons"].as_array_mut()
            {
                let mut choices = vec![
                    json!({"type":"callback","text":"Изменить обложку","payload":format!("letter:edit:{nonce}"),"intent":"default"}),
                ];
                if previous {
                    choices.push(json!({"type":"callback","text":if reverted{"Вернуть новую"}else{"Вернуть прежнюю"},"payload":format!("letter:undo:{nonce}"),"intent":"default"}));
                }
                rows.push(json!(choices));
            }
            if let Some(bytes) = sealed
                && let Ok(photo) = ai_provider::unseal(&bytes)
            {
                let _ = with_photo(&mut response["message"], &photo);
            }
        }
    }
    if let Ok(http) = build_http_client(state, "max").await {
        let sent = http
            .post(format!("{MAX_API}/answers"))
            .query(&[("callback_id", &cb.callback_id)])
            .header("Authorization", token)
            .json(&response)
            .send()
            .await;
        if !sent.is_ok_and(|r| r.status().is_success()) {
            tracing::warn!("MAX editorial callback unavailable");
        }
    }
}
#[test]
fn private_callbacks_only() {
    let mut body = json!({"message":{"recipient":{"chat_type":"dialog","chat_id":3}},"callback":{"user":{"user_id":4}}});
    let mut cb = IncomingCallback {
        callback_id: "a".into(),
        chat_id: 3,
        message_id: Some("mid".into()),
        payload: format!("letter:read:{}", Uuid::now_v7()),
    };
    assert_eq!(command(&cb, &body).unwrap().2, 4);
    cb.payload = cb.payload.replace("read", "art");
    assert_eq!(command(&cb, &body).unwrap().0, "art");
    cb.payload = cb.payload.replace("art", "publish");
    assert!(command(&cb, &body).is_err());
    cb.payload = cb.payload.replace("publish", "send");
    body["message"]["recipient"]["chat_type"] = json!("chat");
    assert!(command(&cb, &body).is_err());
}

#[test]
fn preview_keeps_controls_and_confines_upload() {
    assert!(upload_url("https://iu.oneme.ru/upload?x=1").is_ok());
    for url in [
        "http://iu.oneme.ru/upload",
        "https://iu.oneme.ru.invalid",
        "https://iu.oneme.ru:8443",
        "https://user@iu.oneme.ru/",
    ] {
        assert!(upload_url(url).is_err());
    }
    let mut body = json!({"attachments":[{"type":"inline_keyboard","payload":{"buttons":[[{"text":"Действие"}]]}}]});
    with_photo(&mut body, "example").unwrap();
    assert_eq!(body["attachments"][0]["payload"]["token"], "example");
    assert_eq!(
        body["attachments"][1]["payload"]["buttons"][0][0]["text"],
        "Действие"
    );
}

#[test]
fn cover_choices_follow_draft_state() {
    let n = Uuid::now_v7();
    for (state, deadline, reverted, needed, absent) in [
        ("pending", "", false, "Готовим новый вариант", "letter:"),
        ("ready", "13:03", false, "letter:back", "letter:read"),
        ("ready", "", false, "Вернуть прежнюю", "letter:art"),
        ("ready", "", true, "Вернуть новую", "letter:back"),
        ("failed", "", false, "letter:undo", "letter:send"),
    ] {
        let mut b = card(
            &"https://miropencart.ru".parse().unwrap(),
            n,
            Some(n),
            &json!({}),
            "done",
            "",
            "12:53",
            true,
        )
        .unwrap();
        controls(
            &mut b, n, state, true, true, true, true, true, reverted, deadline,
        )
        .unwrap();
        assert!(b.to_string().contains(needed) && !b.to_string().contains(absent));
    }
}

#[test]
fn processing_explains_the_missing_actions_before_the_fold() {
    let n = Uuid::now_v7();
    let mut b = card(
        &"https://miropencart.ru".parse().unwrap(),
        n,
        Some(n),
        &json!({"subject":"Склад <МСК>"}),
        "done",
        "Редактор закончил работу",
        "12:53",
        true,
    )
    .unwrap();
    controls(
        &mut b, n, "pending", true, true, true, true, true, false, "",
    )
    .unwrap();
    let caption = b["text"].as_str().unwrap();
    assert!(caption.starts_with("🎨 <b>Готовим новый вариант обложки"));
    assert!(
        caption.contains("Склад &lt;МСК&gt;") && caption.contains("кнопки правки и публикации")
    );
    assert!(!caption.contains("Черновик готов") && !caption.contains("Проверьте текст"));
    assert!(!b.to_string().contains("letter:"));
    assert!(b.to_string().contains("Открыть черновик"));
}
