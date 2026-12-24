use crate::{
    error::AppError,
    i18n::ActiveLang,
    routes::auth::{self, require_same_origin},
    services::forum_ai::{self, ForumAiConfig},
    state::AppState,
};

use axum::{
    Extension, Form,
    extract::{Path, Query, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode},
    middleware::Next,
    response::{Html, IntoResponse, Redirect, Response},
};
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

use miropencart_templates::forum as view;

fn is_htmx(headers: &HeaderMap) -> bool {
    headers
        .get("hx-request")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v == "true")
}

fn hx_admin_feedback(message: &str) -> Response {
    let escaped = message
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;");
    let mut resp = (
        StatusCode::OK,
        Html(format!(
            r#"<span class="inline-flex items-center rounded-lg border border-emerald-200 bg-emerald-50 px-2.5 py-1 text-xs font-medium text-emerald-800">{escaped}</span>"#
        )),
    )
        .into_response();
    crate::delivery::vary_hx_request(&mut resp);
    if let Ok(val) = HeaderValue::from_str(
        &json!({ "miro:toast": { "message": message, "tone": "success" } }).to_string(),
    ) {
        resp.headers_mut().insert("hx-trigger", val);
    }
    resp
}

#[derive(Clone, Copy)]
pub struct Moderator {
    pub id: Uuid,
    pub platform_admin: bool,
}

pub async fn require_moderation(
    State(state): State<AppState>,
    mut req: Request,
    next: Next,
) -> Result<Response, AppError> {
    if !req.method().is_safe() {
        require_same_origin(&state, req.headers())?;
    }
    if let Some((id, _, _,_)) = auth::admin_viewer(&state, req.headers()).await? {
        req.extensions_mut().insert(Moderator { id, platform_admin: true });
        return Ok(next.run(req).await);
    }
    if let Some(user) = crate::routes::customer::current(&state, req.headers()).await? {
        let ok: bool = sqlx::query_scalar(
            "SELECT coalesce((SELECT allowed FROM user_permission_overrides WHERE user_id=u.id AND permission_code='community.moderate'),
             EXISTS(SELECT 1 FROM role_permissions WHERE role_code=u.role_code AND permission_code='community.moderate'))
             FROM users u WHERE u.id=$1",
        )
        .bind(user.id)
        .fetch_one(&state.db)
        .await?;
        if ok {
            req.extensions_mut().insert(Moderator {
                id: user.id,
                platform_admin: false,
            });
            return Ok(next.run(req).await);
        }
    }
    Ok(if req.method() == axum::http::Method::GET {
        Redirect::to("/admin/login").into_response()
    } else {
        StatusCode::FORBIDDEN.into_response()
    })
}

#[derive(Deserialize, Default)]
pub struct Filter {
    pub topic: Option<Uuid>,
    pub page: Option<i64>,
    pub notice: Option<String>,
}

const TOPICS: i64 = 40;

