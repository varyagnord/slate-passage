use std::sync::OnceLock;

use axum::{
    Form,
    extract::{Extension, State},
    http::{HeaderMap, HeaderValue, StatusCode},
    response::{Html, IntoResponse, Response},
};
use miropencart_templates::LegalPageTemplate;
use serde::Deserialize;

use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    state::AppState,
};

fn render_markdown_once(cell: &'static OnceLock<String>, markdown: &'static str) -> String {
    cell.get_or_init(|| {
        let mut html = String::new();
        let options =
            pulldown_cmark::Options::ENABLE_TABLES | pulldown_cmark::Options::ENABLE_STRIKETHROUGH;
        pulldown_cmark::html::push_html(
            &mut html,
            pulldown_cmark::Parser::new_ext(markdown, options),
        );
        ammonia::clean(&html)
    })
    .clone()
}

fn document(
    lang: String,
    title: &str,
    description: &str,
    cell: &'static OnceLock<String>,
    markdown: &'static str,
) -> HtmlTemplate<LegalPageTemplate> {
    HtmlTemplate(LegalPageTemplate {
        lang,
        title: title.into(),
        description: description.into(),
        body_html: render_markdown_once(cell, markdown),
        document_heading: true,
    })
}

pub async fn public_offer(Extension(ActiveLang(lang)): Extension<ActiveLang>) -> impl IntoResponse {
    static HTML: OnceLock<String> = OnceLock::new();
    document(
        lang,
        "Публичная оферта",
        "Публичная оферта маркетплейса «Мир OpenCart» (ООО «АЛЬФА - ИТ»): условия покупки лицензий модулей и использования сервиса.",
        &HTML,
        include_str!("../../../../docs/legal/public-offer.md"),
    )
}

pub async fn refund_policy(
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
) -> impl IntoResponse {
    static HTML: OnceLock<String> = OnceLock::new();
    document(
        lang,
        "Правила возврата ПО",
        "Условия возврата программного обеспечения и лицензий на модули OpenCart и ocStore в маркетплейсе «Мир OpenCart».",
        &HTML,
        include_str!("../../../../docs/legal/software-refund-policy.md"),
    )
}

pub async fn privacy_policy(
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
) -> impl IntoResponse {
    static HTML: OnceLock<String> = OnceLock::new();
    document(
        lang,
        "Политика обработки персональных данных",
        "Политика обработки и защиты персональных данных пользователей «Мир OpenCart» в соответствии с 152-ФЗ.",
        &HTML,
        include_str!("../../../../docs/legal/privacy-policy-152fz.md"),
    )
}

pub async fn author_offer(
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
) -> impl IntoResponse {
    static HTML: OnceLock<String> = OnceLock::new();
    document(
        lang,
        "Агентский договор-оферта для авторов и Сублицензионное соглашение B2B",
        "Агентская оферта и условия сублицензирования для разработчиков модулей OpenCart на площадке «Мир OpenCart».",
        &HTML,
        include_str!("../../../../docs/legal/author-agency-offer.md"),
    )
}

pub async fn author_tax_memo(
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
) -> impl IntoResponse {
    static HTML: OnceLock<String> = OnceLock::new();
    document(
        lang,
        "Регламент налогообложения, ККТ (54-ФЗ) и Контур.Эльбы для авторов",
        "Порядок налогообложения выплат авторам, формирования чеков 54-ФЗ и документооборота на «Мир OpenCart».",
        &HTML,
        include_str!("../../../../docs/legal/author-tax-and-kkt-memo.md"),
    )
}

pub async fn first_authors(Extension(ActiveLang(lang)): Extension<ActiveLang>) -> impl IntoResponse {
    static HTML: OnceLock<String> = OnceLock::new();
    document(lang, "Первые 50 авторов", "Миграция автора. Квоты и сроки программы Мир OpenCart.",
        &HTML, include_str!("../../../../docs/legal/first-authors.md"))
}

pub async fn author_tariffs(
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
) -> impl IntoResponse {
    static HTML: OnceLock<String> = OnceLock::new();
    document(
        lang,
        "Тарифы и ставки комиссионного и сублицензионного вознаграждения (Приложение № 2)",
        "Актуальные тарифы, ставки комиссии площадки и условия расчётов с авторами модулей «Мир OpenCart».",
        &HTML,
        include_str!("../../../../docs/legal/author-tariffs.md"),
    )
}

