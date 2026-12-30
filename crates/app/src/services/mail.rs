use anyhow::{Context, ensure};
use lettre::{
    AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor, message::{Mailbox, MultiPart},
    transport::smtp::authentication::Credentials,
};
use std::time::Duration;
use url::Url;

#[derive(Clone, Copy)]
pub enum AccountAction {
    Register,
    Reset,
    AddAddress,
    SignIn,
    ConnectProvider,
    StaffNotifications,
}

fn account_message(
    origin: &Url,
    mut sender: Mailbox,
    reply_to: Option<Mailbox>,
    recipient: Mailbox,
    action: AccountAction,
    token: &str,
    lang: &str,
) -> anyhow::Result<Message> {
    let tr = |text| miropencart_templates::locale::translate(lang, text);
    let (subject, button, description) = match action {
        AccountAction::Register => ("Подтвердите адрес для регистрации", "Подтвердить адрес", "Получен запрос на создание аккаунта в «Мир OpenCart»."),
        AccountAction::Reset => ("Восстановление пароля", "Задать новый пароль", "Получен запрос на смену пароля вашего аккаунта в «Мир OpenCart»."),
        AccountAction::AddAddress => ("Подтвердите адрес для входа", "Подтвердить адрес", "Получен запрос на привязку этого адреса к вашему аккаунту в «Мир OpenCart»."),
        AccountAction::SignIn => ("Вход без пароля", "Продолжить вход", "Получен запрос на вход без пароля в «Мир OpenCart»."),
        AccountAction::StaffNotifications => ("Подтвердите почту для уведомлений", "Подтвердить адрес", "Получен запрос на изменение адреса уведомлений административного кабинета в «Мир OpenCart»."),
        AccountAction::ConnectProvider => ("Подтвердите почту для соцвхода", "Подтвердить адрес", "Подтвердите почту, чтобы завершить вход в «Мир OpenCart»."),
    };
    sender.name.get_or_insert_with(|| "Мир OpenCart".into());
    let path = match action {
        AccountAction::SignIn | AccountAction::ConnectProvider => "/auth/email-confirm",
        AccountAction::StaffNotifications => "/admin/security/email/confirm",
        _ => "/auth/email",
    };
    let mut url = origin.join(&miropencart_templates::locale::path(lang, path))?;
    let staff_notifications = matches!(action, AccountAction::StaffNotifications);
    if staff_notifications {
        url.set_fragment(Some(token));
    } else {
        url.query_pairs_mut().append_pair("token", token);
    }
    let (subject,button,description) = (tr(subject),tr(button),tr(description));
    let note = tr("Ссылка действует 30 минут. Если вы ничего не запрашивали, просто проигнорируйте письмо.");
    let manual_code = if staff_notifications { format!("Код для ручного ввода: {token}\n\n") } else { String::new() };
    let plain = format!("{description}\n\n{button}\n{url}\n\n{manual_code}{note}");
    let href = url.as_str().replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;").replace('>', "&gt;");
    let escape = |label: &str| label.replace('&',"&amp;").replace('<',"&lt;").replace('>',"&gt;");
    let description = escape(description);
    let button = escape(button);
    let note = escape(note);
    let manual_code_html = if staff_notifications { format!("<p>{}</p>",escape(manual_code.trim_end())) } else { String::new() };
    let html = format!("<!doctype html><html lang=\"{lang}\"><body><p>{description}</p><p><a href=\"{href}\">{button}</a></p>{manual_code_html}<p>{note}</p></body></html>");
    let mut message = Message::builder()
        .from(sender)
        .to(recipient)
        .subject(format!("{subject} · Мир OpenCart"))
        .message_id(Some(format!("<{}@{}>", uuid::Uuid::new_v4(), origin.host_str().context("Нет домена отправителя")?)));
    if let Some(reply_to) = reply_to {
        message = message.reply_to(reply_to);
    }
    Ok(message.multipart(MultiPart::alternative_plain_html(plain, html))?)
}

pub fn email_address(input: &str) -> Option<String> {
    let address = input.trim().to_ascii_lowercase();
    if address.len() > 254
        || !address.is_ascii()
        || address.chars().any(|c| c.is_ascii_whitespace())
    {
        return None;
    }
    address.parse::<lettre::Address>().ok()?;
    Some(address)
}