pub async fn editor(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Extension(moderator): Extension<Moderator>,
    Query(filter): Query<Filter>,
) -> Result<Html<String>, AppError> {
    let page = filter.page.unwrap_or(1).max(1);
    let categories = sqlx::query_as(
        "SELECT slug, title, description, sort_order FROM forum_categories ORDER BY sort_order, title",
    )
    .fetch_all(&state.db)
    .await?;

    let mut topics: Vec<(String, String, String, bool, bool, bool)> = sqlx::query_as(
        "SELECT t.id::text, t.title, c.slug, t.is_pinned, t.locked, t.hidden
         FROM forum_topics t JOIN forum_categories c ON c.id = t.category_id
         ORDER BY t.last_post_at DESC, t.id DESC LIMIT $1 OFFSET $2",
    )
    .bind(TOPICS + 1)
    .bind((page - 1) * TOPICS)
    .fetch_all(&state.db)
    .await?;
    let more = topics.len() as i64 > TOPICS;
    topics.truncate(TOPICS as usize);

    let posts = match filter.topic {
        Some(id) => sqlx::query_as(
            "SELECT p.id::text, u.display_name, left(regexp_replace(p.body_html, '<[^>]*>', ' ', 'g'), 140),
                    p.hidden, p.is_solution
             FROM forum_posts p JOIN users u ON u.id = p.author_id
             WHERE p.topic_id = $1 ORDER BY p.created_at, p.id",
        )
        .bind(id)
        .fetch_all(&state.db)
        .await?,
        None => Vec::new(),
    };

    let reports = sqlx::query_as(
        "SELECT r.id::text, t.title, r.reason, u.display_name
         FROM forum_reports r
         JOIN forum_topics t ON t.id = r.topic_id
         JOIN users u ON u.id = r.reporter
         WHERE NOT r.resolved
         ORDER BY r.created_at LIMIT 50",
    )
    .fetch_all(&state.db)
    .await?;

    let log = sqlx::query_as(
        "SELECT to_char(m.created_at, 'DD.MM HH24:MI'), u.display_name, m.action
         FROM forum_moderation m JOIN users u ON u.id = m.actor
         ORDER BY m.created_at DESC LIMIT 20",
    )
    .fetch_all(&state.db)
    .await?;

    let (ai_cfg, drafts, runs, (ai_tokens_today, ai_replies_today)) = tokio::try_join!(
        forum_ai::load_config(&state),
        forum_ai::list_pending_drafts(&state, 20),
        forum_ai::list_recent_runs(&state, 10),
        forum_ai::today_usage(&state),
    )?;

    crate::error::HtmlTemplate(
        view::Moderation {
            platform_admin: moderator.platform_admin,
            lang,
            categories,
            topics,
            posts,
            reports,
            log,
            selected: filter.topic.map(|id| id.to_string()).unwrap_or_default(),
            page,
            more,
            ai_cfg: view::AiConfigView {
                first_line_enabled: ai_cfg.first_line_enabled,
                first_line_auto_publish: ai_cfg.first_line_auto_publish,
                first_line_delay_minutes: ai_cfg.first_line_delay_minutes,
                ai_helper_name: ai_cfg.ai_helper_name,
                seed_guides_enabled: ai_cfg.seed_guides_enabled,
                seed_guides_auto_publish: ai_cfg.seed_guides_auto_publish,
                duplicate_linker_enabled: ai_cfg.duplicate_linker_enabled,
                telegram_digest_enabled: ai_cfg.telegram_digest_enabled,
                spam_triage_enabled: ai_cfg.spam_triage_enabled,
                store_audit_enabled: ai_cfg.store_audit_enabled,
                task_exchange_enabled: ai_cfg.task_exchange_enabled,
                max_ai_replies_per_day: ai_cfg.max_ai_replies_per_day,
                daily_token_budget: ai_cfg.daily_token_budget,
                min_confidence: ai_cfg.min_confidence,
                telegram_digest_channel: ai_cfg.telegram_digest_channel,
            },
            ai_drafts: drafts
                .into_iter()
                .map(|d| view::AiDraftItem {
                    id: d.id.to_string(),
                    kind: d.kind,
                    title: d.title,
                    body_markdown: d.body_markdown,
                    confidence: d.confidence,
                    created_at: d.created_at,
                    topic_path: d.topic_path,
                })
                .collect(),
            ai_runs: runs
                .into_iter()
                .map(|r| view::AiRunItem {
                    engine: r.engine,
                    trigger_source: r.trigger_source,
                    status: r.status,
                    items_processed: r.items_processed,
                    drafts_created: r.drafts_created,
                    published_count: r.published_count,
                    tokens_used: r.tokens_used,
                    summary: r.summary,
                    started_at: r.started_at,
                })
                .collect(),
            ai_tokens_today,
            ai_replies_today,
            forum_epoch: state.cache.forum_epoch(),
            notice: filter.notice.unwrap_or_default(),
        }
    ).render_with_values(askama::NO_VALUES)
}

#[derive(Deserialize)]
pub struct Action {
    pub kind: String,
    pub target: Option<Uuid>,
    pub value: Option<String>,
    pub slug: Option<String>,
    pub description: Option<String>,
    pub order: Option<i32>,
    pub topic: Option<Uuid>,
}