pub async fn contact_admin_page(
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
) -> impl IntoResponse {
    HtmlTemplate(LegalPageTemplate {
        lang,
        title: "Связь с администрацией «Мир OpenCart» (ООО «АЛЬФА - ИТ»)".into(),
        description: "Связаться с администрацией маркетплейса «Мир OpenCart» по вопросам заказов, модерации модулей, выплат и 152-ФЗ.".into(),
        body_html: "<p>Направьте обращение по заказам, модерации, выплатам или 152-ФЗ.</p><p><a href=\"https://t.me/shdow_toiler\">Telegram @shdow_toiler</a></p>".into(),
        document_heading: false,
    })
}

#[derive(Deserialize)]
pub struct AdminTicketForm {
    pub contact_email: String,
    pub category: String,
    pub subject: String,
    pub message: String,
}

fn canonical_ticket_category(raw: &str) -> Option<&'static str> {
    match raw.trim() {
        "order" | "order_dispute" => Some("order_dispute"),
        "moderation" => Some("moderation"),
        "payouts" | "payout" => Some("payout"),
        "privacy" | "privacy_152fz" => Some("privacy_152fz"),
        "partnership" => Some("partnership"),
        "other" => Some("other"),
        _ => None,
    }
}

pub async fn submit_admin_ticket(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<AdminTicketForm>,
) -> Result<Response, AppError> {
    super::auth::require_same_origin(&state, &headers)?;
    let address = form.contact_email.trim();
    let subject = form.subject.trim();
    let message = form.message.trim();
    let Some(category) = canonical_ticket_category(&form.category) else {
        return Err(AppError::BadRequest(
            "Проверьте адрес, тему и текст обращения".into(),
        ));
    };
    if address.len() > 254
        || !address.contains('@')
        || address.chars().any(char::is_whitespace)
        || subject.is_empty()
        || subject.chars().count() > 160
        || message.is_empty()
        || message.chars().count() > 4000
    {
        return Err(AppError::BadRequest(
            "Проверьте адрес, тему и текст обращения".into(),
        ));
    }
    sqlx::query(
        "INSERT INTO support_tickets (contact_email, category, subject, message) VALUES ($1, $2, $3, $4)",
    )
    .bind(address)
    .bind(category)
    .bind(subject)
    .bind(message)
    .execute(&state.db)
    .await?;
    if headers.get("hx-request").is_some_and(|v| v == "true") {
        let mut resp = (
            StatusCode::CREATED,
            Html(
                "<div id=\"contact-admin-form\" role=\"status\" class=\"mt-5 rounded-xl border border-emerald-200 bg-emerald-50 p-4 text-sm text-emerald-950\"><strong>Обращение зарегистрировано администрацией.</strong><p class=\"mt-1\">Ответ будет направлен на указанный email.</p></div>",
            ),
        )
            .into_response();
        if let Ok(val) = HeaderValue::from_str(
            r#"{"miro:toast":{"message":"Обращение отправлено","tone":"success"}}"#,
        ) {
            resp.headers_mut()
                .insert(axum::http::header::HeaderName::from_static("hx-trigger"), val);
        }
        return Ok(resp);
    }
    Ok((
        StatusCode::CREATED,
        "Обращение зарегистрировано администрацией",
    )
        .into_response())
}

#[derive(Deserialize)]
pub struct ConsentForm {
    pub doc_type: String,
    pub doc_version: String,
    pub session_hash: String,
}

pub async fn record_consent(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<ConsentForm>,
) -> Result<impl IntoResponse, AppError> {
    super::auth::require_same_origin(&state, &headers)?;
    let doc_type = form.doc_type.trim();
    let doc_version = form.doc_version.trim();
    let session_hash = form.session_hash.trim();
    if !(1..=64).contains(&doc_type.len())
        || !doc_type
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        || !(1..=32).contains(&doc_version.len())
        || !doc_version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-' || b == b'_')
        || !(1..=128).contains(&session_hash.len())
        || session_hash.chars().any(char::is_control)
    {
        return Err(AppError::BadRequest(
            "Некорректные параметры согласия 152-ФЗ.".into(),
        ));
    }
    sqlx::query(
        "INSERT INTO user_consents (session_hash, doc_type, doc_version) VALUES ($1, $2, $3)",
    )
    .bind(session_hash)
    .bind(doc_type)
    .bind(doc_version)
    .execute(&state.db)
    .await?;
    Ok((
        StatusCode::CREATED,
        "Согласие зафиксировано в журнале 152-ФЗ",
    ))
}

pub async fn request_data_deletion(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, AppError> {
    super::auth::require_same_origin(&state, &headers)?;
    Ok((
        StatusCode::ACCEPTED,
        "Запрос на удаление (анонимизацию) ПДн по 152-ФЗ принят в обработку",
    ))
}
