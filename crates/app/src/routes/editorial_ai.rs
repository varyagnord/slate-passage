//! Admin AI Editorial Nominations & MAX Approval Console + WebSocket live updates.

use askama::Template;
use axum::{
    Form,
    extract::{
        Extension, Path, Query, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header},
    response::{Html, IntoResponse, Redirect, Response},
};
use miropencart_templates::editorial_ai::{
    AdminEditorialDraftListPartial, AdminEditorialTemplate, EditorialDraftRowView,
};
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

use super::auth::{AdminSession, require_same_origin};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    services::editorial_ai,
    state::AppState,
};

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct EditorialQuery {
    pub notice: String,
}

#[derive(Deserialize)]
pub struct GenerateDraftForm {
    pub nomination_kind: String,
    #[serde(default)]
    pub period_key: String,
}

#[derive(Deserialize)]
pub struct DecideDraftForm {
    pub action: String, // "publish" | "publish_autopost" | "schedule" | "regenerate" | "delete"
    #[serde(default)]
    pub expected_version: i32,
    #[serde(default)]
    pub instruction: String,
}

fn status_label(status: &str) -> &'static str {
    match status {
        "draft" => "Черновик (ждёт MAX)",
        "scheduled" => "Запланировано",
        "published" => "Опубликовано",
        "deleted" => "Удалено",
        _ => "В работе",
    }
}