pub async fn moderate(
    State(state): State<AppState>,
    Extension(moderator): Extension<Moderator>,
    headers: HeaderMap,
    Form(form): Form<Action>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let target = form.target;
    let mut logged = target;

    match form.kind.as_str() {
        "pin" => {
            sqlx::query("UPDATE forum_topics SET is_pinned = NOT is_pinned WHERE id = $1")
                .bind(target.ok_or(AppError::BadRequest("topic".into()))?)
                .execute(&state.db)
                .await?;
        }
        "lock" => {
            sqlx::query("UPDATE forum_topics SET locked = NOT locked WHERE id = $1")
                .bind(target.ok_or(AppError::BadRequest("topic".into()))?)
                .execute(&state.db)
                .await?;
        }
        "hide_topic" => {
            sqlx::query("UPDATE forum_topics SET hidden = NOT hidden WHERE id = $1")
                .bind(target.ok_or(AppError::BadRequest("topic".into()))?)
                .execute(&state.db)
                .await?;
        }
        "move_topic" => {
            let slug = form.value.as_deref().unwrap_or("").trim();
            let updated = sqlx::query(
                "UPDATE forum_topics SET category_id = (SELECT id FROM forum_categories WHERE slug = $2)
                 WHERE id = $1 AND EXISTS (SELECT 1 FROM forum_categories WHERE slug = $2)",
            )
            .bind(target.ok_or(AppError::BadRequest("topic".into()))?)
            .bind(slug)
            .execute(&state.db)
            .await?;
            if updated.rows_affected() == 0 {
                return Err(AppError::BadRequest("Раздел не найден".into()));
            }
        }
        "rename_topic" => {
            let title = form.value.as_deref().unwrap_or("").trim();
            if title.chars().count() < 5 || title.chars().count() > 140 {
                return Err(AppError::BadRequest("Заголовок: от 5 до 140 символов".into()));
            }
            sqlx::query("UPDATE forum_topics SET title = $2 WHERE id = $1")
                .bind(target.ok_or(AppError::BadRequest("topic".into()))?)
                .bind(title)
                .execute(&state.db)
                .await?;
        }
        "hide_post" => {
            let id = target.ok_or(AppError::BadRequest("post".into()))?;
            let mut tx = state.db.begin().await?;
            let (tid, hid): (Uuid, bool) = sqlx::query_as(
                "UPDATE forum_posts SET hidden = NOT hidden, is_solution = CASE WHEN NOT hidden THEN false ELSE is_solution END
                 WHERE id = $1 RETURNING topic_id, hidden",
            )
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
            sqlx::query(
                "UPDATE forum_topics SET
                    replies_count = GREATEST(0, replies_count + $2),
                    has_solution = EXISTS(SELECT 1 FROM forum_posts WHERE topic_id = $1 AND is_solution AND NOT hidden),
                    last_post_at = COALESCE((SELECT max(created_at) FROM forum_posts WHERE topic_id = $1 AND NOT hidden), created_at)
                 WHERE id = $1",
            )
            .bind(tid)
            .bind(if hid { -1i32 } else { 1 })
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
        }
        "resolve_report" => {
            sqlx::query("UPDATE forum_reports SET resolved = true WHERE id = $1")
                .bind(target.ok_or(AppError::BadRequest("report".into()))?)
                .execute(&state.db)
                .await?;
        }
        "save_category" => {
            let slug = form.slug.as_deref().unwrap_or("").trim();
            let title = form.value.as_deref().unwrap_or("").trim();
            let desc = form.description.as_deref().unwrap_or("").trim();
            if slug.is_empty()
                || slug.len() > 48
                || !slug.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                || title.is_empty()
            {
                return Err(AppError::BadRequest("Укажите латинский код и название раздела".into()));
            }
            logged = Some(
                sqlx::query_scalar(
                    "INSERT INTO forum_categories (slug, title, description, sort_order)
                     VALUES ($1, $2, $3, $4)
                     ON CONFLICT (slug) DO UPDATE
                     SET title = excluded.title, description = excluded.description, sort_order = excluded.sort_order
                     RETURNING id",
                )
                .bind(slug)
                .bind(title)
                .bind(desc)
                .bind(form.order.unwrap_or(50))
                .fetch_one(&state.db)
                .await?,
            );
        }
        _ => return Err(AppError::BadRequest("Неизвестное действие".into())),
    }

    if let Some(id) = logged {
        sqlx::query("INSERT INTO forum_moderation (actor, action, target) VALUES ($1, $2, $3)")
            .bind(moderator.id)
            .bind(&form.kind)
            .bind(id)
            .execute(&state.db)
            .await?;
    }
    state.cache.bump_forum();

    if is_htmx(&headers) {
        let label = match form.kind.as_str() {
            "pin" => "Закрепление обновлено",
            "lock" => "Статус обсуждения обновлён",
            "hide_topic" => "Видимость темы обновлена",
            "move_topic" => "Тема перенесена в выбранный раздел",
            "rename_topic" => "Заголовок темы обновлён",
            "hide_post" => "Видимость сообщения обновлена",
            "resolve_report" => "Жалоба закрыта",
            "save_category" => "Раздел форума сохранён",
            _ => "Действие выполнено",
        };
        return Ok(hx_admin_feedback(label));
    }

    let back = match form.topic {
        Some(id) => format!("/admin/forum?topic={id}"),
        None => "/admin/forum".into(),
    };
    Ok(Redirect::to(&back).into_response())
}

