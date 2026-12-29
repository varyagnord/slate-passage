//! v56/v57/v61: Admin Curated OSS Catalog routes, Daily Autopilot HTMX 4 actions,
//! PG19 atomic RETURNING OLD/NEW updates, parallel SSR loading, and admin SSE live stream.

use crate::services::oss_autopilot::{brief, category, configured, source_name};
use std::time::Duration;

use axum::{
    Form,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{
        IntoResponse, Redirect, Response,
        sse::{Event, KeepAlive, Sse},
    },
};
use miropencart_templates::{
    AdminOssAutopilotDraftRow, AdminOssAutopilotRunRow, AdminOssClaimRow, AdminOssCuratedRow,
    AdminOssCuratorTemplate, OssAuditResultPartialTemplate, OssClaimActionPartialTemplate,
    OssExcluded, OssExcludedTemplate, OssReportTemplate,
};
use serde::Deserialize;
use uuid::Uuid;

use crate::{
    error::{AppError, HtmlTemplate},
    services::{
        chat_hub::{OssCuratorEvent, StorefrontEvent},
        oss_curator::{generate_claim_token, validate_spdx_license, validate_upstream_repo_url},
    },
    state::AppState,
};

fn is_htmx(headers: &HeaderMap) -> bool {
    headers
        .get("hx-request")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("true"))
}

#[derive(Deserialize)]
pub struct OssCandidateForm {
    pub repo_url: String,
    pub spdx_license: String,
    #[serde(default)]
    pub demand_topic_slug: String,
    #[serde(default)]
    pub license_file_present: Option<String>,
    #[serde(default)]
    pub notice_file_present: Option<String>,
    #[serde(default)]
    pub checked: Option<String>,
    pub slug: String,
    pub commit_sha: String,
}

#[derive(Deserialize)]
pub struct PublicOssClaimForm {
    pub claim_kind: String,
}

#[derive(Deserialize)]
pub struct DecideClaimForm {
    pub decision: String,
}

pub async fn admin_index(
    State(state): State<AppState>,
    axum::Extension(actor): axum::Extension<super::auth::AdminSession>,
) -> Result<impl IntoResponse, AppError> {
    super::admin_access::owner(actor)?;
    let (curated_rows, claim_rows, ap_settings, report) = tokio::try_join!(
        async {
            sqlx::query_as::<_, (Uuid, String, String, String, String, String, String, i16)>(
                "SELECT m.id, m.slug, m.title, o.spdx_license, o.upstream_author,
                        o.upstream_repo_url, m.origin_kind, o.red_lab_screenshots_count
                 FROM module_oss_origins o
                 JOIN modules m ON m.id = o.module_id
                 ORDER BY o.curated_at DESC
                 LIMIT 100",
            )
            .fetch_all(&state.db)
            .await
        },
        async {
            sqlx::query_as::<
                _,
                (
                    Uuid,
                    String,
                    String,
                    String,
                    String,
                    String,
                    String,
                    String,
                    String,
                    String,
                ),
            >(
                "SELECT c.id, m.slug, m.title, c.claim_kind, c.requester_handle, c.contact_email,
                        c.verify_token, c.note, c.status, to_char(c.created_at, 'DD.MM.YYYY')
                 FROM oss_claim_requests c
                 JOIN modules m ON m.id = c.module_id
                 ORDER BY (c.status = 'pending') DESC, c.created_at DESC
                 LIMIT 100",
            )
            .fetch_all(&state.db)
            .await
        },
        crate::services::oss_autopilot::load_settings(&state),
        load_report(&state, String::new()),
    )?;

    let curated_modules: Vec<AdminOssCuratedRow> = curated_rows
        .into_iter()
        .map(
            |(
                module_id,
                slug,
                title,
                spdx_license,
                upstream_author,
                upstream_repo_url,
                origin_kind,
                screenshots_count,
            )| AdminOssCuratedRow {
                module_id: module_id.to_string(),
                slug,
                title,
                spdx_license,
                upstream_author,
                upstream_repo_url,
                origin_kind,
                screenshots_count,
            },
        )
        .collect();

    let claims: Vec<AdminOssClaimRow> = claim_rows
        .into_iter()
        .map(
            |(
                id,
                module_slug,
                module_title,
                claim_kind,
                requester_handle,
                contact_email,
                verify_token,
                note,
                status,
                created_at,
            )| AdminOssClaimRow {
                id: id.to_string(),
                module_slug,
                module_title,
                claim_kind,
                requester_handle,
                contact_email,
                verify_token,
                note,
                status,
                created_at,
            },
        )
        .collect();

    let pending_claims_count = if !claims.is_empty() && claims.iter().all(|c| c.status == "pending")
    {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM oss_claim_requests WHERE status='pending'",
        )
        .fetch_one(&state.db)
        .await? as usize
    } else {
        claims.iter().filter(|c| c.status == "pending").count()
    };

    let sources=[
        ("internal_demand","Подписки и пустые результаты поиска за 30 дней. От 5 разных пользователей."),
        ("webmaster_gsc","Google Search Console и Яндекс Вебмастер за 14 дней."),
        ("free_suggest","Популярные продолжения запроса opencart. Без ключа."),
        ("packagist","Названия пакетов OpenCart и число скачиваний. Без ключа."),
        ("github_gap","Если других тем нет, ищем их в свежих репозиториях. Это оценка предложения, а не спроса."),
        ("wordstat_api","Уточняет частоту для трёх тем. Возможна плата по тарифу Яндекса.")
    ].into_iter().map(|(k,text)|(k.into(),source_name(k).into(),ap_settings.enabled_tiers.iter().any(|t|t==k),text.into())).collect();
    let (auto_docs, copy_prompt): (bool, String) =
        sqlx::query_as("SELECT auto_docs,copy_prompt FROM oss_autopilot_settings WHERE id=1")
            .fetch_one(&state.db)
            .await?;
    Ok(HtmlTemplate(AdminOssCuratorTemplate {
        auto_docs,
        copy_prompt: crate::services::oss_card::copy_prompt(&copy_prompt).to_owned(),
        default_copy_prompt: crate::services::oss_card::DEFAULT_COPY_PROMPT,
        lang: "ru".to_owned(),
        curated_modules,
        claims,
        pending_claims_count,
        autopilot_enabled: ap_settings.enabled,
        autopilot_limit: ap_settings.daily_limit,
        autopilot_min_score: ap_settings.min_quality_score,
        autopilot_run_hour_msk: ap_settings.run_hour_msk,
        autopilot_protect_paid: ap_settings.protect_paid_authors,
        autopilot_wordstat_folder_id: ap_settings.wordstat_folder_id,
        report,
        sources,
        github_token: configured("GITHUB_TOKEN"),
        wordstat_key: configured("YANDEX_WORDSTAT_API_KEY"),
        folder_set: configured("YANDEX_CLOUD_FOLDER_ID"),

        flash: String::new(),
    }))
}

