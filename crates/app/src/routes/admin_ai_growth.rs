use axum::{
    Form,
    extract::{Extension, Path, Query, State},
    http::{HeaderMap, HeaderValue, header},
    response::{Html, IntoResponse, Redirect, Response},
};
use miropencart_templates::ai_growth::{
    AdminAiGrowthTemplate, AiGrowthExperimentView, AiGrowthProposalView, AiGrowthRunView,
    AiGrowthToolView, AiGrowthWatchlistView,
};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use super::auth::{AdminSession, require_same_origin};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    services::{
        ai_growth::{self, ToolConfigUpdate, ToolKey},
        ai_provider,
    },
    state::AppState,
};

#[derive(Deserialize, Default)]
pub struct DashboardQuery {
    #[serde(default)]
    tab: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    tool: String,
    #[serde(default)]
    notice: String,
}

pub async fn index(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Query(query): Query<DashboardQuery>,
) -> Result<impl IntoResponse, AppError> {
    let tab = match query.tab.as_str() {
        "proposals" | "experiments" | "radar" | "runs" => query.tab.clone(),
        _ => "tools".to_owned(),
    };
    let status_filter = match query.status.as_str() {
        "applied" | "rejected" | "rolled_back" => query.status.clone(),
        _ => "pending".to_owned(),
    };
    let tool_filter_key = ToolKey::parse(&query.tool);
    let tool_filter = tool_filter_key.map(|k| k.as_str().to_owned()).unwrap_or_default();

    let (tools_rows, proposals_rows, experiments_rows, watchlist_rows, runs_rows, ai_stored) =
        tokio::try_join!(
            ai_growth::load_tool_configs(&state),
            ai_growth::list_proposals(&state, tool_filter_key, &status_filter, 40),
            ai_growth::list_experiments(&state, 40),
            ai_growth::list_watchlist(&state, 40),
            ai_growth::list_recent_runs(&state, 30),
            async { ai_provider::stored(&state).await.map_err(AppError::from) }
        )?;

    let ai_ready = ai_stored.is_some_and(|(s, k)| k.is_some() && !s.0.model.is_empty());
    let enabled_tools_count = tools_rows.iter().filter(|t| t.enabled).count();
    let pending_total: i64 = tools_rows.iter().map(|t| t.pending_count).sum();
    let applied_total: i64 = tools_rows.iter().map(|t| t.applied_count).sum();
    let tokens_today_total: i64 = tools_rows.iter().map(|t| t.tokens_used_today).sum();
    let running_experiments_count = experiments_rows
        .iter()
        .filter(|e| e.status == "running")
        .count();

    let cache_snap = state.cache.snapshot();

    let tools = tools_rows
        .into_iter()
        .map(|row| AiGrowthToolView {
            tool_key: row.tool_key,
            display_name: row.display_name,
            enabled: row.enabled,
            auto_apply: row.auto_apply,
            cadence_hours: row.cadence_hours,
            max_items_per_run: row.max_items_per_run,
            daily_budget_tokens: row.daily_budget_tokens,
            min_confidence: row.min_confidence,
            tokens_used_today: row.tokens_used_today,
            pending_count: row.pending_count,
            applied_count: row.applied_count,
            last_run_at: row.last_run_at.unwrap_or_default(),
            next_run_at: row.next_run_at,
            last_status: row.last_status,
            last_summary: row.last_summary,
        })
        .collect();

    let proposals = proposals_rows
        .into_iter()
        .map(|row| {
            let label = ToolKey::parse(&row.tool_key)
                .map_or("ИИ-инструмент", ToolKey::short_label)
                .to_owned();
            AiGrowthProposalView {
                id: row.id.to_string(),
                tool_key: row.tool_key,
                tool_label: label,
                target_type: row.target_type,
                target_path: row.target_path,
                title: row.title,
                summary: row.summary,
                confidence: row.confidence,
                impact_score: row.impact_score,
                status: row.status,
                preview_before: compact_json_preview(&row.before_snapshot.0),
                preview_after: compact_json_preview(&row.payload.0),
                review_note: row.review_note,
                created_at: row.created_at,
            }
        })
        .collect();

    let experiments = experiments_rows
        .into_iter()
        .map(|row| AiGrowthExperimentView {
            id: row.id.to_string(),
            module_slug: row.module_slug,
            module_title: row.module_title,
            lang: row.lang,
            baseline_title: row.baseline_title,
            variant_title: row.variant_title,
            variant_description: row.variant_description,
            baseline_impressions: row.baseline_impressions,
            baseline_ctr: format!("{:.2}", f64::from(row.baseline_ctr_bps) / 100.0),
            variant_impressions: row.variant_impressions,
            variant_ctr: format!("{:.2}", f64::from(row.variant_ctr_bps) / 100.0),
            status: row.status,
            started_at: row.started_at,
            ends_at: row.ends_at,
        })
        .collect();

    let watchlist = watchlist_rows
        .into_iter()
        .map(|row| AiGrowthWatchlistView {
            id: row.id.to_string(),
            niche_slug: row.niche_slug,
            niche_title: row.niche_title,
            competitor_ref: row.competitor_ref,
            builds_label: row.target_builds.join(", "),
            last_competitor_update: row
                .last_competitor_update
                .unwrap_or_else(|| "не указано".to_owned()),
            estimated_monthly_demand: row.estimated_monthly_demand,
            opportunity_score: row.opportunity_score,
            status: row.status,
            notes: row.notes,
        })
        .collect();

    let runs = runs_rows
        .into_iter()
        .map(|row| AiGrowthRunView {
            tool_label: ToolKey::parse(&row.tool_key)
                .map(|tool| tool.short_label().to_owned()).unwrap_or_else(|| row.tool_key.clone()),
            trigger_source: row.trigger_source,
            status: row.status,
            items_scanned: row.items_scanned,
            proposals_created: row.proposals_created,
            auto_applied: row.auto_applied,
            tokens_used: row.tokens_used,
            duration_ms: row.duration_ms,
            summary: row
                .error_message
                .filter(|e| !e.is_empty())
                .unwrap_or(row.summary),
            started_at: row.started_at,
        })
        .collect();

    let notice = match query.notice.as_str() {
        "saved" => "Параметры инструмента сохранены и применены к планировщику.",
        "ran" => "Запуск выполнен. Проверьте новые предложения и журнал запусков.",
        "applied" => "Предложение применено. L1/L2-кэш обновлён, URL поставлен в IndexNow.",
        "rejected" => "Предложение отклонено.",
        "rolled_back" => "Изменения откачены к исходному snapshot, кэш очищен.",
        "experiment_done" => "Эксперимент CTR завершён, витрина и кэш обновлены.",
        "watchlist_saved" => "Ниша добавлена в радар конкурентов.",
        _ => "",
    }
    .to_owned();

    Ok(HtmlTemplate(AdminAiGrowthTemplate {
        lang,
        tab,
        status_filter,
        tool_filter,
        notice,
        ai_ready,
        enabled_tools_count,
        pending_total,
        applied_total,
        running_experiments_count,
        tokens_today_total,
        cache_epoch: cache_snap.ai_growth_epoch,
        cache_hit_rate: format!("{:.1}", cache_snap.hit_rate_percent()),
        tools,
        proposals,
        experiments,
        watchlist,
        runs,
    }))
}

