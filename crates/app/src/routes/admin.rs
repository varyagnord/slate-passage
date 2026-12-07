use axum::{
    Form, Json,
    extract::{Extension, Query, State},
    response::{IntoResponse, Redirect},
};
use miropencart_templates::{AdminTemplate, ConsentView};
use serde::Deserialize;

use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    state::AppState,
};

#[derive(Deserialize)]
pub struct DashboardQuery {
    #[serde(default)]
    pub saved: bool,
}

pub async fn dashboard(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Query(query): Query<DashboardQuery>,
) -> Result<impl IntoResponse, AppError> {
    let seller_mode = sqlx::query_scalar(
        "SELECT coalesce(value->>'seller_registration_mode', 'manual_approval')
         FROM site_settings WHERE key = 'marketplace'",
    )
    .fetch_one(&state.db)
    .await?;
    let consent_rows = load_consents(&state)
        .await?
        .into_iter()
        .map(|(document, version, accepted_at)| ConsentView {
            document,
            version,
            accepted_at,
        })
        .collect();
    Ok(HtmlTemplate(AdminTemplate {
        lang,
        seller_mode,
        saved: query.saved,
        consent_rows,
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum SellerMode {
    ManualApproval,
    AutoApprove,
}

#[derive(Deserialize)]
pub struct SellerModeForm {
    mode: SellerMode,
}

pub async fn toggle_seller_mode(
    State(state): State<AppState>,
    Form(form): Form<SellerModeForm>,
) -> Result<Redirect, AppError> {
    let mode = match form.mode {
        SellerMode::ManualApproval => "manual_approval",
        SellerMode::AutoApprove => "auto_approve",
    };
    sqlx::query(
        "UPDATE site_settings
         SET value = jsonb_set(value, '{seller_registration_mode}', to_jsonb($1::text)), updated_at = now()
         WHERE key = 'marketplace'",
    )
    .bind(mode)
    .execute(&state.db)
    .await?;
    Ok(Redirect::to("/admin?saved=true"))
}

pub async fn consents_journal(
    State(state): State<AppState>,
) -> Result<impl IntoResponse, AppError> {
    Ok(Json(load_consents(&state).await?))
}

async fn load_consents(state: &AppState) -> sqlx::Result<Vec<(String, String, String)>> {
    sqlx::query_as(
        "SELECT doc_type, doc_version, accepted_at::text FROM user_consents
         ORDER BY accepted_at DESC LIMIT 100",
    )
    .fetch_all(&state.db)
    .await
}