pub async fn send_action(
    origin: &Url,
    email: &str,
    action: AccountAction,
    token: &str,
    lang: &str,
) -> anyhow::Result<()> {
    let mail = Mailbox::new(None, email.parse()?);
    let (transport, sender, reply_to) = transport(origin)?;
    let message = account_message(origin, sender, reply_to, mail, action, token, lang)?;
    transport.send(message).await?;
    Ok(())
}

pub async fn send_agreement_code(origin: &Url, email: &str, code: &str) -> anyhow::Result<()> {
    let (transport, sender, reply_to) = transport(origin)?;
    let mut message = Message::builder().from(sender).to(email.parse()?)
        .subject("Подписание заявления · Мир OpenCart")
        .message_id(Some(format!("<{}@{}>", uuid::Uuid::new_v4(),
            origin.host_str().context("Нет домена отправителя")?)));
    if let Some(reply_to) = reply_to {
        message = message.reply_to(reply_to);
    }
    let message = message.body(format!(
        "Код подтверждения заявления о присоединении: {code}\r\n\r\nВведите его в кабинете автора в течение 10 минут. Если вы ничего не запрашивали, проигнорируйте письмо."
    ))?;
    transport.send(message).await?;
    Ok(())
}

pub async fn send_author_decision(origin: &Url, email: &str, lang: &str, approved: bool) -> anyhow::Result<()> {
    let tr = |text| miropencart_templates::locale::translate(lang, text);
    let subject = tr(if approved { "Ваша заявка автора одобрена" } else { "Уточните заявку автора" });
    let link = origin.join(&miropencart_templates::locale::path(lang, "/authors/apply"))?;
    let (transport, sender, reply_to) = transport(origin)?;
    let mut message = Message::builder().from(sender).to(email.parse()?).subject(format!("{subject} · Мир OpenCart"))
        .message_id(Some(format!("<{}@{}>",uuid::Uuid::new_v4(),origin.host_str().context("Нет домена отправителя")?)));
    if let Some(reply) = reply_to {message=message.reply_to(reply);}
    transport.send(message.body(format!("{subject}\r\n\r\n{link}"))?).await?;
    Ok(())
}