#[derive(Deserialize)]
pub struct ReviewPage {
    page: i64,
}
pub async fn rejected_page(
    State(state): State<AppState>,
    axum::Extension(actor): axum::Extension<super::auth::AdminSession>,
    axum::extract::Query(p): axum::extract::Query<ReviewPage>,
) -> Result<impl IntoResponse, AppError> {
    super::admin_access::owner(actor)?;
    Ok(HtmlTemplate(
        excluded(&state, p.page.clamp(1, 100000)).await?,
    ))
}
async fn excluded(state: &AppState, page: i64) -> Result<OssExcludedTemplate, sqlx::Error> {
    let rows=sqlx::query_as::<_,(String,String,String,String,String,String,String,bool)>(
 "SELECT u,coalesce(n.title,u),coalesce(n.license,''),coalesce(n.topic,''),coalesce(n.description_ru,''),coalesce(n.summary,''),why,manual FROM (
 SELECT upstream_repo_url u,reason why,true manual,created_at at_time FROM oss_repo_blocklist
 UNION ALL SELECT url,concat_ws(' · ',nullif(rule,''),reason),false,checked_at FROM oss_topic_checks t WHERE verdict='deny' AND NOT revisit AND version=(SELECT version FROM oss_topic_policy) AND NOT EXISTS(SELECT FROM oss_review_notes a WHERE a.url=t.url AND a.reason<>'') AND NOT EXISTS(SELECT FROM oss_repo_blocklist b WHERE lower(b.upstream_repo_url)=t.url)
 UNION ALL SELECT url,reason,false,checked_at FROM oss_review_notes a WHERE reason<>'' AND NOT EXISTS(SELECT FROM oss_repo_blocklist b WHERE lower(b.upstream_repo_url)=a.url)
 ) r LEFT JOIN oss_review_notes n ON n.url=lower(u) ORDER BY manual DESC,at_time DESC,u LIMIT 26 OFFSET $1").bind((page-1)*25).fetch_all(&state.db).await?;
    let next = if rows.len() > 25 { page + 1 } else { 0 };
    let rows = rows
        .into_iter()
        .take(25)
        .filter_map(|(url, title, license, k, ru, text, reason, manual)| {
            if !validate_upstream_repo_url(&url).ok {
                return None;
            }
            Some(OssExcluded {
                brief: brief(&title, &k, &ru, &text),
                title,
                url,
                category: category(&k).into(),
                license: if matches!(license.as_str(), "" | "NOASSERTION") {
                    "Не указана".into()
                } else {
                    license
                },
                reason,
                manual,
            })
        })
        .collect();
    Ok(OssExcludedTemplate {
        rows,
        previous: page - 1,
        next,
    })
}

