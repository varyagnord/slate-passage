use axum::{
    Form, Json,
    extract::{Extension, Path, Query, State},
    http::HeaderMap,
    response::{Html, IntoResponse, Redirect},
};
use miropencart_templates::SellerEditorTemplate;
use serde::Deserialize;
use uuid::Uuid;
use super::auth::AdminSession;

use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    services::docs_markup,
    state::AppState,
};

#[derive(Deserialize)]
pub struct DocSelection {
    page: Option<String>,
}

async fn docs_path(state: &AppState, headers: &HeaderMap, id: Uuid, admin: bool) -> Result<String, AppError> {
    let actor = if admin { None } else { Some(super::media::seller_id(state, headers).await?) };
    let allowed: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM modules WHERE id=$1 AND ($2::uuid IS NULL OR seller_id=$2))")
            .bind(id)
            .bind(actor)
            .fetch_one(&state.db)
            .await?;
    if !allowed {
        return Err(AppError::NotFound);
    }
    let area = if admin { "admin" } else { "seller" };
    Ok(format!("/{area}/modules/{id}/docs"))
}

pub async fn docs_editor(
    State(state): State<AppState>,
    headers: HeaderMap,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    admin: Option<Extension<AdminSession>>,
    Path(id): Path<Uuid>,
    Query(selection): Query<DocSelection>,
) -> Result<impl IntoResponse, AppError> {
    let path = docs_path(&state, &headers, id, admin.is_some()).await?;
    let collection_fut = async {
        sqlx::query_as::<_, (String, String)>(
            "SELECT slug,title FROM module_docs_pages WHERE module_id=$1 ORDER BY sort_order,slug",
        )
        .bind(id)
        .fetch_all(&state.db)
        .await
        .map_err(AppError::from)
    };
    let page_fut = async {
        if let Some(slug) = selection.page {
            let (title, html, markdown): (String, String, Option<String>) = sqlx::query_as(
                "SELECT title,content_html,content_json->>'markdown' FROM module_docs_pages WHERE module_id=$1 AND slug=$2",
            )
            .bind(id)
            .bind(&slug)
            .fetch_optional(&state.db)
            .await?
            .ok_or(AppError::NotFound)?;
            let is_markdown = markdown.is_some();
            Ok::<_, AppError>((slug, title, markdown.unwrap_or(html), is_markdown))
        } else {
            Ok((String::new(), String::new(), String::new(), true))
        }
    };
    let (collection, (slug, title, source, markdown)) = tokio::try_join!(collection_fut, page_fut)?;
    Ok(super::visitor::no_store(HtmlTemplate(SellerEditorTemplate {
        lang,
        mode: "docs".into(),
        path,
        media_action: if admin.is_some() { "/admin/media/upload" } else { "/seller/media" },
        target_title: "Документация модуля".into(),
        collection, slug, title, source, markdown,
    })))
}

#[derive(Deserialize)]
pub struct SaveDocPageForm {
    pub slug: String,
    pub title: String,
    pub content_html: String,
    #[serde(default)]
    pub format: String,
}

pub(super) fn render_doc(source: &str, format: &str) -> Result<String, AppError> {
    if source.len() > 60000 {
        return Err(AppError::BadRequest("Текст раздела слишком длинный.".into()));
    }
    let source = match format {
        "markdown" => docs_markup::markdown(source),
        "html" | "" => source.to_owned(),
        _ => return Err(AppError::BadRequest("Выберите формат документации.".into())),
    };
    Ok(super::media::clean_editor_html(&source))
}

#[derive(Deserialize)]
pub struct PreviewDocPage {
    content_html: String,
    format: String,
}

pub async fn preview_doc_page(
    State(state): State<AppState>,
    Path(module_id): Path<Uuid>,
    headers: HeaderMap,
    admin: Option<Extension<AdminSession>>,
    Form(form): Form<PreviewDocPage>,
) -> Result<impl IntoResponse, AppError> {
    super::auth::require_same_origin(&state, &headers)?;
    docs_path(&state, &headers, module_id, admin.is_some()).await?;
    Ok(([(axum::http::header::CACHE_CONTROL, "no-store")], Html(render_doc(&form.content_html, &form.format)?)))
}

