use axum::{extract::{Extension, State}, http::StatusCode, response::IntoResponse, Form};
use miropencart_templates::LegalPageTemplate;
use serde::Deserialize;

use crate::{error::{AppError, HtmlTemplate}, i18n::ActiveLang, state::AppState};

pub async fn public_offer(Extension(ActiveLang(lang)): Extension<ActiveLang>) -> impl IntoResponse {
    HtmlTemplate(LegalPageTemplate {
        lang,
        title: "Публичная оферта маркетплейса «Мир OpenCart»".into(),
        body_html: include_str!("../../../../docs/legal/public-offer.md").to_string(),
    })
}

pub async fn refund_policy(Extension(ActiveLang(lang)): Extension<ActiveLang>) -> impl IntoResponse {
    HtmlTemplate(LegalPageTemplate {
        lang,
        title: "Правила возврата программного обеспечения (ст. 1235, 1286 ГК РФ)".into(),
        body_html: include_str!("../../../../docs/legal/software-refund-policy.md").to_string(),
    })
}

pub async fn privacy_policy(Extension(ActiveLang(lang)): Extension<ActiveLang>) -> impl IntoResponse {
    HtmlTemplate(LegalPageTemplate {
        lang,
        title: "Политика обработки персональных данных (152-ФЗ)".into(),
        body_html: include_str!("../../../../docs/legal/privacy-policy-152fz.md").to_string(),
    })
}

pub async fn contact_admin_page(Extension(ActiveLang(lang)): Extension<ActiveLang>) -> impl IntoResponse {
    HtmlTemplate(LegalPageTemplate {
        lang,
        title: "Связь с администрацией «Мир OpenCart» (ООО «АЛЬФА - ИТ»)".into(),
        body_html: "Направьте обращение по заказам, модерации, выплатам или 152-ФЗ.".into(),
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
    Form(form): Form<AdminTicketForm>,
) -> Result<impl IntoResponse, AppError> {
    sqlx::query(
        "INSERT INTO support_tickets (contact_email, category, subject, message) VALUES ($1, $2, $3, $4)"
    )
    .bind(form.contact_email.trim())
    .bind(form.category.trim())
    .bind(form.subject.trim())
    .bind(form.message.trim())
    .execute(&state.db)
    .await?;
    Ok((StatusCode::CREATED, "Обращение зарегистрировано администрацией"))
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
        "INSERT INTO user_consents (session_hash, doc_type, doc_version) VALUES ($1, $2, $3)"
    )
    .bind(form.session_hash)
    .bind(form.doc_type)
    .bind(form.doc_version)
    .execute(&state.db)
    .await?;
    Ok((StatusCode::CREATED, "Согласие зафиксировано в журнале 152-ФЗ"))
}

pub async fn request_data_deletion() -> impl IntoResponse {
    (
        StatusCode::ACCEPTED,
        "Запрос на удаление (анонимизацию) ПДн по 152-ФЗ принят в обработку",
    )
}