async fn load_report(state: &AppState, notice: String) -> Result<OssReportTemplate, sqlx::Error> {
    let (excluded, draft_rows, run_rows) = tokio::try_join!(
        excluded(state, 1),
        async {
            sqlx::query_as::<
                _,
                (
                    Uuid,
                    String,
                    String,
                    String,
                    String,
                    String,
                    String,
                    i16,
                    String,
                    String,
                    String,
                    String,String,bool,bool,
                ),
            >(
                "SELECT d.id, title, spdx_license, upstream_author, upstream_repo_url,
                        demand_topic, demand_source_tier, quality_score, upstream_commit_sha,
                        status, to_char(created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI'),d.summary,coalesce(c.copy->>'brief',(select description_ru from oss_review_notes where url=lower(d.upstream_repo_url)),''),coalesce(c.revision,0)>0,c.module_id is not null
                 FROM oss_autopilot_drafts d LEFT JOIN oss_cards c ON c.draft_id=d.id WHERE status='draft_ready'
                 ORDER BY created_at DESC
                 LIMIT 30",
            )
            .fetch_all(&state.db)
            .await
        },
        async {
            sqlx::query_as::<_, (String, String, Option<String>, String, String, i32,i32)>(
                "SELECT to_char(created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI:SS'), selected_topic, source_tier,
                        outcome, skip_reason, candidates_scanned,duration_ms
                 FROM oss_autopilot_runs
                 ORDER BY run_date DESC,created_at DESC
                 LIMIT 20",
            )
            .fetch_all(&state.db)
            .await
        },
    )?;
    let autopilot_drafts: Vec<AdminOssAutopilotDraftRow> = draft_rows
        .into_iter()
        .map(
            |(
                id,
                title,
                spdx_license,
                upstream_author,
                upstream_repo_url,
                demand_topic,
                demand_source_tier,
                quality_score,
                upstream_commit_sha,
                status,
                created_at,
                summary,
                ru,
                ready,
                prepared,
            )| {
                AdminOssAutopilotDraftRow {
                    ready,
                    prepared,
                    brief: brief(&title, &demand_topic, &ru, &summary),
                    id: id.to_string(),
                    title,
                    spdx_license,
                    upstream_author,
                    upstream_repo_url,
                    demand_topic: category(&demand_topic).into(),
                    demand_source_tier: source_name(&demand_source_tier).to_owned(),
                    quality_score,
                    upstream_commit_sha,
                    status,
                    created_at,
                }
            },
        )
        .collect();

    let autopilot_runs: Vec<AdminOssAutopilotRunRow> = run_rows
        .into_iter()
        .map(
            |(
                run_date,
                selected_topic,
                source_tier,
                outcome,
                skip_reason,
                candidates_scanned,
                duration_ms,
            )| {
                AdminOssAutopilotRunRow {
                    run_date,
                    selected_topic: if selected_topic.is_empty() {
                        String::new()
                    } else {
                        category(&selected_topic).into()
                    },
                    source_tier: source_tier
                        .as_deref()
                        .map(source_name)
                        .unwrap_or_default()
                        .into(),
                    outcome: match outcome.as_str() {
                        "draft_ready" => "Есть черновик для проверки",
                        _ if skip_reason.is_empty() => "Подробности не сохранялись",
                        _ if skip_reason.contains("Ошибка ")
                            || skip_reason.contains("Истекло время")
                            || skip_reason.contains("Не удалось") =>
                        {
                            "Часть данных недоступна"
                        }
                        "skipped_no_quality_match" => "Подходящих репозиториев нет",
                        _ => "Не удалось выбрать свободную тему",
                    }
                    .into(),
                    lines: skip_reason
                        .lines()
                        .filter_map(|s| s.split_once(" · "))
                        .map(|(a, b)| (a.into(), b.into()))
                        .collect(),
                    duration_ms,
                    candidates_scanned,
                }
            },
        )
        .collect();

    Ok(OssReportTemplate {
        excluded,
        notice,
        autopilot_runs,
        autopilot_drafts,
    })
}

pub async fn admin_stream(
    State(state): State<AppState>,
    axum::Extension(actor): axum::Extension<super::auth::AdminSession>,
) -> Response {
    if super::admin_access::owner(actor).is_err() {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(permit) = state.chat_hub.acquire_slot() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let rx = state.chat_hub.subscribe_oss_curator();
    let stream = futures_util::stream::unfold((rx, permit), |(mut rx, permit)| async move {
        loop {
            match rx.recv().await {
                Ok(payload) => {
                    let ev = Event::default()
                        .event("oss_update")
                        .retry(Duration::from_secs(3))
                        .data(payload.as_ref());
                    return Some((Ok::<Event, std::convert::Infallible>(ev), (rx, permit)));
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
            }
        }
    });
    let mut response = Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(25)))
        .into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-cache, no-store"),
    );
    response
        .headers_mut()
        .insert("x-accel-buffering", header::HeaderValue::from_static("no"));
    response
}

pub async fn admin_check_candidate(Form(form): Form<OssCandidateForm>) -> Response {
    let repo = validate_upstream_repo_url(&form.repo_url);
    let license = validate_spdx_license(
        &form.spdx_license,
        form.license_file_present.is_some(),
        form.notice_file_present.is_some(),
    );
    let mut blockers: Vec<String> = [repo.reason, license.reason]
        .into_iter()
        .flatten()
        .collect();
    if form.commit_sha.len() != 40 || !form.commit_sha.bytes().all(|v| v.is_ascii_hexdigit()) {
        blockers.push("Укажите полный SHA коммита.".into());
    }
    let ok = repo.ok && license.ok && blockers.is_empty();
    (
        if ok {
            StatusCode::OK
        } else {
            StatusCode::UNPROCESSABLE_ENTITY
        },
        HtmlTemplate(OssAuditResultPartialTemplate {
            ok,
            heading: if ok {
                "Формат проверен"
            } else {
                "Проверьте реквизиты"
            }
            .into(),
            detail: format!(
                "{} При привязке отдельно проверим релиз, сканирование и стенд RED.",
                license.obligation_ru
            ),
            blockers,
        }),
    )
        .into_response()
}