#[derive(Deserialize)]
pub struct ToolConfigForm {
    enabled: Option<String>,
    auto_apply: Option<String>,
    cadence_hours: i32,
    max_items_per_run: i32,
    daily_budget_tokens: i32,
    min_confidence: i16,
}

fn hx_ai_growth_response(target_id: Option<&str>, card_html: &str, banner_text: &str, toast_text: &str) -> Response {
    let escaped_banner = banner_text
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let mut body = format!(
        "<hx-partial hx-target=\"#ai-growth-status\" hx-swap=\"innerHTML\"><div class=\"rounded-xl border border-emerald-200 bg-emerald-50 px-4 py-2.5 text-sm font-medium text-emerald-900\" role=\"status\">{escaped_banner}</div></hx-partial>"
    );
    if let Some(tid) = target_id {
        body.push_str(&format!(
            "<hx-partial hx-target=\"#{tid}\" hx-swap=\"outerHTML\">{card_html}</hx-partial>"
        ));
    }
    let mut resp = Html(body).into_response();
    let trigger_json = json!({
        "miro:toast": { "message": toast_text, "tone": "success" }
    })
    .to_string();
    if let Ok(val) = HeaderValue::from_str(&trigger_json) {
        resp.headers_mut().insert(
            axum::http::header::HeaderName::from_static("hx-trigger"),
            val,
        );
    }
    resp.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

pub async fn save_tool_config(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tool_raw): Path<String>,
    Form(form): Form<ToolConfigForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let tool = ToolKey::parse(&tool_raw).ok_or(AppError::NotFound)?;
    ai_growth::update_tool_config(
        &state,
        tool,
        ToolConfigUpdate {
            enabled: form.enabled.is_some(),
            auto_apply: form.auto_apply.is_some(),
            cadence_hours: form.cadence_hours,
            max_items_per_run: form.max_items_per_run,
            daily_budget_tokens: form.daily_budget_tokens,
            min_confidence: form.min_confidence,
        },
    )
    .await?;
    if headers.contains_key("hx-request") {
        return Ok(hx_ai_growth_response(
            None,
            "",
            &format!("Настройки инструмента «{}» сохранены.", tool.short_label()),
            "Настройки ИИ-инструмента сохранены",
        ));
    }
    Ok(Redirect::to("/admin/ai-growth?tab=tools&notice=saved").into_response())
}