#[derive(Deserialize)]
pub struct AiConfigForm {
    pub first_line_enabled: Option<String>,
    pub first_line_auto_publish: Option<String>,
    pub first_line_delay_minutes: Option<i32>,
    pub ai_helper_name: Option<String>,
    pub seed_guides_enabled: Option<String>,
    pub seed_guides_auto_publish: Option<String>,
    pub duplicate_linker_enabled: Option<String>,
    pub telegram_digest_enabled: Option<String>,
    pub spam_triage_enabled: Option<String>,
    pub store_audit_enabled: Option<String>,
    pub task_exchange_enabled: Option<String>,
    pub max_ai_replies_per_day: Option<i32>,
    pub daily_token_budget: Option<i32>,
    pub min_confidence: Option<i16>,
    pub telegram_digest_channel: Option<String>,
}

fn flag(v: &Option<String>) -> bool {
    matches!(v.as_deref(), Some("on" | "true" | "1"))
}

pub async fn save_ai_config(
    State(state): State<AppState>,
    Extension(moderator): Extension<Moderator>,
    headers: HeaderMap,
    Form(form): Form<AiConfigForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let cfg = ForumAiConfig {
        first_line_enabled: flag(&form.first_line_enabled),
        first_line_auto_publish: flag(&form.first_line_auto_publish),
        first_line_delay_minutes: form.first_line_delay_minutes.unwrap_or(30),
        ai_helper_name: form
            .ai_helper_name
            .unwrap_or_else(|| "ИИ-дежурный Мир OpenCart".into()),
        seed_guides_enabled: flag(&form.seed_guides_enabled),
        seed_guides_auto_publish: flag(&form.seed_guides_auto_publish),
        duplicate_linker_enabled: flag(&form.duplicate_linker_enabled),
        telegram_digest_enabled: flag(&form.telegram_digest_enabled),
        spam_triage_enabled: flag(&form.spam_triage_enabled),
        store_audit_enabled: flag(&form.store_audit_enabled),
        task_exchange_enabled: flag(&form.task_exchange_enabled),
        max_ai_replies_per_day: form.max_ai_replies_per_day.unwrap_or(25),
        daily_token_budget: form.daily_token_budget.unwrap_or(150_000),
        min_confidence: form.min_confidence.unwrap_or(72),
        telegram_digest_channel: form
            .telegram_digest_channel
            .unwrap_or_else(|| "@miropencart".into()),
        extra_settings: sqlx::types::Json(json!({
            "nudge_missing_env": true,
            "auto_ping_indexnow_on_solution": true,
            "edit_window_minutes": 30
        })),
    };
    forum_ai::save_config(&state, &cfg, moderator.id).await?;
    if is_htmx(&headers) {
        return Ok(hx_admin_feedback("Настройки ИИ-движков сохранены, кэш Moka обновлён"));
    }
    Ok(Redirect::to("/admin/forum?notice=saved").into_response())
}

pub async fn run_ai_now(
    State(state): State<AppState>,
    Extension(_moderator): Extension<Moderator>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let summary = forum_ai::run_cycle(&state, "admin_manual").await?;
    if is_htmx(&headers) {
        return Ok(hx_admin_feedback(&summary.summary));
    }
    Ok(Redirect::to("/admin/forum?notice=cycle_done").into_response())
}

#[derive(Deserialize)]
pub struct DraftDecisionForm {
    pub decision: String,
    pub body_markdown: Option<String>,
    pub note: Option<String>,
}

pub async fn decide_ai_draft(
    State(state): State<AppState>,
    Extension(moderator): Extension<Moderator>,
    headers: HeaderMap,
    Path(draft_id): Path<Uuid>,
    Form(form): Form<DraftDecisionForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let approve = form.decision == "approve";
    let msg = forum_ai::decide_draft(
        &state,
        draft_id,
        approve,
        form.body_markdown.as_deref(),
        form.note.as_deref().unwrap_or(""),
        moderator.id,
    )
    .await?;
    if is_htmx(&headers) {
        return Ok(hx_admin_feedback(&msg));
    }
    Ok(Redirect::to("/admin/forum?notice=draft_updated").into_response())
}

pub async fn rebuild_graph_and_cache(
    State(state): State<AppState>,
    Extension(_moderator): Extension<Moderator>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let edges = forum_ai::rebuild_topic_graph(&state).await?;
    state.cache.bump_forum();
    if is_htmx(&headers) {
        return Ok(hx_admin_feedback(&format!(
            "Граф перестроен ({edges} рёбер), кэш Moka обновлён"
        )));
    }
    Ok(Redirect::to("/admin/forum?notice=graph_rebuilt").into_response())
}