pub async fn send_module_moderation(
    origin: &Url,
    email: &str,
    lang: &str,
    title: &str,
    slug: &str,
    action: &str,
    reason: &str,
) -> anyhow::Result<()> {
    let (subject, intro, path) = match action {
        "approve" => (
            format!("Модуль «{title}» опубликован"),
            format!("Ваш модуль «{title}» прошёл модерацию и опубликован на витрине «Мир OpenCart»."),
            format!("/module/{slug}"),
        ),
        "restore" => (
            format!("Модуль «{title}» восстановлен на витрине"),
            format!("Публикация модуля «{title}» восстановлена. Карточка снова доступна покупателям."),
            format!("/module/{slug}"),
        ),
        "request_changes" => (
            format!("Требуются доработки по модулю «{title}»"),
            format!("Модуль «{title}» возвращён на доработку. Исправьте замечания и отправьте его повторно."),
            "/seller/modules".to_owned(),
        ),
        "reject" => (
            format!("Модуль «{title}» отклонён на модерации"),
            format!("Модуль «{title}» отклонён по итогам проверки модератором."),
            "/seller/modules".to_owned(),
        ),
        "suspend_soft" => (
            format!("Продажи модуля «{title}» приостановлены"),
            format!("Новые продажи модуля «{title}» временно остановлены. Доступ к архивам для ранее купивших пользователей сохранён."),
            "/seller/modules".to_owned(),
        ),
        "suspend_hard" => (
            format!("Модуль «{title}» снят с витрины и заблокирован"),
            format!("Модуль «{title}» снят с витрины, а выдача архивов приостановлена до устранения нарушений."),
            "/seller/modules".to_owned(),
        ),
        "commission_change" => (
            format!("Изменена комиссия по модулю «{title}»"),
            format!("Администрация площадки обновила индивидуальную ставку комиссии для модуля «{title}»."),
            "/seller/modules".to_owned(),
        ),
        "transfer_owner" => (
            format!("Передача прав на модуль «{title}»"),
            format!("Права управления модулем «{title}» перенесены новому владельцу в соответствии с решением администрации."),
            "/seller/modules".to_owned(),
        ),
        "quarantine_release" | "revoke_release" => (
            format!("Релиз модуля «{title}» ограничен на проверке"),
            format!("Один из релизов модуля «{title}» помещён в карантин или отозван модератором."),
            "/seller/modules".to_owned(),
        ),
        "approve_release" | "rollback_release" => (
            format!("Обновлён активный релиз модуля «{title}»"),
            format!("Статус релиза или активная версия модуля «{title}» обновлены модератором."),
            format!("/module/{slug}"),
        ),
        "trust_tier_change" => (
            format!("Обновлён уровень доверия автора"),
            format!("Администрация площадки обновила уровень доверия для вашего аккаунта автора."),
            "/seller/modules".to_owned(),
        ),
        "scan_result" => (
            format!("Архив модуля «{title}» помещён в карантин сканером безопасности"),
            format!("Автоматический сканер ZIP/OCMOD обнаружил критические замечания в загруженном релизе модуля «{title}» и временно ограничил его выдачу до проверки модератором. Проверьте архив и загрузите исправленную сборку."),
            "/seller/modules".to_owned(),
        ),
        _ => (
            format!("Обновление статуса модуля «{title}»"),
            format!("Статус модуля «{title}» был обновлён администрацией площадки."),
            "/seller/modules".to_owned(),
        ),
    };
    let link = origin.join(&miropencart_templates::locale::path(lang, &path))?;
    let (transport, mut sender, reply_to) = transport(origin)?;
    sender.name.get_or_insert_with(|| "Мир OpenCart".into());
    let mut message = Message::builder()
        .from(sender)
        .to(email.parse()?)
        .subject(format!("{subject} · Мир OpenCart"))
        .message_id(Some(format!(
            "<{}@{}>",
            uuid::Uuid::new_v4(),
            origin.host_str().context("Нет домена отправителя")?
        )));
    if let Some(reply) = reply_to {
        message = message.reply_to(reply);
    }
    let trimmed_reason = reason.trim();
    let comment_block = if trimmed_reason.is_empty() {
        String::new()
    } else {
        format!("\r\n\r\nКомментарий модератора:\r\n{trimmed_reason}")
    };
    let body = format!("{intro}{comment_block}\r\n\r\nПерейти: {link}");
    transport.send(message.body(body)?).await?;
    Ok(())
}

pub(super) fn transport(origin: &Url) -> anyhow::Result<(AsyncSmtpTransport<Tokio1Executor>, Mailbox, Option<Mailbox>)> {
    let local = origin.scheme() == "http";
    let host = std::env::var("SMTP_HOST")
        .ok()
        .or_else(|| local.then(|| "127.0.0.1".into()))
        .context("SMTP_HOST не настроен")?;
    let port = std::env::var("SMTP_PORT")
        .ok()
        .map(|number| number.parse())
        .transpose()?
        .unwrap_or(if local { 1025 } else { 587 });
    let mode = std::env::var("SMTP_TLS").unwrap_or_else(|_| {
        if local {
            "local".into()
        } else {
            "starttls".into()
        }
    });
    let mut transport = match mode.as_str() {
        "local" => {
            ensure!(
                local && matches!(host.as_str(), "localhost" | "127.0.0.1" | "::1" | "mailpit"),
                "SMTP без TLS доступен только в локальной разработке"
            );
            AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(&host)
        }
        "starttls" => AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(&host)?,
        "tls" => AsyncSmtpTransport::<Tokio1Executor>::relay(&host)?,
        _ => anyhow::bail!("SMTP_TLS: допустимо starttls, tls или local"),
    }
    .port(port)
    .timeout(Some(Duration::from_secs(8)));
    if let Ok(user) = std::env::var("SMTP_USERNAME") {
        transport = transport.credentials(Credentials::new(user, std::env::var("SMTP_PASSWORD")?));
    }
    let sender = std::env::var("SMTP_FROM")
        .ok()
        .or_else(|| local.then(|| "Мир OpenCart <account@miropencart.local>".into()))
        .context("SMTP_FROM не настроен")?
        .parse::<Mailbox>()?;
    let reply_to = std::env::var("SMTP_REPLY_TO").ok()
        .or_else(|| (!local && origin.host_str() == Some("miropencart.ru")).then(|| "Поддержка Мир OpenCart <support@miropencart.ru>".into()))
        .map(|value| value.parse::<Mailbox>()).transpose()?;
    Ok((transport.build(), sender, reply_to))
}