pub async fn trigger_tool(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    headers: HeaderMap,
    Path(tool_raw): Path<String>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let tool = ToolKey::parse(&tool_raw).ok_or(AppError::NotFound)?;
    ai_growth::run_tool(&state, tool, "manual", Some(actor.user_id)).await?;
    if headers.contains_key("hx-request") {
        return Ok(hx_ai_growth_response(
            None,
            "",
            &format!("Инструмент «{}» выполнен. Обновите вкладку предложений при необходимости.", tool.short_label()),
            "Запуск ИИ-инструмента завершён",
        ));
    }
    Ok(Redirect::to(&format!(
        "/admin/ai-growth?tab=proposals&status=pending&tool={}&notice=ran",
        tool.as_str()
    ))
    .into_response())
}

#[derive(Deserialize, Default)]
pub struct ReviewNoteForm {
    #[serde(default)]
    note: String,
}

pub async fn apply_proposal(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Form(form): Form<ReviewNoteForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    ai_growth::apply_proposal(&state, id, Some(actor.user_id), &form.note).await?;
    if headers.contains_key("hx-request") {
        let card = format!(
            "<article id=\"proposal-{id}\" class=\"rounded-xl border border-emerald-200 bg-emerald-50/70 p-4 text-sm text-emerald-900\">Предложение <code>{id}</code> применено. Кэш витрины обновлён, URL отправлен в IndexNow.</article>"
        );
        return Ok(hx_ai_growth_response(
            Some(&format!("proposal-{id}")),
            &card,
            "Предложение применено. L1/L2-кэш обновлён, URL поставлен в IndexNow.",
            "Предложение применено",
        ));
    }
    Ok(Redirect::to("/admin/ai-growth?tab=proposals&status=applied&notice=applied").into_response())
}

pub async fn reject_proposal(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Form(form): Form<ReviewNoteForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    ai_growth::reject_proposal(&state, id, Some(actor.user_id), &form.note).await?;
    if headers.contains_key("hx-request") {
        let card = format!(
            "<article id=\"proposal-{id}\" class=\"rounded-xl border border-slate-200 bg-slate-50 p-4 text-sm text-slate-600\">Предложение <code>{id}</code> отклонено.</article>"
        );
        return Ok(hx_ai_growth_response(
            Some(&format!("proposal-{id}")),
            &card,
            "Предложение отклонено.",
            "Предложение отклонено",
        ));
    }
    Ok(Redirect::to("/admin/ai-growth?tab=proposals&status=pending&notice=rejected").into_response())
}

