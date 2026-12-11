use std::{sync::LazyLock, time::Duration};

use axum::{Json, extract::State, response::IntoResponse};
use miropencart_templates::Kopecks;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Semaphore;

use super::{catalog::CatalogQuery, search};
use crate::{
    error::AppError,
    services::{catalog_ai, site_flags},
    state::AppState,
};

static REQUESTS: LazyLock<Semaphore> = LazyLock::new(|| Semaphore::new(8));

#[derive(Deserialize)]
pub struct Dialog {
    version: String,
    request: Command,
    session: Session,
    #[serde(default)]
    state: Conversation,
}

#[derive(Deserialize)]
struct Command {
    #[serde(default)]
    command: String,
    #[serde(default)]
    payload: Option<Memory>,
}

#[derive(Deserialize)]
struct Session {
    new: bool,
}

#[derive(Default, Deserialize)]
struct Conversation {
    #[serde(default)]
    session: Memory,
}

#[derive(Default, Deserialize)]
struct Memory {
    #[serde(default)]
    module: String,
}

struct Reply {
    text: String,
    buttons: Vec<Value>,
    module: String,
}

impl Reply {
    fn say(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            buttons: Vec::new(),
            module: String::new(),
        }
    }

    fn result(self) -> Value {
        let text: String = self.text.chars().take(1000).collect();
        json!({"version":"1.0","response":{"text":text,"buttons":self.buttons,"end_session":false},
            "session_state":{"module":self.module}})
    }

    fn link(&mut self, label: &str, url: url::Url) {
        self.buttons
            .push(json!({"title":label,"url":url,"hide":true}));
    }
}

pub async fn talk(
    State(state): State<AppState>,
    Json(dialog): Json<Dialog>,
) -> Result<impl IntoResponse, AppError> {
    if dialog.version != "1.0" {
        return Err(AppError::BadRequest(
            "Версия протокола не поддерживается.".into(),
        ));
    }
    let reply = if let Ok(_permit) = REQUESTS.try_acquire() {
        match tokio::time::timeout(Duration::from_secs(1), answer(&state, dialog)).await {
            Ok(Ok(reply)) => reply,
            Ok(Err(AppError::NotFound)) => return Err(AppError::NotFound),
            Ok(Err(_)) | Err(_) => {
                Reply::say("Сейчас каталог отвечает медленнее обычного. Попробуйте ещё раз.")
            }
        }
    } else {
        Reply::say("Сейчас много вопросов. Попробуйте ещё раз через минуту.")
    };
    Ok((
        [("cache-control", "no-store"), ("x-robots-tag", "noindex")],
        Json(reply.result()),
    ))
}

#[derive(sqlx::FromRow)]
struct Module {
    id: uuid::Uuid,
    slug: String,
    title: String,
    short_summary: String,
    price: i64,
    is_free: bool,
    builds: Vec<String>,
    php: Vec<String>,
}