/// RFC 2369 / RFC 8058 `List-Unsubscribe` header for native one-click opt-out
/// in Yandex Mail, Mail.ru, Gmail and Apple Mail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListUnsubscribe(pub String);

impl lettre::message::header::Header for ListUnsubscribe {
    fn name() -> lettre::message::header::HeaderName {
        lettre::message::header::HeaderName::new_from_ascii_str("List-Unsubscribe")
    }

    fn parse(s: &str) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        Ok(Self(s.to_owned()))
    }

    fn display(&self) -> lettre::message::header::HeaderValue {
        lettre::message::header::HeaderValue::new(Self::name(), self.0.clone())
    }
}

/// RFC 8058 `List-Unsubscribe-Post: List-Unsubscribe=One-Click` header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ListUnsubscribePost;

impl lettre::message::header::Header for ListUnsubscribePost {
    fn name() -> lettre::message::header::HeaderName {
        lettre::message::header::HeaderName::new_from_ascii_str("List-Unsubscribe-Post")
    }

    fn parse(_s: &str) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        Ok(Self)
    }

    fn display(&self) -> lettre::message::header::HeaderValue {
        lettre::message::header::HeaderValue::new(
            Self::name(),
            "List-Unsubscribe=One-Click".to_owned(),
        )
    }
}

/// Isolated SMTP transport for news/blog digests so marketing reputation never affects
/// transactional receipts (54-FZ) or login codes. Falls back to primary SMTP_* when
/// NEWSLETTER_SMTP_* is not configured.
pub(crate) fn newsletter_transport(
    origin: &Url,
    sender_display_name: Option<&str>,
    reply_to_override: Option<&str>,
) -> anyhow::Result<(AsyncSmtpTransport<Tokio1Executor>, Mailbox, Option<Mailbox>)> {
    let local = origin.scheme() == "http";
    let env_or = |primary: &str, fallback: &str| {
        std::env::var(primary)
            .ok()
            .filter(|v| !v.trim().is_empty())
            .or_else(|| std::env::var(fallback).ok().filter(|v| !v.trim().is_empty()))
    };
    let host = env_or("NEWSLETTER_SMTP_HOST", "SMTP_HOST")
        .or_else(|| local.then(|| "127.0.0.1".into()))
        .context("SMTP_HOST не настроен")?;
    let port = env_or("NEWSLETTER_SMTP_PORT", "SMTP_PORT")
        .map(|number| number.parse())
        .transpose()?
        .unwrap_or(if local { 1025 } else { 587 });
    let mode = env_or("NEWSLETTER_SMTP_TLS", "SMTP_TLS").unwrap_or_else(|| {
        if local {
            "local".into()
        } else {
            "starttls".into()
        }
    });
    let mut transport = match mode.as_str() {
        "local" => {
            ensure!(
                local && matches!(host.as_str(), "localhost" | "127.0.0.1" | "::1" | "mailpit"),
                "SMTP без TLS доступен только в локальной разработке"
            );
            AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(&host)
        }
        "starttls" => AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(&host)?,
        "tls" => AsyncSmtpTransport::<Tokio1Executor>::relay(&host)?,
        _ => anyhow::bail!("NEWSLETTER_SMTP_TLS: допустимо starttls, tls или local"),
    }
    .port(port)
    .timeout(Some(Duration::from_secs(10)));
    if let Some(user) = env_or("NEWSLETTER_SMTP_USERNAME", "SMTP_USERNAME") {
        let pass = env_or("NEWSLETTER_SMTP_PASSWORD", "SMTP_PASSWORD")
            .context("SMTP_PASSWORD не настроен")?;
        transport = transport.credentials(Credentials::new(user, pass));
    }
    let mut sender = env_or("NEWSLETTER_FROM", "SMTP_FROM")
        .or_else(|| local.then(|| "Мир OpenCart · Дайджест <digest@miropencart.local>".into()))
        .context("NEWSLETTER_FROM / SMTP_FROM не настроен")?
        .parse::<Mailbox>()?;
    if let Some(name) = sender_display_name.map(str::trim).filter(|n| !n.is_empty()) {
        sender.name = Some(name.to_owned());
    }
    let reply_to = reply_to_override
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
        .or_else(|| env_or("NEWSLETTER_REPLY_TO", "SMTP_REPLY_TO"))
        .map(|value| value.parse::<Mailbox>())
        .transpose()?;
    Ok((transport.build(), sender, reply_to))
}