pub async fn rollback_proposal(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Form(form): Form<ReviewNoteForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    ai_growth::rollback_proposal(&state, id, Some(actor.user_id), &form.note).await?;
    if headers.contains_key("hx-request") {
        let card = format!(
            "<article id=\"proposal-{id}\" class=\"rounded-xl border border-amber-200 bg-amber-50 p-4 text-sm text-amber-950\">Предложение <code>{id}</code> откачено к исходному snapshot.</article>"
        );
        return Ok(hx_ai_growth_response(
            Some(&format!("proposal-{id}")),
            &card,
            "Изменения откачены к исходному snapshot, кэш очищен.",
            "Изменения откачены",
        ));
    }
    Ok(Redirect::to("/admin/ai-growth?tab=proposals&status=rolled_back&notice=rolled_back").into_response())
}

#[derive(Deserialize)]
pub struct ConcludeForm {
    decision: String,
}

pub async fn conclude_experiment(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Form(form): Form<ConcludeForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    ai_growth::conclude_experiment(&state, id, &form.decision).await?;
    if headers.contains_key("hx-request") {
        let card = format!(
            "<article id=\"experiment-{id}\" class=\"rounded-xl border border-emerald-200 bg-emerald-50/70 p-4 text-sm text-emerald-900\">Эксперимент <code>{id}</code> завершён, витрина и кэш обновлены.</article>"
        );
        return Ok(hx_ai_growth_response(
            Some(&format!("experiment-{id}")),
            &card,
            "Эксперимент CTR завершён, витрина и кэш обновлены.",
            "Эксперимент CTR завершён",
        ));
    }
    Ok(Redirect::to("/admin/ai-growth?tab=experiments&notice=experiment_done").into_response())
}

#[derive(Deserialize)]
pub struct WatchlistForm {
    niche_slug: String,
    niche_title: String,
    #[serde(default)]
    competitor_ref: String,
    #[serde(default)]
    target_builds: String,
    #[serde(default)]
    last_competitor_update: String,
    #[serde(default)]
    estimated_monthly_demand: i32,
    #[serde(default)]
    notes: String,
}

pub async fn save_watchlist(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<WatchlistForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let builds: Vec<String> = form
        .target_builds
        .split(',')
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect();
    ai_growth::upsert_watchlist_entry(
        &state,
        &form.niche_slug,
        &form.niche_title,
        &form.competitor_ref,
        &builds,
        Some(&form.last_competitor_update),
        form.estimated_monthly_demand,
        &form.notes,
    )
    .await?;
    if headers.contains_key("hx-request") {
        return Ok(hx_ai_growth_response(
            None,
            "",
            "Ниша добавлена в радар конкурентов.",
            "Ниша добавлена в радар",
        ));
    }
    Ok(Redirect::to("/admin/ai-growth?tab=radar&notice=watchlist_saved").into_response())
}

#[derive(Deserialize)]
pub struct WatchlistStatusForm {
    status: String,
}

pub async fn update_watchlist_status(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Form(form): Form<WatchlistStatusForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    ai_growth::update_watchlist_status(&state, id, &form.status).await?;
    if headers.contains_key("hx-request") {
        return Ok(hx_ai_growth_response(
            None,
            "",
            &format!("Статус ниши обновлён на «{}».", form.status),
            "Статус ниши обновлён",
        ));
    }
    Ok(Redirect::to("/admin/ai-growth?tab=radar&notice=watchlist_saved").into_response())
}

fn compact_json_preview(val: &Value) -> String {
    let pretty = serde_json::to_string_pretty(val).unwrap_or_else(|_| "{}".to_owned());
    let chars: String = pretty.chars().take(650).collect();
    if pretty.chars().count() > 650 {
        format!("{chars}…")
    } else {
        chars
    }
}