pub async fn save_doc_page(
    State(state): State<AppState>,
    Path(module_id): Path<Uuid>,
    headers: HeaderMap,
    admin: Option<Extension<AdminSession>>,
    Form(form): Form<SaveDocPageForm>,
) -> Result<impl IntoResponse, AppError> {
    super::auth::require_same_origin(&state, &headers)?;
    let path = docs_path(&state, &headers, module_id, admin.is_some()).await?;
    if form.title.trim().is_empty()
        || form.title.chars().count() > 160
        || form.slug.is_empty()
        || form.slug.len() > 72
        || !form
            .slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(AppError::BadRequest(
            "Проверьте название, адрес и текст раздела".into(),
        ));
    }
    let clean_html = render_doc(&form.content_html,&form.format)?;
    let source = if form.format == "markdown" { serde_json::json!({"markdown": form.content_html}) }
        else { serde_json::json!({}) };
    sqlx::query(
        "INSERT INTO module_docs_pages (module_id, slug, title, content_html, content_json) \
         VALUES ($1, $2, $3, $4, $5) \
         ON CONFLICT (module_id, slug) DO UPDATE \
         SET title = EXCLUDED.title, content_html = EXCLUDED.content_html,
             content_json = (module_docs_pages.content_json - 'markdown') || EXCLUDED.content_json, updated_at = now()",
    )
    .bind(module_id)
    .bind(&form.slug)
    .bind(&form.title)
    .bind(clean_html)
    .bind(source)
    .execute(&state.db)
    .await?;
    state.cache.bump_content();

    Ok(Redirect::to(&format!("{path}?page={}",form.slug)))
}

pub async fn finance_dashboard(State(state): State<AppState>,headers:HeaderMap) -> Result<impl IntoResponse, AppError> {
    let fiscal_fut = async {
        crate::services::elba::load_fiscal_config(&state.db)
            .await
            .map_err(AppError::from)
    };
    let global_bps_fut = async {
        sqlx::query_scalar::<_, i16>(
            "SELECT fee_bps
             FROM live_commission_schedules
             WHERE scope_kind = 'global' AND effective_period @> now()
             ORDER BY scope_priority ASC
             LIMIT 1",
        )
        .fetch_optional(&state.db)
        .await
        .map_err(AppError::from)
    };
    let personal_fut = async {
        if let Some(admin) = super::auth::admin_session(&state, &headers).await? {
            sqlx::query_scalar::<_, Option<i16>>("SELECT staff_fee_bps FROM users WHERE id=$1")
                .bind(admin.user_id)
                .fetch_one(&state.db)
                .await
                .map_err(AppError::from)
        } else {
            Ok(None)
        }
    };
    let (fiscal_cfg, global_bps, personal) =
        tokio::try_join!(fiscal_fut, global_bps_fut, personal_fut)?;
    let fee_bps = i64::from(personal.or(global_bps).unwrap_or(fiscal_cfg.default_agent_fee_bps)).clamp(0, 5000);
    let launch: Option<i16> = if personal.is_none() && let Some(user)=super::customer::current(&state,&headers).await? {
        sqlx::query_scalar("SELECT launch_rate FROM first50_active WHERE seller_id=$1 AND launch_rate IS NOT NULL")
            .bind(user.id).fetch_optional(&state.db).await?
    } else { None };
    let fee_bps = launch.map_or(fee_bps, |r| fee_bps.min(i64::from(r)));
    let commission_percent = (fee_bps as f64) / 100.0;
    let seller_share_percent = ((10_000 - fee_bps) as f64) / 100.0;

    Ok(super::session::no_store(Json(serde_json::json!({
        "commission_bps": fee_bps,
        "commission_percent": commission_percent,
        "seller_share_percent": seller_share_percent,
        "sublicense_extra_bps": if personal.is_some(){0}else{fiscal_cfg.sublicense_extra_fee_bps},
        "vat_b2b_strategy": fiscal_cfg.vat_b2b_strategy,
        "hold_days": state.config.default_hold_days.clamp(0, 365),
        "author_offer_version": crate::services::esignature::VERSION,
        "author_offer_url": "/legal/author-offer",
        "author_tax_memo_url": "/legal/author-tax-memo",
        "program_rules_url": "/legal/first-authors",
        "author_tariffs_url": "/legal/author-tariffs"
    }))))
}