pub(crate) fn escape_mail_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 16);
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

pub async fn send_newsletter_confirm(
    origin: &Url,
    email: &str,
    confirm_token: uuid::Uuid,
    unsubscribe_token: uuid::Uuid,
    sender_name: &str,
    reply_to_override: &str,
) -> anyhow::Result<()> {
    let (transport, sender, reply_to) =
        newsletter_transport(origin, Some(sender_name), Some(reply_to_override))?;
    let confirm_url = origin.join(&format!("/newsletter/confirm/{confirm_token}"))?;
    let unsub_url = origin.join(&format!("/unsubscribe/newsletter/{unsubscribe_token}"))?;
    let host = origin.host_str().context("Нет домена отправителя")?;
    let plain = format!(
        "Подтвердите подписку на новости и дайджест «Мир OpenCart».\r\n\r\n\
         Мы присылаем 1 письмо в неделю с главными статьями блога по OpenCart/e-commerce и важными новостями площадки.\r\n\
         Никакого спама — отписаться именно от новостей можно в 1 клик в любом письме.\r\n\r\n\
         Подтвердить подписку: {confirm_url}\r\n\r\n\
         Если вы не оформляли подписку, просто проигнорируйте это письмо или отмените её: {unsub_url}"
    );
    let html = format!(
        "<!doctype html><html lang=\"ru\"><body style=\"margin:0;padding:24px;background:#F6F7F9;font-family:system-ui,-apple-system,Segoe UI,Roboto,sans-serif;color:#111827\">\
         <div style=\"max-width:560px;margin:0 auto;background:#FFFFFF;border:1px solid #E5E7EB;border-radius:14px;padding:28px\">\
         <p style=\"margin:0 0 8px;font-size:12px;font-weight:700;letter-spacing:.04em;text-transform:uppercase;color:#1D4ED8\">Мир OpenCart · Подписка</p>\
         <h1 style=\"margin:0 0 12px;font-size:22px;line-height:1.3\">Подтвердите e-mail для дайджеста</h1>\
         <p style=\"margin:0 0 18px;font-size:15px;line-height:1.6;color:#374151\">Раз в неделю присылаем свежие статьи блога об OpenCart и e-commerce, а также важные новости площадки. Отписаться именно от новостей можно в один клик — чеки и сервисные письма это не затронет.</p>\
         <p style=\"margin:0 0 20px\"><a href=\"{}\" style=\"display:inline-block;padding:12px 22px;background:#1D4ED8;color:#FFFFFF;text-decoration:none;border-radius:10px;font-weight:600;font-size:15px\">Подтвердить подписку</a></p>\
         <p style=\"margin:0;font-size:12px;line-height:1.5;color:#6B7280\">Ссылка действует 72 часа. Если вы не запрашивали подписку, просто проигнорируйте письмо или <a href=\"{}\" style=\"color:#4B5563\">отмените её в 1 клик</a>.</p>\
         </div></body></html>",
        escape_mail_html(confirm_url.as_str()),
        escape_mail_html(unsub_url.as_str()),
    );
    let mut builder = Message::builder()
        .from(sender)
        .to(email.parse()?)
        .subject("Подтвердите подписку на новости и блог · Мир OpenCart")
        .message_id(Some(format!("<nl-confirm-{confirm_token}@{host}>")))
        .header(ListUnsubscribe(format!("<{unsub_url}>")))
        .header(ListUnsubscribePost);
    if let Some(reply) = reply_to {
        builder = builder.reply_to(reply);
    }
    transport
        .send(builder.multipart(MultiPart::alternative_plain_html(plain, html))?)
        .await?;
    Ok(())
}

