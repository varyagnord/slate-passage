use super::{auth::require_same_origin, customer, visitor};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    state::AppState,
};
use axum::{
    Extension, Form,
    extract::{Path, State},
    http::HeaderMap,
    response::{IntoResponse, Redirect, Response},
};
use miropencart_templates::{LabReview, SellerLabTemplate};
use serde_json::Value;
use uuid::Uuid;

async fn owner(state: &AppState, headers: &HeaderMap) -> Result<Uuid, AppError> {
    customer::current(state, headers)
        .await?
        .filter(|u| u.is_seller)
        .map(|u| u.id)
        .ok_or(AppError::Forbidden)
}
pub async fn desk(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let seller = owner(&state, &headers).await?;
    let rows:Vec<(Uuid,Uuid,String,String,String,String,String,String,String,Value,Value,Vec<String>,Value)>=sqlx::query_as(
 "SELECT c.id,c.module_id,m.title,c.previous_version,c.version,c.lab_profile,c.evidence_tier,CASE
 WHEN c.state='published' AND c.background='queued' AND release_lab_mode(m.id) IN ('off','pause') THEN 'published_paused'
 WHEN c.state='published' AND c.background IS NOT NULL THEN 'published_'||c.background
 WHEN c.state IN ('queued','review','approved','failed') AND release_lab_mode(m.id)='off' THEN 'off'
 WHEN c.state IN ('queued','review','approved','failed','running') AND release_lab_mode(m.id)='advisory'
 THEN 'advisory_'||c.state
 WHEN c.state IN ('queued','approved') AND EXISTS(SELECT FROM effective_release_rule r WHERE r.module_id=m.id AND r.paused) THEN 'paused'
 WHEN c.state='approved' AND c.automatic_rule IS NOT NULL AND NOT EXISTS(SELECT FROM effective_release_rule r WHERE r.module_id=m.id AND r.id=c.automatic_rule AND r.automatic) THEN 'review'
 ELSE c.state END,to_char(c.created_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI'),c.report,c.manifest,
 ARRAY(SELECT s.name FROM lab_screens s WHERE s.candidate_id=c.id ORDER BY s.name),
 coalesce(c.before_docs,(SELECT jsonb_object_agg(d.slug,jsonb_build_object('source',d.content_json)) FROM module_docs_pages d
 WHERE d.module_id=c.module_id AND EXISTS(SELECT FROM jsonb_array_elements(c.manifest->'pages') pg WHERE pg->>'slug'=d.slug)),'{}')
 FROM release_candidates c JOIN modules m ON m.id=c.module_id AND m.seller_id=c.seller_id
 WHERE c.seller_id=$1 ORDER BY c.created_at DESC LIMIT 15").bind(seller).fetch_all(&state.db).await?;
    let mut reviews = Vec::new();
    for (id, module, title, previous, version, lab_profile, evidence_tier, phase, updated, report, manifest, screens, old) in
        rows
    {
        let status = match phase.as_str() {
            "queued" => "В очереди",
            "paused" => "Проверки приостановлены владельцем",
            "running" => "Идёт проверка",
            "failed" => "Проверка не пройдена",
            "review" => "Нужно одобрение",
            "approved" => "Одобрено",
            "off" => "Стенды отключены · без блокировки стендом",
            "advisory_queued" => "В очереди · без блокировки стендом",
            "advisory_running" => "Проверяем · без блокировки стендом",
            "advisory_failed" => "Ошибка проверки · без блокировки стендом",
            "advisory_review" | "advisory_approved" => "Проверено · без блокировки стендом",
            "published_paused" => "Опубликовано · проверка приостановлена",
            "published_queued" => "Опубликовано · в очереди на проверку",
            "published_running" => "Опубликовано · идёт проверка",
            "published_failed" => "Опубликовано · проверка не пройдена",
            "published_passed" => "Опубликовано · проверено на трёх стендах",
            "published_off" => "Опубликовано без стендовых проверок",
            "published" => "Опубликовано",
            _ => "Отозвано",
        }
        .to_owned();
        let runs = report["runs"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|r| {
                format!(
                    "{} OpenCart {} · PHP {} · {}",
                    if r["passed"] == true {
                        "✓"
                    } else {
                        "Ошибка"
                    },
                    r["cms"].as_str().unwrap_or("—"),
                    r["php"].as_str().unwrap_or("—"),
                    if r["scenario"] == "upgrade" {
                        "Обновление"
                    } else {
                        "Установка"
                    }
                )
            })
            .collect();
        let mut pages = Vec::new();
        for p in manifest["pages"].as_array().into_iter().flatten() {
            let slug = p["slug"].as_str().unwrap_or("");
            pages.push((
                p["title"].as_str().unwrap_or("").into(),
                old[slug]["source"]["markdown"]
                    .as_str()
                    .unwrap_or("Нет предыдущего текста Markdown")
                    .into(),
                p["markdown"].as_str().unwrap_or("").into(),
            ));
        }
        let evidence_tier_label = match evidence_tier.as_str() {
            "verified_deep" => "Глубокий протокол RED (установка + сценарии + снимки)".to_owned(),
            "generic_smoke" => "Универсальный стенд RED (установка → логи PHP/OCMOD → витрина → удаление)".to_owned(),
            _ => "Неприменимо".to_owned(),
        };
        let net_iso = report["network_isolation"].as_str().unwrap_or("unverified");
        let network_isolation_label = if net_iso == "loopback_only" {
            "Офлайн-песочница: внешняя сеть отключена (только loopback)".to_owned()
        } else {
            "Изоляция сети не подтверждена".to_owned()
        };
        let outbound_count: usize = report["runs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|r| r["outbound_attempts"].as_array())
            .map(Vec::len)
            .sum();
        let outbound_warning = if outbound_count > 0 {
            format!("Зафиксированы попытки внешнего сетевого запроса или системного вызова ({outbound_count}) — заблокированы песочницей.")
        } else {
            String::new()
        };
        reviews.push(LabReview {
            id: id.to_string(),
            module_id: module.to_string(),
            title,
            previous,
            version,
            phase,
            status,
            lab_profile,
            evidence_tier_label,
            network_isolation_label,
            outbound_warning,
            runs,
            screens,
            pages,
            updated,
            draft: report["draft"].as_str().unwrap_or("").into(),
            summary: manifest["changelog"].as_str().unwrap_or("").into(),
        });
    }
    Ok(visitor::no_store(
        HtmlTemplate(SellerLabTemplate { lang, reviews }).into_response(),
    ))
}
pub async fn screen(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, name)): Path<(Uuid, String)>,
) -> Result<Response, AppError> {
    let seller = owner(&state, &headers).await?;
    let bytes:Vec<u8>=sqlx::query_scalar("SELECT s.png FROM lab_screens s JOIN release_candidates c ON c.id=s.candidate_id JOIN modules m ON m.id=c.module_id AND m.seller_id=c.seller_id WHERE c.seller_id=$1 AND c.id=$2 AND s.name=$3")
 .bind(seller).bind(id).bind(name).fetch_optional(&state.db).await?.ok_or(AppError::NotFound)?;
    let bytes = crate::services::media::private_preview(&state, &bytes).await?;
    Ok((
        [
            ("content-type", "image/avif"),
            ("cache-control", "private, no-store"),
            ("x-content-type-options", "nosniff"),
        ],
        bytes,
    )
        .into_response())
}
#[derive(serde::Deserialize)]
pub struct Decision {
    action: String,
}
pub async fn decide(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Form(form): Form<Decision>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let seller = owner(&state, &headers).await?;
    let (from, to) = match form.action.as_str() {
        "approve" => ("review", "approved"),
        "retry" => ("failed", "queued"),
        _ => return Err(AppError::NotFound),
    };
    let mut tx = state.db.begin().await?;
    sqlx::query("UPDATE release_candidates c SET state='review',automatic_rule=NULL,approved_at=NULL WHERE c.id=$1 AND c.seller_id=$2 AND state='approved' AND automatic_rule IS NOT NULL
      AND NOT EXISTS(SELECT FROM effective_release_rule r WHERE r.module_id=c.module_id AND (r.paused OR r.id=c.automatic_rule))").bind(id).bind(seller).execute(&mut *tx).await?;
    if form.action=="retry" {
        let n=sqlx::query("UPDATE release_candidates c SET background='queued' FROM modules m
            WHERE c.id=$1 AND c.module_id=m.id AND m.seller_id=$2 AND c.seller_id=$2 AND c.version=m.current_version
            AND c.state='published' AND c.background='failed' AND c.attempts<5 AND release_lab_mode(m.id)<>'off'")
            .bind(id).bind(seller).execute(&mut *tx).await?;
        if n.rows_affected()==1 {
            tx.commit().await?;
            return Ok(Redirect::to("/seller/lab").into_response());
        }
    }
    let res=sqlx::query("UPDATE release_candidates c SET state=$4,approved_at=CASE WHEN $4='approved' THEN now() END FROM modules m WHERE c.id=$1 AND m.id=c.module_id AND c.seller_id=$2 AND m.seller_id=$2 AND m.edit_revision=c.revision AND c.state=$3 AND ($4='approved' OR c.attempts<5)").bind(id).bind(seller).bind(from).bind(to).execute(&mut *tx).await?;
    if res.rows_affected() != 1 {
        return Err(AppError::BadRequest(
            "Версия изменилась или исчерпаны попытки. Загрузите пакет повторно.".into(),
        ));
    }
    tx.commit().await?;
    Ok(Redirect::to("/seller/lab").into_response())
}