fn subject(command: &str) -> String {
    command
        .split_whitespace()
        .filter(|word| {
            !matches!(
                *word,
                "сравни"
                    | "сравнить"
                    | "найди"
                    | "покажи"
                    | "подбери"
                    | "выбери"
                    | "сколько"
                    | "стоит"
                    | "цена"
                    | "какая"
                    | "какой"
                    | "какие"
                    | "сейчас"
                    | "текущая"
                    | "пожалуйста"
                    | "совместимость"
                    | "установить"
                    | "как"
                    | "где"
                    | "настроить"
                    | "есть"
                    | "ли"
                    | "он"
                    | "поддерживает"
                    | "версию"
                    | "модуль"
                    | "модули"
                    | "этот"
                    | "этого"
            )
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn compact(value: &str, max: usize) -> String {
    if value.chars().count() <= max {
        return value.to_owned();
    }
    let prefix: String = value.chars().take(max).collect();
    format!(
        "{}…",
        prefix
            .rsplit_once(' ')
            .map_or(prefix.as_str(), |(initial, _)| initial)
    )
}

fn card(state: &AppState, module: &Module) -> Result<url::Url, AppError> {
    state
        .config
        .primary_origin
        .join(&format!("/module/{}", module.slug))
        .map_err(|error| AppError::Internal(error.into()))
}

async fn answer(state: &AppState, dialog: Dialog) -> Result<Reply, AppError> {
    let (_, layout) = super::presentation::load(state).await?;
    if !site_flags::enabled(&state.db, "yandex_alice").await?
        || !layout.page("catalog")
        || !layout.page("module")
    {
        return Err(AppError::NotFound);
    }
    let command = dialog
        .request
        .command
        .to_lowercase()
        .chars()
        .take(240)
        .collect::<String>();
    let command = command.trim().trim_end_matches(['?', '.', '!']);
    let selected = dialog
        .request
        .payload
        .as_ref()
        .map(|payload| payload.module.as_str())
        .unwrap_or_default();
    if (command.is_empty() && selected.is_empty()) || matches!(command, "помощь" | "что ты умеешь")
    {
        return Ok(Reply::say(if dialog.session.new {
            "Я помогу подобрать модуль для OpenCart, сравнить варианты и найти инструкцию. Например, скажите: найди модуль оплаты Т-Банка."
        } else {
            "Назовите модуль или задачу. Можно спросить цену, совместимость или как установить модуль."
        }));
    }
    let compare = command.starts_with("сравни");
    let documentation =
        command.contains("как ") || command.contains("инструкц") || command.contains("вебхук");
    let details = documentation
        || ["цена", "стоит", "php", "совместим", "поддерж", "скачать"]
            .iter()
            .any(|term| command.contains(term));
    let remembered = (!dialog.session.new && details && dialog.state.session.module.len() <= 120)
        .then_some(dialog.state.session.module.as_str())
        .unwrap_or_default();
    let subject = subject(command);
    let mut slugs = Vec::new();
    if !selected.is_empty() && selected.len() <= 120 {
        slugs.push(selected.to_owned());
    } else if details
        && !remembered.is_empty()
        && (subject.is_empty()
            || !catalog_ai::terms(&subject)
                .iter()
                .any(|word| !matches!(*word, "версия" | "сейчас" | "сборки" | "лицензия" | "php")))
    {
        slugs.push(remembered.to_owned());
    } else {
        let subjects: Vec<_> = if compare {
            subject.split(" и ").take(3).collect()
        } else {
            vec![subject.as_str()]
        };
        for subject in subjects {
            let mut query = CatalogQuery::default();
            query.q = Some(subject.to_owned());
            let terms = search::search_terms(&query);
            let limit = if compare && !subject.is_empty() && command.contains(" и ") {
                1
            } else {
                3
            };
            for result in search::module_results(state, "ru", &query, &terms, limit).await? {
                if !slugs.contains(&result.slug) {
                    slugs.push(result.slug);
                }
            }
        }
        if slugs.is_empty() && !remembered.is_empty() {
            slugs.push(remembered.to_owned());
        }
    }
    let modules = sqlx::query_as::<_,Module>(
        "SELECT m.id,m.slug,m.title,m.short_summary,module_public_unit_price(m.id,m.price_kopecks) AS price,m.is_free,
           m.compatible_builds AS builds,m.compatible_php AS php
         FROM unnest($1::text[]) WITH ORDINALITY AS key(slug,pos) JOIN modules m ON key.slug=m.slug
         WHERE m.status='published' AND NOT m.is_demo ORDER BY key.pos LIMIT 3",
    ).bind(&slugs).fetch_all(&state.db).await?;
    let Some(module) = modules.first() else {
        return Ok(Reply::say(
            "Не нашла подходящий модуль. Назовите его точнее или скажите, какую задачу хотите решить.",
        ));
    };
    if modules.len() > 1 && details && !compare {
        let mut reply = Reply::say(format!(
            "Нашла несколько модулей. Назовите тот, который вас интересует. {}",
            modules
                .iter()
                .map(|m| compact(&m.title, 88))
                .collect::<Vec<_>>()
                .join(". ")
        ));
        for m in &modules {
            reply
                .buttons
                .push(json!({"title":compact(&m.title,54),"payload":{"module":m.slug}}));
        }
        return Ok(reply);
    }
    let mut reply = Reply::say("");
    if layout.page("docs")
        && documentation
        && !compare
        && let Some((slug, title, excerpt)) =
            documentation_excerpt(state, module.id, command).await?
    {
        reply.text = format!(
            "{} Точный порядок действий — в разделе «{}».",
            compact(&excerpt, 650),
            compact(&title, 120)
        );
        let url = state
            .config
            .docs_origin
            .join(&format!("/{}/{}", module.slug, slug))
            .map_err(|error| AppError::Internal(error.into()))?;
        reply.link("Открыть инструкцию", url);
    }
    if reply.text.is_empty() {
        let mut lines = Vec::new();
        for m in &modules {
            let price = if m.is_free {
                "бесплатно".into()
            } else {
                Kopecks(m.price).to_string()
            };
            let availability = if m.is_free {
                if super::downloads::available(state, m.id, true, None)
                    .await?
                    .is_empty()
                {
                    " Архив пока недоступен."
                } else {
                    " Можно скачать."
                }
            } else if super::cloud_checkout::accepts_purchase(state, &m.slug).await? {
                " Можно купить."
            } else {
                " Оплата пока закрыта."
            };
            let versions = super::catalog::compact_compatibility(&m.builds, &m.php);
            let compatibility = if versions.is_empty() {
                String::new()
            } else {
                format!(" {}.", versions.join(", "))
            };
            let summary = if compare || modules.len() == 1 {
                format!(" {}", compact(&m.short_summary, 100))
            } else {
                String::new()
            };
            lines.push(format!(
                "{} — {price}.{availability}{compatibility}{summary}",
                compact(&m.title, 85)
            ));
            let label = if modules.len() == 1 {
                "Открыть модуль".into()
            } else {
                compact(&m.title, 54)
            };
            reply.link(&label, card(state, m)?);
        }
        reply.text = lines.join("\n");
        if documentation {
            reply
                .text
                .insert_str(0, "Точного ответа в инструкции не нашла. ");
        }
        if compare && modules.len() == 1 {
            reply
                .text
                .push_str(" Назовите второй модуль для сравнения.");
        }
    }
    if modules.len() == 1 {
        reply.module.clone_from(&module.slug);
    }
    Ok(reply)
}

async fn documentation_excerpt(
    state: &AppState,
    module: uuid::Uuid,
    command: &str,
) -> sqlx::Result<Option<(String, String, String)>> {
    let terms = command
        .replace("установить", "установка")
        .replace("настроить", "настройка");
    let terms = catalog_ai::terms(&terms).join(" OR ");
    sqlx::query_as(
        "SELECT p.slug,p.title,c.body
         FROM module_docs_pages p JOIN module_doc_chunks c ON c.page_id=p.id
         CROSS JOIN websearch_to_tsquery('russian',$2) AS q(terms)
         WHERE p.module_id=$1 AND p.is_published AND c.keywords @@ q.terms
         ORDER BY ts_rank_cd(c.keywords,q.terms) DESC,p.sort_order,c.position,p.id LIMIT 1",
    )
    .bind(module)
    .bind(terms)
    .fetch_optional(&state.db)
    .await
}

pub(super) async fn probe(state: &AppState) -> Result<String, AppError> {
    let dialog = Dialog {
        version: "1.0".into(),
        request: Command { command: "найди эквайринг Т-Банка".into(), payload: None },
        session: Session { new: true },
        state: Conversation::default(),
    };
    Ok(tokio::time::timeout(Duration::from_secs(2), answer(state, dialog))
        .await.map_err(anyhow::Error::from)??.text)
}