#[derive(Deserialize)]
pub struct Binding {
    slug: String,
    checked: Option<String>,
}

// Only annotate an existing moderated release. The normal seller pipeline owns
// upload, approvals, delivery and RED. No publication or price override here.
async fn attach(
    state: &AppState,
    actor: super::auth::AdminSession,
    slug: &str,
    checked: bool,
    draft: Option<Uuid>,
    manual: Option<OssCandidateForm>,
) -> Result<Response, AppError> {
    if !checked {
        return Err(AppError::BadRequest(
            "Подтвердите сверку архива с исходниками и лицензией.".into(),
        ));
    }
    let mut tx = super::admin_access::management(state, actor).await?;
    let (url, sha, license, notice, topic, score): (String, String, String, bool, String, i16) =
        if let Some(id) = draft {
            sqlx::query_as("SELECT upstream_repo_url,upstream_commit_sha,spdx_license,notice_file_present,demand_topic,quality_score FROM oss_autopilot_drafts WHERE id=$1 AND status='draft_ready' AND license_file_present FOR UPDATE").bind(id).fetch_optional(&mut *tx).await?.ok_or(AppError::NotFound)?
        } else {
            let f = manual.ok_or(AppError::NotFound)?;
            if f.license_file_present.is_none() {
                return Err(AppError::BadRequest("Проверьте файл лицензии.".into()));
            }
            (
                f.repo_url,
                f.commit_sha,
                f.spdx_license,
                f.notice_file_present.is_some(),
                f.demand_topic_slug,
                0,
            )
        };
    let repo = crate::services::oss_curator::validate_upstream_repo_url(&url);
    if !repo.ok
        || sha.len() != 40
        || !sha.bytes().all(|x| x.is_ascii_hexdigit())
        || !crate::services::oss_curator::validate_spdx_license(&license, true, notice).ok
    {
        return Err(AppError::BadRequest(
            "Проверьте адрес, лицензию и полный SHA коммита.".into(),
        ));
    }
    let url = repo.normalized_url.ok_or(AppError::NotFound)?;
    let (mid,cid,screens):(Uuid,Uuid,i64)=sqlx::query_as("SELECT m.id,c.id,(SELECT count(*) FROM lab_screens s WHERE s.candidate_id=c.id AND octet_length(s.png)>0)
        FROM modules m JOIN release_candidates c ON c.module_id=m.id AND c.seller_id=m.seller_id AND c.version=m.current_version AND c.state='published'
        WHERE m.slug=$1 AND m.seller_id=$2 AND m.status='published' AND m.is_free AND m.price_kopecks=0 AND m.origin_kind='author'
        AND NOT EXISTS(SELECT FROM oss_repo_blocklist WHERE lower(upstream_repo_url)=lower($3))
        AND NOT EXISTS(SELECT FROM module_oss_origins WHERE module_id=m.id OR lower(upstream_repo_url)=lower($3))
        AND EXISTS(SELECT FROM release_inputs WHERE candidate_id=c.id)
        AND NOT EXISTS(SELECT FROM release_inputs i WHERE i.candidate_id=c.id AND NOT EXISTS(
          SELECT FROM current_lab_evidence ev JOIN module_releases r ON r.module_id=m.id AND r.version=m.current_version AND r.release_status='approved'
          JOIN module_release_files f ON f.release_id=r.id AND f.sha256_hex=i.sha
          JOIN lab_results l ON l.candidate_id=c.id AND l.variant=i.variant AND l.scenario='clean' AND l.details->>'passed'='true'
          WHERE ev.module_id=m.id AND ev.archive_sha256=i.sha AND r.security_scan_status='clean'))
        ORDER BY c.published_at DESC LIMIT 1 FOR UPDATE OF m,c")
        .bind(slug.trim()).bind(actor.user_id).bind(&url).fetch_optional(&mut *tx).await?
        .ok_or_else(||AppError::BadRequest("Нужен собственный бесплатный опубликованный релиз с чистым сканированием и актуальной проверкой RED. Проверьте также блок-лист и дубликаты.".into()))?;
    if screens == 0 {
        return Err(AppError::BadRequest(
            "У проверенного релиза нет снимков RED.".into(),
        ));
    }
    let screens = screens.min(32767) as i16;
    if let Some(id) = draft {
        let linked: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM oss_cards WHERE draft_id=$1 AND module_id=$2)",
        )
        .bind(id)
        .bind(mid)
        .fetch_one(&mut *tx)
        .await?;
        if !linked {
            return Err(AppError::BadRequest("Проверьте карточку модуля.".into()));
        }
        let total = score + if screens >= 2 { 50 } else { 45 };
        if sqlx::query("UPDATE oss_autopilot_drafts SET published_module_id=$2,status='published',red_lab_passed=true,red_lab_screenshots_count=$3,quality_score=$4,updated_at=now() WHERE id=$1 AND $4>=(SELECT min_quality_score FROM oss_autopilot_settings WHERE id=1)").bind(id).bind(mid).bind(screens).bind(total).execute(&mut *tx).await?.rows_affected()!=1{return Err(AppError::BadRequest("Недостаточная оценка релиза.".into()));}
    }
    sqlx::query("INSERT INTO module_oss_origins(module_id,spdx_license,upstream_provider,upstream_repo_url,upstream_author,upstream_commit_sha,license_file_present,notice_file_present,red_lab_screenshots_count,demand_topic_slug,tested_candidate,curator) VALUES($1,$2,$3,$4,$5,$6,true,$7,$8,$9,$10,$11)")
        .bind(mid).bind(license).bind(repo.provider).bind(url).bind(repo.owner).bind(sha).bind(notice).bind(screens).bind(topic).bind(cid).bind(actor.user_id).execute(&mut *tx).await?;
    sqlx::query("UPDATE modules SET origin_kind='curated_oss',updated_at=now() WHERE id=$1")
        .bind(mid)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    state.cache.bump_catalog();
    state
        .chat_hub
        .publish_storefront(StorefrontEvent::CatalogUpdated {
            epoch: state.cache.catalog_epoch(),
        });
    Ok(Redirect::to("/admin/oss-curator").into_response())
}
pub async fn admin_publish_candidate(
    State(state): State<AppState>,
    axum::Extension(actor): axum::Extension<super::auth::AdminSession>,
    headers: HeaderMap,
    Form(form): Form<OssCandidateForm>,
) -> Result<Response, AppError> {
    super::auth::require_same_origin(&state, &headers)?;
    attach(
        &state,
        actor,
        &form.slug.clone(),
        form.checked.is_some(),
        None,
        Some(form),
    )
    .await
}
pub async fn admin_publish_autopilot_draft(
    State(state): State<AppState>,
    axum::Extension(actor): axum::Extension<super::auth::AdminSession>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Form(form): Form<Binding>,
) -> Result<Response, AppError> {
    super::auth::require_same_origin(&state, &headers)?;
    attach(
        &state,
        actor,
        &form.slug,
        form.checked.is_some(),
        Some(id),
        None,
    )
    .await
}

