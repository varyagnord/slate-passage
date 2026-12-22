use super::{
    admin_access,
    auth::{AdminSession, require_same_origin},
};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    state::AppState,
};
use axum::{
    Extension, Form,
    extract::State,
    http::HeaderMap,
    response::{IntoResponse, Redirect},
};
use miropencart_templates::PressDesk;

pub async fn desk(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Extension(admin): Extension<AdminSession>,
) -> Result<impl IntoResponse, AppError> {
    if admin.user_id != admin_access::OWNER {
        return Err(AppError::Forbidden);
    }
    let (revision, links, plans, refresh, inspections, launches, releases) = sqlx::query_as(
        "SELECT revision,links,plans,refresh,inspections,launches,releases FROM press_settings",
    )
    .fetch_one(&state.db)
    .await?;
    let rows = sqlx::query_as(include_str!("press_metrics.sql"))
        .bind(state.config.primary_origin.as_str().trim_end_matches('/'))
        .fetch_all(&state.db)
        .await?;
    let queue=sqlx::query_as("SELECT d.id::text,d.topic,CASE WHEN d.status='failed' THEN 'Ошибка' WHEN d.status='queued' THEN 'Готовим' WHEN r.post_id IS NOT NULL THEN 'Обновление' ELSE 'Черновик' END
 FROM ai_blog_drafts d LEFT JOIN press_refresh r ON r.draft_id=d.id WHERE d.author_id=$1 AND NOT EXISTS(SELECT FROM blog_posts WHERE id=r.post_id AND updated_at>d.created_at) AND NOT EXISTS(SELECT FROM press_published pp WHERE pp.draft_id=d.id) AND NOT EXISTS(SELECT FROM editorial_plan p WHERE p.draft_id=d.id AND (p.archived OR p.post_id IS NOT NULL))
 ORDER BY d.created_at DESC LIMIT 20").bind(admin.user_id).fetch_all(&state.db).await?;
    let stats=sqlx::query_scalar::<_,String>("SELECT coalesce(data->>'date_from','')||' — '||coalesce(data->>'date_to','') FROM promotion_snapshots WHERE report='web_overall_page' AND provider='google' AND resource=$1").bind(format!("{}/",state.config.primary_origin.as_str().trim_end_matches('/'))).fetch_optional(&state.db).await?.unwrap_or_else(||"ожидаем отчёт по страницам".into());
    Ok(super::visitor::no_store(HtmlTemplate(PressDesk {
        lang,
        revision,
        links,
        plans,
        refresh,
        inspections,
        launches,
        releases,
        rows,
        queue,
        stats,
    })))
}
#[derive(serde::Deserialize)]
pub struct Settings {
    revision: i64,
    links: Option<String>,
    inspections: Option<String>,
    plans: Option<String>,
    refresh: Option<String>,
    launches: String,
    releases: String,
}
pub async fn save(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    headers: HeaderMap,
    Form(f): Form<Settings>,
) -> Result<Redirect, AppError> {
    require_same_origin(&state, &headers)?;
    let mut tx = admin_access::management(&state, admin).await?;
    if [&f.launches, &f.releases]
        .iter()
        .any(|v| !matches!(v.as_str(), "off" | "draft" | "publish"))
    {
        return Err(AppError::BadRequest("Проверьте режим".into()));
    }
    sqlx::query("UPDATE press_settings SET links=$2,inspections=$3,plans=$4,refresh=$5,launches=$6,releases=$7,revision=revision+1 WHERE revision=$1 RETURNING revision")
 .bind(f.revision).bind(f.links.is_some()).bind(f.inspections.is_some()).bind(f.plans.is_some()).bind(f.refresh.is_some()).bind(f.launches).bind(f.releases)
 .fetch_optional(&mut *tx).await?.ok_or(AppError::EditConflict)?;
    tx.commit().await?;
    Ok(Redirect::to("/admin/blog/desk"))
}