pub async fn send_newsletter_issue_email(
    origin: &Url,
    email: &str,
    subject: &str,
    plain: String,
    html: String,
    issue_id: uuid::Uuid,
    unsubscribe_token: uuid::Uuid,
    sender_name: &str,
    reply_to_override: &str,
) -> anyhow::Result<()> {
    let (transport, sender, reply_to) =
        newsletter_transport(origin, Some(sender_name), Some(reply_to_override))?;
    let unsub_url = origin.join(&format!("/unsubscribe/newsletter/{unsubscribe_token}"))?;
    let host = origin.host_str().context("Нет домена отправителя")?;
    let mut builder = Message::builder()
        .from(sender)
        .to(email.parse()?)
        .subject(subject)
        .message_id(Some(format!(
            "<nl-{issue_id}-{}@{host}>",
            uuid::Uuid::new_v4()
        )))
        .header(ListUnsubscribe(format!("<{unsub_url}>")))
        .header(ListUnsubscribePost);
    if let Some(reply) = reply_to {
        builder = builder.reply_to(reply);
    }
    transport
        .send(builder.multipart(MultiPart::alternative_plain_html(plain, html))?)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn newsletter_headers_implement_rfc8058_one_click() {
        use lettre::message::header::Header;
        let u = ListUnsubscribe("<https://miropencart.ru/unsubscribe/newsletter/test>".into());
        assert_eq!(ListUnsubscribe::name().to_string(), "List-Unsubscribe");
        let mut headers = lettre::message::header::Headers::new();
        headers.set(u);
        headers.set(ListUnsubscribePost);
        assert!(headers.get_raw("List-Unsubscribe").unwrap_or_default().contains("/unsubscribe/newsletter/test"));
        assert_eq!(ListUnsubscribePost::name().to_string(), "List-Unsubscribe-Post");
        assert_eq!(
            headers.get_raw("List-Unsubscribe-Post").unwrap_or_default(),
            "List-Unsubscribe=One-Click"
        );
    }

    #[test]
    fn account_actions_have_mime_and_standard_headers() {
        let origin = Url::parse("https://miropencart.ru").unwrap();
        for action in [AccountAction::Register, AccountAction::Reset, AccountAction::AddAddress,
            AccountAction::SignIn, AccountAction::ConnectProvider] {
            let message = account_message(&origin, "account@miropencart.ru".parse().unwrap(),
                Some("support@miropencart.ru".parse().unwrap()), "test@example.org".parse().unwrap(), action, "test", "ru").unwrap();
            let formatted = String::from_utf8(message.formatted()).unwrap();
            for expected in ["multipart/alternative", "text/plain", "text/html", "Message-ID:", "@miropencart.ru>", "Reply-To:", "Date:"] {
                assert!(formatted.contains(expected), "{expected}");
            }
        }
    }
}

pub async fn send_monitor(origin:&Url,email:&str,id:uuid::Uuid,subject:&str,body:String)->anyhow::Result<()>{
    let (transport,sender,_)=transport(origin)?;
    let message=Message::builder().from(sender).to(email.parse()?).subject(subject)
        .message_id(Some(format!("<{id}@{}>",origin.host_str().context("SMTP origin")?))).body(body)?;
    transport.send(message).await?;
    Ok(())
}

