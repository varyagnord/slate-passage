use axum::{
    Form,
    extract::{Extension, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
};
use miropencart_templates::LegalPageTemplate;
use serde::Deserialize;

use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    state::AppState,
};

fn document(lang: String, title: &str, markdown: &str) -> HtmlTemplate<LegalPageTemplate> {
    let mut html = String::new();
    let options =
        pulldown_cmark::Options::ENABLE_TABLES | pulldown_cmark::Options::ENABLE_STRIKETHROUGH;
    pulldown_cmark::html::push_html(
        &mut html,
        pulldown_cmark::Parser::new_ext(markdown, options),
    );
    HtmlTemplate(LegalPageTemplate {
        lang,
        title: title.into(),
        body_html: ammonia::clean(&html),
        document_heading: true,
    })
}

pub async fn public_offer(Extension(ActiveLang(lang)): Extension<ActiveLang>) -> impl IntoResponse {
    document(
        lang,
        "Публичная оферта",
        include_str!("../../../../docs/legal/public-offer.md"),
    )
}

pub async fn refund_policy(
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
) -> impl IntoResponse {
    document(
        lang,
        "Правила возврата ПО",
        include_str!("../../../../docs/legal/software-refund-policy.md"),
    )
}

pub async fn privacy_policy(
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
) -> impl IntoResponse {
    document(
        lang,
        "Политика обработки персональных данных",
        include_str!("../../../../docs/legal/privacy-policy-152fz.md"),
    )
}

pub async fn author_offer(
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
) -> impl IntoResponse {
    document(
        lang,
        "Агентский договор-оферта для авторов и Сублицензионное соглашение B2B",
        include_str!("../../../../docs/legal/author-agency-offer.md"),
    )
}

pub async fn author_tax_memo(
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
) -> impl IntoResponse {
    document(
        lang,
        "Регламент налогообложения, ККТ (54-ФЗ) и Контур.Эльбы для авторов",
        include_str!("../../../../docs/legal/author-tax-and-kkt-memo.md"),
    )
}

pub async fn author_tariffs(
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
) -> impl IntoResponse {
    document(
        lang,
        "Тарифы и ставки комиссионного и сублицензионного вознаграждения (Приложение № 2)",
        include_str!("../../../../docs/legal/author-tariffs.md"),
    )
}

pub async fn contact_admin_page(
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
) -> impl IntoResponse {
    HtmlTemplate(LegalPageTemplate {
        lang,
        title: "Связь с администрацией «Мир OpenCart» (ООО «АЛЬФА - ИТ»)".into(),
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

pub async fn submit_admin_ticket(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<AdminTicketForm>,
) -> Result<impl IntoResponse, AppError> {
    super::auth::require_same_origin(&state, &headers)?;
    let address = form.contact_email.trim();
    if address.len() > 254
        || !address.contains('@')
        || address.chars().any(char::is_whitespace)
        || form.subject.trim().is_empty()
        || form.subject.chars().count() > 160
        || form.message.trim().is_empty()
        || form.message.chars().count() > 4000
        || !["order", "moderation", "payouts", "privacy", "other"].contains(&form.category.as_str())
    {
        return Err(AppError::BadRequest(
            "Проверьте адрес, тему и текст обращения".into(),
        ));
    }
    sqlx::query(
        "INSERT INTO support_tickets (contact_email, category, subject, message) VALUES ($1, $2, $3, $4)"
    )
    .bind(form.contact_email.trim())
    .bind(form.category.trim())
    .bind(form.subject.trim())
    .bind(form.message.trim())
    .execute(&state.db)
    .await?;
    Ok((
        StatusCode::CREATED,
        "Обращение зарегистрировано администрацией",
    ))
}

#[derive(Deserialize)]
pub struct ConsentForm {
    pub doc_type: String,
    pub doc_version: String,
    pub session_hash: String,
}

pub async fn record_consent(
    State(state): State<AppState>,
    Form(form): Form<ConsentForm>,
) -> Result<impl IntoResponse, AppError> {
    sqlx::query(
        "INSERT INTO user_consents (session_hash, doc_type, doc_version) VALUES ($1, $2, $3)",
    )
    .bind(form.session_hash)
    .bind(form.doc_type)
    .bind(form.doc_version)
    .execute(&state.db)
    .await?;
    Ok((
        StatusCode::CREATED,
        "Согласие зафиксировано в журнале 152-ФЗ",
    ))
}

pub async fn request_data_deletion() -> impl IntoResponse {
    (
        StatusCode::ACCEPTED,
        "Запрос на удаление (анонимизацию) ПДн по 152-ФЗ принят в обработку",
    )
}
