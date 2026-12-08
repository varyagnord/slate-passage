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
    };
    sender.name.get_or_insert_with(|| "Мир OpenCart".into());
    let mut url = origin.join(&miropencart_templates::locale::path(lang, "/auth/email"))?;
    url.query_pairs_mut().append_pair("token", token);
    let (subject,button,description) = (tr(subject),tr(button),tr(description));
    let note = tr("Ссылка действует 30 минут. Если вы ничего не запрашивали, просто проигнорируйте письмо.");
    let plain = format!("{description}\n\n{button}\n{url}\n\n{note}");
    let href = url.as_str().replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;").replace('>', "&gt;");
    let escape = |label: &str| label.replace('&',"&amp;").replace('<',"&lt;").replace('>',"&gt;");
    let description = escape(description);
    let button = escape(button);
    let note = escape(note);
    let html = format!("<!doctype html><html lang=\"{lang}\"><body><p>{description}</p><p><a href=\"{href}\">{button}</a></p><p>{note}</p></body></html>");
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

fn transport(origin: &Url) -> anyhow::Result<(AsyncSmtpTransport<Tokio1Executor>, Mailbox, Option<Mailbox>)> {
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn account_actions_have_mime_and_standard_headers() {
        let origin = Url::parse("https://miropencart.ru").unwrap();
        for action in [AccountAction::Register, AccountAction::Reset, AccountAction::AddAddress] {
            let message = account_message(&origin, "account@miropencart.ru".parse().unwrap(),
                Some("support@miropencart.ru".parse().unwrap()), "test@example.org".parse().unwrap(), action, "test", "ru").unwrap();
            let formatted = String::from_utf8(message.formatted()).unwrap();
            for expected in ["multipart/alternative", "text/plain", "text/html", "Message-ID:", "@miropencart.ru>", "Reply-To:", "Date:"] {
                assert!(formatted.contains(expected), "{expected}");
            }
        }
    }
}