pub async fn send_admin_access(origin:&Url,email:&str,link:&Url,invite:bool)->anyhow::Result<()>{
    let (transport,sender,reply)=transport(origin)?;
    let (subject,valid)=if invite {("Приглашение в админку","24 часа")}else{("Восстановление доступа в админку","15 минут")};
    let mut msg=Message::builder().from(sender).to(email.parse()?).subject(format!("{subject} · Мир OpenCart"))
        .message_id(Some(format!("<{}@{}>",uuid::Uuid::now_v7(),origin.host_str().unwrap_or("miropencart.ru"))));
    if let Some(reply)=reply{msg=msg.reply_to(reply)}
    let body=format!("{subject} Мир OpenCart. Владелец площадки выдал вам одноразовую ссылку. Откройте её и задайте пароль.\r\n\r\n{link}\r\n\r\nСсылка действует {valid}. Если вы не ожидали это письмо, обратитесь к владельцу площадки.");
    transport.send(msg.body(body)?).await?;
    Ok(())
}

pub async fn send_plain_notice(
    origin: &Url,
    address: &str,
    subject: &str,
    body_text: &str,
    target_path: &str,
) -> anyhow::Result<()> {
    ensure!(
        target_path.starts_with('/') && !target_path.starts_with("//") && !target_path.contains('\r') && !target_path.contains('\n'),
        "Invalid notice path"
    );
    let (transport, sender, reply_to) = transport(origin)?;
    let link = origin.join(target_path)?;
    let clean_subject: String = subject.chars().filter(|c| *c != '\r' && *c != '\n').take(160).collect();
    let mut message = Message::builder()
        .from(sender)
        .to(address.parse()?)
        .subject(format!("{clean_subject} · Мир OpenCart"))
        .message_id(Some(format!(
            "<{}@{}>",
            uuid::Uuid::new_v4(),
            origin.host_str().context("Нет домена отправителя")?
        )));
    if let Some(reply) = reply_to {
        message = message.reply_to(reply);
    }
    transport
        .send(message.body(format!("{body_text}\r\n\r\n{link}"))?)
        .await?;
    Ok(())
}