async fn fetch_draft_views(state: &AppState) -> Result<Vec<EditorialDraftRowView>, AppError> {
    let rows: Vec<(
        Uuid,
        String,
        String,
        String,
        i32,
        String,
        String,
        bool,
        String,
        String,
        Option<String>,
    )> = sqlx::query_as(
        "SELECT id, nomination_kind, period_key, status, draft_version, title,
                coalesce(excerpt, ''), fact_check_passed, coalesce(decided_via, ''),
                to_char(created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI'),
                to_char(scheduled_publish_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI')
         FROM editorial_ai_drafts
         WHERE status <> 'deleted'
         ORDER BY created_at DESC LIMIT 30",
    )
    .fetch_all(&state.db)
    .await?;

    Ok(rows
        .into_iter()
        .map(
            |(
                id,
                nomination_kind,
                period_key,
                status,
                draft_version,
                title,
                lead,
                fact_check_passed,
                decided_via,
                created_at,
                scheduled_for,
            )| EditorialDraftRowView {
                id: id.to_string(),
                nomination_label: editorial_ai::nomination_label(&nomination_kind),
                nomination_kind,
                period_key,
                status_label: status_label(&status),
                status,
                draft_version,
                title,
                lead,
                fact_check_passed,
                decided_via,
                created_at,
                scheduled_for: scheduled_for.unwrap_or_default(),
            },
        )
        .collect())
}

fn with_vary_hx(mut resp: Response) -> Response {
    resp.headers_mut()
        .insert(header::VARY, HeaderValue::from_static("HX-Request"));
    resp
}

fn render_drafts_fragment_with_toast(drafts: Vec<EditorialDraftRowView>, toast_msg: &str) -> Result<Response, AppError> {
    let rendered = AdminEditorialDraftListPartial { drafts }
        .render()
        .map_err(|err| AppError::Internal(err.into()))?;
    let mut resp = with_vary_hx(Html(rendered).into_response());
    let trig = json!({ "miro:toast": { "message": toast_msg, "tone": "success" } }).to_string();
    if let Ok(val) = HeaderValue::from_str(&trig) {
        resp.headers_mut()
            .insert(HeaderName::from_static("hx-trigger"), val);
    }
    Ok(resp)
}

pub async fn admin_index(
    State(state): State<AppState>,
    Extension(_admin): Extension<AdminSession>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Query(query): Query<EditorialQuery>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let drafts = fetch_draft_views(&state).await?;
    if headers.contains_key("hx-request") {
        let rendered = AdminEditorialDraftListPartial { drafts }
            .render()
            .map_err(|err| AppError::Internal(err.into()))?;
        return Ok(with_vary_hx(Html(rendered).into_response()));
    }
    Ok(with_vary_hx(
        HtmlTemplate(AdminEditorialTemplate {
            lang,
            notice: query.notice,
            drafts,
        })
        .into_response(),
    ))
}

pub async fn admin_generate(
    State(state): State<AppState>,
    Extension(_admin): Extension<AdminSession>,
    headers: HeaderMap,
    Form(form): Form<GenerateDraftForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let kind = form.nomination_kind.trim();
    if !matches!(
        kind,
        "top_sales_weekly"
            | "top_sales_monthly"
            | "breakthrough_nomination"
            | "fresh_releases"
            | "best_author_month"
            | "forum_hot_topic"
    ) {
        return Err(AppError::BadRequest("Неизвестный тип номинации".into()));
    }
    let period = if form.period_key.trim().is_empty() {
        format!(
            "W-{}",
            Uuid::now_v7().to_string().chars().take(8).collect::<String>()
        )
    } else {
        form.period_key.trim().chars().take(32).collect()
    };

    let _draft_id = editorial_ai::generate_nomination_draft(&state, kind, &period)
        .await
        .map_err(|e| AppError::BadRequest(e.to_string()))?;

    if headers.contains_key("hx-request") {
        let drafts = fetch_draft_views(&state).await?;
        return render_drafts_fragment_with_toast(drafts, "ИИ-черновик создан и отправлен в MAX");
    }
    Ok(Redirect::to("/admin/editorial?notice=%D0%A7%D0%B5%D1%80%D0%BD%D0%BE%D0%B2%D0%B8%D0%BA+%D1%81%D0%BE%D0%B7%D0%B4%D0%B0%D0%BD+%D0%B8+%D0%BE%D1%82%D0%BF%D1%80%D0%B0%D0%B2%D0%BB%D0%B5%D0%BD+%D0%B2+MAX").into_response())
}

pub async fn admin_decide(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    Path(draft_id): Path<Uuid>,
    headers: HeaderMap,
    Form(form): Form<DecideDraftForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let msg = match form.action.as_str() {
        "publish" => editorial_ai::approve_and_publish(
            &state,
            draft_id,
            form.expected_version,
            Some(admin.user_id),
            false,
            "admin_web",
        )
        .await
        .map(|t| format!("Опубликовано на сайт: {t}")),
        "publish_autopost" => editorial_ai::approve_and_publish(
            &state,
            draft_id,
            form.expected_version,
            Some(admin.user_id),
            true,
            "admin_web",
        )
        .await
        .map(|t| format!("Опубликовано и отправлено в автопост: {t}")),
        "schedule" => editorial_ai::schedule_next_window(
            &state,
            draft_id,
            form.expected_version,
            Some(admin.user_id),
        )
        .await
        .map(|w| format!("Запланировано на {w}")),
        "regenerate" => {
            let instr = if form.instruction.trim().is_empty() {
                "Перепиши свежим углом подачи, сохраняя точные цифры из БД."
            } else {
                form.instruction.trim()
            };
            editorial_ai::regenerate_draft(&state, draft_id, instr, "admin_web_edit")
                .await
                .map(|t| format!("Перегенерировано: {t}"))
        }
        "delete" => editorial_ai::delete_draft(&state, draft_id, Some(admin.user_id), "admin_web")
            .await
            .map(|_| "Черновик удалён".to_owned()),
        _ => return Err(AppError::BadRequest("Неизвестное действие".into())),
    }
    .map_err(|e| AppError::BadRequest(e.to_string()))?;

    if headers.contains_key("hx-request") {
        let drafts = fetch_draft_views(&state).await?;
        return render_drafts_fragment_with_toast(drafts, &msg);
    }
    Ok(Redirect::to("/admin/editorial").into_response())
}

/// WebSocket stream pushing real-time MAX approval changes straight into open Admin HTMX 4 views.
pub async fn admin_ws(
    State(state): State<AppState>,
    Extension(_admin): Extension<AdminSession>,
    ws: WebSocketUpgrade,
) -> Result<Response, AppError> {
    let Some(permit) = state.chat_hub.acquire_slot() else {
        return Ok(StatusCode::SERVICE_UNAVAILABLE.into_response());
    };
    Ok(ws.on_upgrade(move |socket| serve_editorial_ws(socket, state, permit)))
}

async fn serve_editorial_ws(
    mut socket: WebSocket,
    state: AppState,
    _permit: tokio::sync::OwnedSemaphorePermit,
) {
    let mut rx = state.chat_hub.subscribe_editorial_admin();
    loop {
        tokio::select! {
            Ok(evt) = rx.recv() => {
                if let Ok(text) = serde_json::to_string(&evt)
                    && socket.send(Message::Text(text.into())).await.is_err()
                {
                    break;
                }
            }
            msg = socket.recv() => {
                match msg {
                    Some(Ok(Message::Close(_))) | None => break,
                    _ => {}
                }
            }
        }
    }
}