pub async fn submit_public_claim(
    State(state): State<AppState>,
    Path(slug): Path<String>,
    headers: HeaderMap,
    Form(form): Form<PublicOssClaimForm>,
) -> Result<Response, AppError> {
    super::auth::require_same_origin(&state, &headers)?;
    let user = super::customer::current(&state, &headers)
        .await?
        .filter(|u| u.email_verified)
        .ok_or(AppError::Unauthorized)?;
    let email = user.email.ok_or(AppError::Forbidden)?;
    let token = generate_claim_token()?;
    let (claim_id,token):(Uuid,String)=sqlx::query_as("INSERT INTO oss_claim_requests(module_id,claim_kind,requester_handle,contact_email,verify_token,note,requester_id)
      SELECT m.id,$2,o.upstream_author,$3,$4,'',$5 FROM modules m JOIN module_oss_origins o ON o.module_id=m.id
      WHERE m.slug=$1 AND m.origin_kind='curated_oss' AND m.status='published' AND m.seller_id<>$5 AND $2 IN ('claim_ownership','opt_out_hide')
      ON CONFLICT(module_id,requester_id) WHERE status='pending' DO UPDATE SET verify_token=CASE WHEN oss_claim_requests.created_at<now()-interval '7 days' THEN excluded.verify_token ELSE oss_claim_requests.verify_token END,
      created_at=CASE WHEN oss_claim_requests.created_at<now()-interval '7 days' THEN now() ELSE oss_claim_requests.created_at END,
      claim_kind=excluded.claim_kind WHERE oss_claim_requests.claim_kind=excluded.claim_kind OR oss_claim_requests.created_at<now()-interval '7 days'
      RETURNING id,verify_token").bind(slug).bind(&form.claim_kind).bind(email).bind(&token).bind(user.id).fetch_optional(&state.db).await?.ok_or(AppError::EditConflict)?;
    state
        .chat_hub
        .publish_oss_curator(OssCuratorEvent::ClaimUpdated {
            id: claim_id.to_string(),
            status: "pending".to_owned(),
        });

    Ok((
        StatusCode::OK,
        HtmlTemplate(OssAuditResultPartialTemplate {
            ok: true,
            heading: format!(
                "Заявка принята ({})",
                if form.claim_kind == "opt_out_hide" {
                    "скрытие публикации"
                } else {
                    "передача в Кабинет автора"
                }
            ),
            detail: format!("Добавьте код {token} в README репозитория в течение семи дней."),
            blockers: Vec::new(),
        }),
    )
        .into_response())
}

pub async fn admin_decide_claim(
    axum::Extension(actor): axum::Extension<super::auth::AdminSession>,
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Form(form): Form<DecideClaimForm>,
) -> Result<Response, AppError> {
    let decision = match form.decision.as_str() {
        "approved_transferred" => "approved_transferred",
        "approved_hidden" => "approved_hidden",
        _ => "rejected",
    };

    super::auth::require_same_origin(&state, &headers)?;
    super::admin_access::management(&state, actor)
        .await?
        .commit()
        .await?;
    let (url,token,kind):(String,String,String)=sqlx::query_as("SELECT o.upstream_repo_url,r.verify_token,r.claim_kind FROM oss_claim_requests r JOIN module_oss_origins o ON r.module_id=o.module_id WHERE r.id=$1 AND r.status='pending'").bind(id).fetch_optional(&state.db).await?.ok_or(AppError::NotFound)?;
    if decision != "rejected"
        && ((decision == "approved_hidden") != (kind == "opt_out_hide")
            || !crate::services::oss_autopilot::proof_in_readme(&url, &token).await?)
    {
        return Err(AppError::BadRequest(
            "Проверьте тип обращения и код в README.".into(),
        ));
    }
    let mut tx = super::admin_access::management(&state, actor).await?;
    let (mid,uid):(Uuid,Uuid)=sqlx::query_as("UPDATE oss_claim_requests SET status=$2,decided_at=now(),decided_by_user_id=$3 WHERE id=$1 AND status='pending' AND verify_token=$4 AND claim_kind=$5 AND ($2='rejected' OR created_at>now()-interval '7 days') RETURNING module_id,requester_id")
    .bind(id).bind(decision).bind(actor.user_id).bind(token).bind(kind).fetch_optional(&mut *tx).await?.ok_or(AppError::EditConflict)?;
    let catalog_changed = decision != "rejected";
    let module_title: String =
        sqlx::query_scalar("SELECT title FROM modules WHERE id=$1 FOR UPDATE")
            .bind(mid)
            .fetch_one(&mut *tx)
            .await?;
    if catalog_changed {
        let changed=sqlx::query("UPDATE modules SET seller_id=CASE WHEN $3 THEN $2 ELSE seller_id END,
        origin_kind=CASE WHEN $3 THEN 'author' ELSE origin_kind END,
        status=CASE WHEN $3 THEN 'pending_review' ELSE 'archived' END, edit_revision=edit_revision+1,updated_at=now()
        WHERE id=$1 AND status='published' AND is_free AND origin_kind='curated_oss'
        AND EXISTS(SELECT FROM module_oss_origins WHERE module_id=$1 AND upstream_repo_url=$4)
        AND (NOT $3 OR (EXISTS(SELECT FROM users WHERE id=$2 AND is_seller AND seller_status='approved' AND NOT is_anonymized AND email_verified_at IS NOT NULL)
        AND NOT EXISTS(SELECT FROM module_vcs_sync WHERE module_id=$1)
        AND NOT EXISTS(SELECT FROM release_candidates WHERE module_id=$1 AND state IN ('queued','running','review','approved'))))")
        .bind(mid).bind(uid).bind(decision=="approved_transferred").bind(url).execute(&mut *tx).await?;
        if changed.rows_affected() != 1 {
            return Err(AppError::BadRequest(
                "Проверьте статус автора, карточку и активные привязки репозитория.".into(),
            ));
        }
        sqlx::query("UPDATE oss_claim_requests SET status='rejected',decided_at=now(),decided_by_user_id=$2 WHERE module_id=$1 AND status='pending'").bind(mid).bind(actor.user_id).execute(&mut *tx).await?;
    }
    let pending_count: i64 = sqlx::query_scalar(
        "SELECT count(*)::bigint FROM oss_claim_requests WHERE status = 'pending'",
    )
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;

    if catalog_changed {
        state.cache.bump_catalog();
        state
            .chat_hub
            .publish_storefront(StorefrontEvent::CatalogUpdated {
                epoch: state.cache.catalog_epoch(),
            });
    }
    state
        .chat_hub
        .publish_oss_curator(OssCuratorEvent::ClaimUpdated {
            id: id.to_string(),
            status: decision.to_owned(),
        });

    if is_htmx(&headers) {
        return Ok(HtmlTemplate(OssClaimActionPartialTemplate {
            id: id.to_string(),
            module_title,
            status: decision.to_owned(),
            pending_count,
        })
        .into_response());
    }
    Ok(Redirect::to("/admin/oss-curator").into_response())
}

#[derive(Deserialize)]
pub struct AutopilotSettingsForm {
    #[serde(default)]
    pub edit_sources: Option<String>,
    #[serde(default)]
    pub internal_demand: Option<String>,
    #[serde(default)]
    pub webmaster_gsc: Option<String>,
    #[serde(default)]
    pub free_suggest: Option<String>,
    #[serde(default)]
    pub packagist: Option<String>,
    #[serde(default)]
    pub github_gap: Option<String>,
    #[serde(default)]
    pub wordstat_api: Option<String>,
    pub daily_limit: i16,
    #[serde(default)]
    pub enabled: Option<String>,
    #[serde(default = "default_min_score")]
    pub min_quality_score: i16,
    #[serde(default = "default_run_hour")]
    pub run_hour_msk: i16,
    #[serde(default)]
    pub protect_paid_authors: Option<String>,
    #[serde(default)]
    pub wordstat_folder_id: String,
    pub auto_docs: Option<String>,
    pub copy_prompt: Option<String>,
}

fn default_min_score() -> i16 {
    70
}
fn default_run_hour() -> i16 {
    4
}

#[derive(Deserialize)]
pub struct BlocklistRemoveForm {
    pub repo_url: String,
}

pub async fn admin_save_autopilot_settings(
    axum::Extension(actor): axum::Extension<super::auth::AdminSession>,
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<AutopilotSettingsForm>,
) -> Result<Response, AppError> {
    super::auth::require_same_origin(&state, &headers)?;
    super::admin_access::owner(actor)?;
    let normalized = form.copy_prompt.as_deref().map(|s| s.replace("\r\n", "\n"));
    let copy_prompt = normalized.as_deref().map(str::trim);
    if copy_prompt == Some("") {
        return Err(AppError::BadRequest(
            "Введите задание или верните исходный текст.".into(),
        ));
    }
    if copy_prompt.is_some_and(|s| s.chars().count() > 2000 || s.contains('\0')) {
        return Err(AppError::BadRequest(
            "Сократите инструкцию до 2000 символов.".into(),
        ));
    }
    let tiers = form.edit_sources.map(|_| {
        [
            ("internal_demand", form.internal_demand),
            ("webmaster_gsc", form.webmaster_gsc),
            ("free_suggest", form.free_suggest),
            ("packagist", form.packagist),
            ("github_gap", form.github_gap),
            ("wordstat_api", form.wordstat_api),
        ]
        .into_iter()
        .filter_map(|(k, v)| v.map(|_| k.to_string()))
        .collect::<Vec<_>>()
    });
    if tiers
        .as_ref()
        .is_some_and(|t| t.iter().all(|v| v == "wordstat_api"))
    {
        return Err(AppError::BadRequest(
            "Выберите хотя бы один источник тем помимо Вордстата.".into(),
        ));
    }
    let min_score = form.min_quality_score.clamp(50, 95);
    let run_hour = form.run_hour_msk.clamp(0, 23);
    sqlx::query(
        "UPDATE oss_autopilot_settings
         SET enabled = $1,
             min_quality_score = $2,
             run_hour_msk = $3,
             protect_paid_authors = $4,
             auto_docs=CASE WHEN $8::text IS NULL THEN auto_docs ELSE $9 END,copy_prompt=coalesce($8,copy_prompt),
             wordstat_folder_id = $5,daily_limit=$6,enabled_tiers=COALESCE($7::text[],enabled_tiers),
             updated_at = statement_timestamp()
         WHERE id = 1",
    )
    .bind(form.enabled.is_some())
    .bind(min_score)
    .bind(run_hour)
    .bind(form.protect_paid_authors.is_some())
    .bind(form.wordstat_folder_id.trim())
    .bind(form.daily_limit.clamp(1, 3)).bind(tiers).bind(copy_prompt.map(|s|if s==crate::services::oss_card::DEFAULT_COPY_PROMPT {""} else {s})).bind(form.auto_docs.is_some())
    .execute(&state.db)
    .await?;

    if is_htmx(&headers) {
        return Ok(HtmlTemplate(OssAuditResultPartialTemplate {
            ok: true,
            heading: "Настройки сохранены".to_owned(),
            detail: if form.enabled.is_some() {
                format!("Ежедневно в {run_hour:02}:00 МСК · порог {min_score}/100")
            } else {
                format!("Только ручной запуск · порог {min_score}/100")
            },
            blockers: Vec::new(),
        })
        .into_response());
    }
    Ok(Redirect::to("/admin/oss-curator").into_response())
}

#[derive(Deserialize, Default)]
pub struct DiscoveryForm {
    #[serde(default)]
    focus: String,
}
pub async fn admin_run_autopilot_now(
    axum::Extension(actor): axum::Extension<super::auth::AdminSession>,
    headers: HeaderMap,
    State(state): State<AppState>,
    Form(DiscoveryForm { focus }): Form<DiscoveryForm>,
) -> Result<Response, AppError> {
    super::auth::require_same_origin(&state, &headers)?;
    // A manual run requests one new suggestion independently of the schedule.
    // Binding a release still requires a fresh factor.
    super::admin_access::owner(actor)?;

    if crate::services::oss_autopilot::focus_terms(&focus).is_none() {
        return Err(AppError::BadRequest("Выберите тему из списка".into()));
    }
    let outcome = crate::services::oss_autopilot::manual(&state, &focus, false)
        .await
        .unwrap_or_else(|_| {
            tracing::warn!("OSS manual discovery failed");
            "failed".into()
        });
    let notice = match outcome.as_str() {
        "incomplete" => "Поиск прервался. В истории указано, что не удалось проверить.",
        "busy" => "Подбор уже идёт. Повторите проверку позже.",
        "failed" => "Поиск прервался. Попробуйте ещё раз.",
        "draft_ready" => "Нашли новый модуль. Он первый в списке.",
        "skipped_all_covered" => {
            "Тема недоступна. Проверьте исключения, источники и защиту платных аналогов."
        }
        "skipped_no_quality_match" => {
            "В этой выборке нет новых подходящих модулей. Попробуйте другую тему или продолжите поиск."
        }
        _ => "",
    };
    Ok(HtmlTemplate(load_report(&state, notice.into()).await?).into_response())
}

#[derive(Deserialize)]
pub struct RejectForm {
    #[serde(default)]
    scope: String,
    #[serde(default)]
    subject: String,
    reason: String,
    #[serde(default)]
    comment: String,
    #[serde(default)]
    replace: Option<String>,
}
pub async fn admin_reject_autopilot_draft(
    axum::Extension(actor): axum::Extension<super::auth::AdminSession>,
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Form(form): Form<RejectForm>,
) -> Result<Response, AppError> {
    super::auth::require_same_origin(&state, &headers)?;
    super::admin_access::owner(actor)?;
    let reason = match form.reason.as_str() {
        "duplicate" => "Уже есть аналог",
        "outdated" => "Модуль устарел",
        "quality" => "Проблемы с качеством",
        "license" => "Есть вопросы к лицензии",
        "irrelevant" => "Не подходит каталогу",
        "other" if !form.comment.trim().is_empty() => "Другая причина",
        _ => return Err(AppError::BadRequest("Укажите причину отказа.".into())),
    };
    let comment = form
        .comment
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let reason = if comment.is_empty() {
        reason.to_string()
    } else {
        format!(
            "{reason} — {}",
            comment.chars().take(180).collect::<String>()
        )
    };
    let mut tx = state.db.begin().await?;
    let rejected: Option<(String, String)> = sqlx::query_as(
        "UPDATE oss_autopilot_drafts
         SET status = 'rejected_blocked', updated_at = statement_timestamp()
         WHERE id = $1 AND status='draft_ready'
         RETURNING title, upstream_repo_url",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;

    if let Some((_, url)) = rejected {
        if !matches!(form.scope.as_str(), "" | "repo") {
            use crate::services::oss_topics::{Engine, Policy, Rule};
            let (v, sqlx::types::Json(mut p)): (i64, sqlx::types::Json<Policy>) =
                sqlx::query_as("SELECT version,config FROM oss_topic_policy")
                    .fetch_one(&mut *tx)
                    .await?;
            let author = url
                .strip_prefix("https://github.com/")
                .unwrap_or("")
                .split('/')
                .next()
                .unwrap_or("");
            let term = form.subject.trim();
            let (name, mode, terms) = match form.scope.as_str() {
                "owner" if !author.is_empty() => (format!("@{author}"), "owner", author),
                "system" if !term.is_empty() => (format!("Система · {term}"), "strict", term),
                "topic" if !term.is_empty() => (term.to_string(), "strict", term),
                _ => {
                    return Err(AppError::BadRequest(
                        "Укажите тему или название системы.".into(),
                    ));
                }
            };
            if let Some(r) = p
                .rules
                .iter_mut()
                .find(|r| r.name.eq_ignore_ascii_case(&name))
            {
                r.mode = mode.into()
            } else {
                p.rules.push(Rule {
                    name,
                    mode: mode.into(),
                    terms: terms.into(),
                    hints: String::new(),
                });
            }
            let checked = Engine::new(p)
                .map_err(|_| AppError::BadRequest("Проверьте новое правило.".into()))?;
            super::oss_topics::save(&mut tx, v, checked.policy).await?;
        }
        sqlx::query(
            "INSERT INTO oss_repo_blocklist (upstream_repo_url, reason,blocked_by_admin_id)
             VALUES ($1,$2,$3)
             ON CONFLICT (upstream_repo_url) DO NOTHING",
        )
        .bind(&url)
        .bind(reason)
        .bind(actor.user_id)
        .execute(&mut *tx)
        .await?;
    } else {
        return Err(AppError::EditConflict);
    };

    tx.commit().await?;

    state
        .chat_hub
        .publish_oss_curator(OssCuratorEvent::DraftUpdated {
            id: id.to_string(),
            status: "rejected_blocked".to_owned(),
        });

    let notice = if form.replace.as_deref() == Some("1") {
        match crate::services::oss_autopilot::run_daily_cycle(&state)
            .await
            .as_deref()
        {
            Ok("busy") => "Модуль скрыт. Другой поиск уже идёт.",
            Ok("draft_ready") => "Модуль скрыт. Нашли замену.",
            Ok(_) => "Модуль скрыт. Новых вариантов пока нет.",
            Err(_) => "Модуль скрыт. Поиск замены прервался, попробуйте ещё раз.",
        }
    } else {
        "Модуль скрыт и больше не будет предлагаться."
    };
    if is_htmx(&headers) {
        return Ok(HtmlTemplate(load_report(&state, notice.into()).await?).into_response());
    }
    Ok(Redirect::to("/admin/oss-curator").into_response())
}

pub async fn admin_remove_blocklist_repo(
    axum::Extension(actor): axum::Extension<super::auth::AdminSession>,
    headers: HeaderMap,
    State(state): State<AppState>,
    Form(form): Form<BlocklistRemoveForm>,
) -> Result<Redirect, AppError> {
    super::auth::require_same_origin(&state, &headers)?;
    super::admin_access::owner(actor)?;
    let mut tx = state.db.begin().await?;
    let restored=sqlx::query("UPDATE oss_autopilot_drafts SET status='draft_ready',updated_at=now() WHERE upstream_repo_url=$1 AND status='rejected_blocked' AND EXISTS(SELECT FROM oss_repo_blocklist WHERE upstream_repo_url=$1)").bind(form.repo_url.trim()).execute(&mut *tx).await?;
    if restored.rows_affected() != 1 {
        return Err(AppError::EditConflict);
    }
    sqlx::query("DELETE FROM oss_repo_blocklist WHERE upstream_repo_url=$1")
        .bind(form.repo_url.trim())
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Redirect::to("/admin/oss-curator"))
}