pub async fn send_staff_notice(origin: &Url, address: &str, title: &str, target: &str) -> anyhow::Result<()> {
    ensure!(target.starts_with("/admin/") && !target.starts_with("//"), "Invalid staff notice path");
    let (transport, sender, reply_to) = transport(origin)?;
    let link = origin.join(target)?;
    let mut message = Message::builder()
        .from(sender)
        .to(address.parse()?)
        .subject("Уведомление админки · Мир OpenCart")
        .message_id(Some(format!("<{}@{}>", uuid::Uuid::new_v4(), origin.host_str().context("Нет домена отправителя")?)));
    if let Some(reply) = reply_to {
        message = message.reply_to(reply);
    }
    transport.send(message.body(format!("{title}\r\n\r\n{link}"))?).await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn send_dm_notification(
    origin: &Url,
    email: &str,
    lang: &str,
    module_title: &str,
    sender_name: &str,
    excerpt: &str,
    target_path: &str,
    conversation_id: uuid::Uuid,
    direct_message_id: uuid::Uuid,
    reply_to_address: Option<&str>,
) -> anyhow::Result<()> {
    ensure!(target_path.starts_with('/') && !target_path.starts_with("//"), "Invalid DM target path");
    let (transport, mut sender, default_reply) = transport(origin)?;
    sender.name = Some(format!("{sender_name} (Мир OpenCart)"));
    let host = origin.host_str().context("Нет домена отправителя")?;
    let link = origin.join(&miropencart_templates::locale::path(lang, target_path))?;

    let reply_box = match reply_to_address {
        Some(addr) => Some(Mailbox::new(Some("Ответить в диалог Мир OpenCart".into()), addr.parse()?)),
        None => default_reply,
    };
    let can_reply_by_email = reply_to_address.is_some();

    let tr = |text| miropencart_templates::locale::translate(lang, text);
    let subject = format!(
        "{}: «{}» — {} · Мир OpenCart",
        tr("Новое сообщение в ЛС"),
        module_title,
        sender_name
    );
    let reply_hint_plain = if can_reply_by_email {
        tr("Вы можете ответить прямо на это письмо — ваш ответ сразу появится в личной переписке на сайте.")
    } else {
        tr("Ответить можно в переписке на сайте по ссылке ниже.")
    };
    let open_label = tr("Открыть переписку на сайте");
    let plain = format!(
        "{sender_name} написал(а) в переписке по модулю «{module_title}»:\r\n\r\n{excerpt}\r\n\r\n{reply_hint_plain}\r\n\r\n{open_label}: {link}"
    );

    let esc = |s: &str| {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
    };
    let href = esc(link.as_str());
    let html_excerpt = esc(excerpt).replace('\n', "<br>");
    let html = format!(
        "<!doctype html><html lang=\"{lang}\"><body style=\"font-family:system-ui,-apple-system,sans-serif;color:#121212;line-height:1.5\">\
         <p style=\"margin:0 0 12px\"><strong>{}</strong> написал(а) по модулю <strong>«{}»</strong>:</p>\
         <blockquote style=\"margin:0 0 16px;padding:12px 14px;border-left:3px solid #1D4ED8;background:#F6F8FC;border-radius:6px\">{}</blockquote>\
         <p style=\"margin:0 0 12px;font-size:13px;color:#374151\">{}</p>\
         <p style=\"margin:0\"><a href=\"{href}\" style=\"display:inline-block;padding:10px 16px;background:#1D4ED8;color:#fff;text-decoration:none;border-radius:8px;font-weight:600\">{}</a></p>\
         </body></html>",
        esc(sender_name),
        esc(module_title),
        html_excerpt,
        esc(reply_hint_plain),
        esc(open_label),
    );

    let mut message = Message::builder()
        .from(sender)
        .to(email.parse()?)
        .subject(subject)
        .message_id(Some(format!("<dm-{direct_message_id}@{host}>")))
        .references(format!("<dm-thread-{conversation_id}@{host}>"))
        .in_reply_to(format!("<dm-thread-{conversation_id}@{host}>"));
    if let Some(reply) = reply_box {
        message = message.reply_to(reply);
    }
    transport
        .send(message.multipart(MultiPart::alternative_plain_html(plain, html))?)
        .await?;
    Ok(())
}

/// SMTP retries keep the delivery id. A timeout after acceptance by the server
/// cannot guarantee exactly-once delivery, even with a stable Message-ID.
pub async fn send_demand_notice(
    origin: &Url,
    address: &str,
    delivery_id: uuid::Uuid,
    topic: &str,
    title: &str,
    slug: &str,
    unsubscribe_path: &str,
    lang: &str,
) -> anyhow::Result<()> {
    let tr = |text: &str| miropencart_templates::locale::translate(lang, text).to_owned();
    let address = email_address(address).context("Invalid demand recipient")?;
    let (transport, sender, reply_to) = transport(origin)?;
    let link = origin.join(&format!("/module/{slug}"))?;
    let unsubscribe = origin.join(unsubscribe_path)?;
    ensure!(link.origin() == origin.origin() && unsubscribe.origin() == origin.origin());
    let mut message = Message::builder()
        .from(sender)
        .to(address.parse()?)
        .subject(format!(
            "{} «{}» · Мир OpenCart",
            tr("Появился модуль по теме"),
            tr(topic)
        ))
        .message_id(Some(format!(
            "<demand-{delivery_id}@{}>",
            origin.host_str().context("Нет домена отправителя")?
        )))
        .header(ListUnsubscribe(format!("<{unsubscribe}>")))
        .header(ListUnsubscribePost);
    if let Some(reply) = reply_to {
        message = message.reply_to(reply);
    }
    let title: String = title
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(200)
        .collect();
    let body = format!(
        "{} «{title}».\r\n{link}\r\n\r\n{}\r\n{} {unsubscribe}",
        tr("В каталоге появился модуль"),
        tr(
            "Вы просили сообщить о появлении решения один раз. Новых писем по этой заявке не будет."
        ),
        tr("Управление заявкой")
    );
    transport.send(message.body(body)?).await?;
    Ok(())
}

pub async fn send_first50(origin: &Url, email: &str, body: &str) -> anyhow::Result<()> {
    let link=origin.join("/seller/modules")?;
    let (transport,sender,reply)=transport(origin)?;
    let mut msg=Message::builder().from(sender).to(email.parse()?).subject("Первые 50 авторов · Мир OpenCart");
    if let Some(mailbox)=reply { msg=msg.reply_to(mailbox); }
    transport.send(msg.body(format!("{body}\r\n\r\n{link}"))?).await?;
    Ok(())
}
