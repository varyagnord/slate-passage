// Import jobs can only create unpublished drafts. Never accept an owner or publication state.
use super::{
    auth::{AdminSession, require_same_origin},
    media::{clean_listing_html as clean_editor_html, seller_id},
    seller_products::{ProductForm, persist},
};
use crate::{
    error::AppError,
    services::chat_hub::UserLiveEvent,
    state::AppState,
};
use axum::{
    Extension, Json,
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse},
};
use miropencart_templates::{TransferSourceSummary, TransferSourcesPartialTemplate};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Acquire, types::Json as DbJson};
use std::{collections::HashMap, time::Duration};
use uuid::Uuid;

fn bad(msg: &str) -> AppError {
    AppError::BadRequest(msg.into())
}
fn canonical(raw: &str) -> Option<String> {
    let mut url = url::Url::parse(raw.trim()).ok()?;
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.host_str()?.len() > 200
        || url.fragment().is_some()
        || url.as_str().len() > 350
    {
        return None;
    }
    if let Some(host) = url.host_str().map(str::to_ascii_lowercase) {
        if host == "www.liveopencart.ru" {
            let _ = url.set_host(Some("liveopencart.ru"));
        } else if host == "www.prodelo.biz" {
            let _ = url.set_host(Some("prodelo.biz"));
        } else if host == "www.opencartforum.com" {
            let _ = url.set_host(Some("opencartforum.com"));
        } else if host == "opencart.com" {
            let _ = url.set_host(Some("www.opencart.com"));
        }
    }
    if url.host_str() == Some("www.opencart.com") && url.path() == "/index.php" {
        let mut route_ok = false;
        let mut member: Option<String> = None;
        for (k, v) in url.query_pairs() {
            match k.as_ref() {
                "route" if v == "marketplace/extension" => route_ok = true,
                "filter_member" => {
                    let trimmed = v.trim();
                    let collapsed = trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
                    if (2..=80).contains(&collapsed.len())
                        && collapsed
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"_-. ".contains(&b))
                        && collapsed != ".."
                        && !collapsed.contains("..")
                    {
                        member = Some(collapsed.replace(' ', "%20"));
                    } else {
                        return None;
                    }
                }
                "page" | "sort" | "order" | "limit" | "filter_license" | "filter_download_id" => {}
                _ => return None,
            }
        }
        return if let (true, Some(m)) = (route_ok, member) {
            Some(format!(
                "https://www.opencart.com/index.php?route=marketplace/extension&filter_member={m}"
            ))
        } else {
            None
        };
    }
    if url.query().is_some() {
        return None;
    }
    let mut path = url.path().trim_end_matches('/').to_owned();
    if path.contains('%') || path.contains("//") || path.contains("..") {
        return None;
    }
    if url.host_str() == Some("opencartforum.com") {
        if let Some(stripped) = path.strip_suffix("/content") {
            path = stripped.to_owned();
        }
    }
    url.set_path(&path);
    Some(url.to_string())
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Action {
    Claim {
        address: String,
    },
    Cancel {
        batch: Uuid,
    },
    Revoke {
        id: Uuid,
    },
    Dismiss {
        id: Uuid,
    },
    Start {
        source: Option<Uuid>,
        rights: bool,
        #[serde(default)]
        batch_id: Option<Uuid>,
        rows: Vec<Item>,
    },
}
#[derive(Deserialize)]
pub struct Item {
    external_id: Option<String>,
    #[serde(default)]
    import_images: Vec<String>,
    #[serde(default)]
    import_media: bool,
    #[serde(default)]
    generate_branded_cover: bool,
    #[serde(default)]
    enrich_factual: bool,
    #[serde(default)]
    ai_seo_rewrite: bool,
    #[serde(flatten)]
    form: ProductForm,
}
pub async fn submit(
    State(s): State<AppState>,
    h: HeaderMap,
    Json(action): Json<Action>,
) -> Result<Json<Value>, AppError> {
    require_same_origin(&s, &h)?;
    let seller = seller_id(&s, &h).await?;
    let mut tx = s.db.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,153))")
        .bind(seller.to_string())
        .execute(&mut *tx)
        .await?;
    match action {
        Action::Claim { address } => {
            let address = canonical(&address)
                .ok_or_else(|| bad("Укажите открытый HTTPS-адрес без параметров."))?;
            let count: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM import_sources WHERE seller=$1 AND (phase='pending' OR created>now()-interval '1 hour')",
            )
            .bind(seller)
            .fetch_one(&mut *tx)
            .await?;
            if count >= 5 {
                return Err(bad("Дождитесь проверки предыдущих заявок."));
            }
            let inserted: Option<(Uuid, String)> = sqlx::query_as(
                "INSERT INTO import_sources(seller,address) VALUES($1,$2)
                 ON CONFLICT(seller,address) DO UPDATE
                 SET phase='pending',created=now(),challenge=NULL,expires=NULL,proved_at=NULL,reason=NULL
                 WHERE import_sources.phase='revoked'
                 RETURNING id, phase",
            )
            .bind(seller)
            .bind(&address)
            .fetch_optional(&mut *tx)
            .await?;
            let claim_state = if inserted.is_some() { "created" } else { "exists" };
            tx.commit().await?;
            WAKE.notify_one();
            if let Some((src_id, src_phase)) = inserted {
                s.chat_hub.publish_user_live(
                    seller,
                    UserLiveEvent::ImportSourceUpdated {
                        id: src_id.to_string(),
                        address,
                        phase: src_phase,
                        proved: false,
                        reason: String::new(),
                    },
                );
            }
            return Ok(Json(json!({"ok":true,"claim_state":claim_state})));
        }
        Action::Revoke { id } => {
            // PostgreSQL 19 RETURNING OLD / NEW confirms a real state transition before publishing WS.
            let revoked: Option<(String, String, String)> = sqlx::query_as(
                "UPDATE import_sources SET phase='revoked',reviewed=now(),reviewer=$2,reason='Отозван автором'
                 WHERE id=$1 AND seller=$2 AND phase<>'revoked'
                 RETURNING OLD.phase, NEW.phase, address",
            )
            .bind(id)
            .bind(seller)
            .fetch_optional(&mut *tx)
            .await?;
            tx.commit().await?;
            WAKE.notify_one();
            if let Some((old_phase, new_phase, address)) = revoked
                && old_phase != new_phase
            {
                s.chat_hub.publish_user_live(
                    seller,
                    UserLiveEvent::ImportSourceUpdated {
                        id: id.to_string(),
                        address,
                        phase: new_phase,
                        proved: false,
                        reason: "Отозван автором".to_owned(),
                    },
                );
            }
            return Ok(Json(json!({"ok":true})));
        }
        Action::Dismiss { id } => {
            let dismissed_addr: Option<String> = sqlx::query_scalar(
                "DELETE FROM import_sources WHERE id=$1 AND seller=$2 AND phase='revoked' RETURNING address",
            )
            .bind(id)
            .bind(seller)
            .fetch_optional(&mut *tx)
            .await?;
            tx.commit().await?;
            if let Some(address) = dismissed_addr {
                s.chat_hub.publish_user_live(
                    seller,
                    UserLiveEvent::ImportSourceUpdated {
                        id: id.to_string(),
                        address,
                        phase: "dismissed".to_owned(),
                        proved: false,
                        reason: String::new(),
                    },
                );
            }
            return Ok(Json(json!({"ok":true})));
        }
        Action::Cancel { batch } => {
            let done = sqlx::query("UPDATE import_rows SET phase='cancelled',payload=NULL WHERE seller=$1 AND batch=$2 AND phase='queued'")
                .bind(seller)
                .bind(batch)
                .execute(&mut *tx)
                .await?;
            let affected = done.rows_affected();
            tx.commit().await?;
            WAKE.notify_one();
            if affected > 0 {
                broadcast_import_snapshot(
                    &s,
                    seller,
                    batch,
                    "",
                    "cancelled",
                    None,
                    "Остаток партии снят с очереди.",
                    true,
                )
                .await;
            }
            return Ok(Json(json!({"ok":true,"cancelled":affected})));
        }
        Action::Start {
            source,
            rights,
            batch_id,
            rows,
        } => {
            if !rights || rows.is_empty() || rows.len() > 120 {
                return Err(bad("Проверьте права и количество карточек (до 120 за партию)."));
            }
            if let Some(id) = source {
                sqlx::query_scalar::<_,Uuid>("SELECT id FROM import_sources WHERE id=$1 AND seller=$2 AND phase='verified' FOR SHARE").bind(id).bind(seller).fetch_optional(&mut *tx).await?.ok_or(AppError::Forbidden)?;
            }
            let count:i64=sqlx::query_scalar("SELECT count(*) FROM import_rows WHERE seller=$1 AND accepted_at>now()-interval '1 hour'").bind(seller).fetch_one(&mut *tx).await?;
            if count + rows.len() as i64 > 300 {
                return Err(bad("Можно обработать до 300 карточек в час."));
            }
            let batch = if let Some(requested_batch) = batch_id {
                // Two sellers may concurrently submit the same new client-generated UUID.
                sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,155))")
                    .bind(requested_batch.to_string())
                    .execute(&mut *tx)
                    .await?;
                let (own_rows, foreign_rows): (i64, i64) = sqlx::query_as(
                    "SELECT count(*) FILTER (WHERE seller=$1), count(*) FILTER (WHERE seller<>$1) FROM import_rows WHERE batch=$2",
                )
                .bind(seller)
                .bind(requested_batch)
                .fetch_one(&mut *tx)
                .await?;
                if foreign_rows > 0 {
                    return Err(AppError::Forbidden);
                }
                if own_rows + rows.len() as i64 > 120 {
                    return Err(bad("В одной партии допускается до 120 карточек."));
                }
                requested_batch
            } else {
                Uuid::now_v7()
            };
            let mut prepared = Vec::with_capacity(rows.len());
            for Item {
                external_id,
                import_images,
                import_media,
                generate_branded_cover,
                enrich_factual,
                ai_seo_rewrite,
                mut form,
            } in rows
            {
                form.featured = None;
                let key = external_id.as_deref().unwrap_or(&form.slug).trim();
                if key.is_empty()
                    || key.len() > 180
                    || form.title.len() > 640
                    || key.chars().any(char::is_control)
                {
                    return Err(bad("Проверьте идентификаторы и названия."));
                }
                let queued_images: Vec<String> = if import_media {
                    import_images
                        .into_iter()
                        .filter(|u| super::live_catalog::is_allowed_image_url(u))
                        .take(8)
                        .collect()
                } else {
                    Vec::new()
                };
                let changelog_preview = form
                    .changelog_md
                    .as_deref()
                    .unwrap_or_default()
                    .replace('\0', "")
                    .chars()
                    .take(16_000)
                    .collect::<String>();
                prepared.push(json!({
                    "key": key, "title": form.title, "payload": form,
                    "images": queued_images, "changelog": changelog_preview,
                    "cover": generate_branded_cover && import_media, "enrich": enrich_factual,
                    "ai_seo": ai_seo_rewrite,
                }));
            }
            sqlx::query(
                "INSERT INTO import_rows(
                    batch,seller,source_id,external_id,title,payload,source_images,changelog_md,
                    generate_branded_cover,enrich_factual,ai_seo_rewrite,ai_seo_status
                 )
                 SELECT $1,$2,$3,r->>'key',r->>'title',r->'payload',r->'images',r->>'changelog',
                        (r->>'cover')::boolean,(r->>'enrich')::boolean,
                        COALESCE((r->>'ai_seo')::boolean,false),
                        CASE WHEN COALESCE((r->>'ai_seo')::boolean,false) THEN 'queued' ELSE 'skipped' END
                 FROM jsonb_array_elements($4) WITH ORDINALITY AS input(r,pos)
                 ORDER BY pos",
            )
            .bind(batch)
            .bind(seller)
            .bind(source)
            .bind(DbJson(prepared))
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            WAKE.notify_one();
            broadcast_import_snapshot(
                &s,
                seller,
                batch,
                "",
                "queued",
                None,
                "",
                false,
            )
            .await;
            return Ok(Json(json!({"ok":true,"batch":batch})));
        }
    }
}
pub async fn history(
    State(s): State<AppState>,
    h: HeaderMap,
) -> Result<axum::response::Response, AppError> {
    let seller = seller_id(&s, &h).await?;
    let (sources, rows) = tokio::try_join!(
        async {
            sqlx::query_scalar::<_, Value>(
                "SELECT jsonb_build_object('id',id,'address',address,'phase',phase,'proved',proved_at IS NOT NULL,'reason',coalesce(reason,''),'token',CASE WHEN expires>now() AND phase='pending' THEN challenge END) FROM import_sources WHERE seller=$1 ORDER BY created DESC",
            )
            .bind(seller)
            .fetch_all(&s.db)
            .await
        },
        async {
            sqlx::query_scalar::<_, Value>(
                "SELECT jsonb_build_object(
                    'batch',r.batch,
                    'title',r.title,
                    'phase',r.phase,
                    'notice',r.notice,
                    'module',m.id,
                    'media_imported',r.media_imported_count,
                    'media_total',COALESCE(jsonb_array_length(r.source_images),0),
                    'branded_cover',r.branded_cover_url IS NOT NULL,
                    'enrich_factual',r.enrich_factual,
                    'ai_seo_status',r.ai_seo_status,
                    'ai_seo_uniqueness',(r.ai_seo_report->>'uniqueness_pct')::int,
                    'accepted_at',EXTRACT(EPOCH FROM r.accepted_at)::bigint
                 )
                 FROM import_rows r
                 LEFT JOIN modules m ON m.id=r.module_id AND m.seller_id=r.seller
                 WHERE r.seller=$1
                 ORDER BY r.id DESC
                 LIMIT 240",
            )
            .bind(seller)
            .fetch_all(&s.db)
            .await
        }
    )?;
    let active = summarize_active_import(&rows);
    Ok(super::session::no_store(Json(
        json!({"sources":sources,"rows":rows,"active":active}),
    )))
}

fn summarize_active_import(rows: &[Value]) -> Value {
    let Some(active_batch) = rows
        .iter()
        .find(|r| r.get("phase").and_then(Value::as_str) == Some("queued"))
        .and_then(|r| r.get("batch").and_then(Value::as_str))
    else {
        return Value::Null;
    };
    let mut total: i64 = 0;
    let mut saved: i64 = 0;
    let mut queued: i64 = 0;
    let mut cancelled: i64 = 0;
    let mut warnings: i64 = 0;
    let mut media_imported: i64 = 0;
    let mut media_total: i64 = 0;
    let mut started_at: i64 = i64::MAX;
    for r in rows {
        if r.get("batch").and_then(Value::as_str) != Some(active_batch) {
            continue;
        }
        total += 1;
        let phase = r.get("phase").and_then(Value::as_str).unwrap_or("");
        match phase {
            "queued" => queued += 1,
            "cancelled" => cancelled += 1,
            _ => saved += 1,
        }
        let notice = r.get("notice").and_then(Value::as_str).unwrap_or("").trim();
        if !notice.is_empty() && phase != "cancelled" {
            warnings += 1;
        }
        let mi = r.get("media_imported").and_then(Value::as_i64).unwrap_or(0).max(0);
        let mt = r.get("media_total").and_then(Value::as_i64).unwrap_or(0).max(mi);
        media_imported += mi;
        media_total += mt;
        if let Some(ts) = r.get("accepted_at").and_then(Value::as_i64) {
            started_at = started_at.min(ts);
        }
    }
    let processed = saved + cancelled;
    let row_ratio = processed as f64 / (total.max(1) as f64);
    let media_ratio = if media_total > 0 {
        (media_imported as f64 / media_total as f64).min(1.0)
    } else {
        row_ratio
    };
    let percent = if queued > 0 {
        (15.0 + (row_ratio * 0.85 + media_ratio * 0.15) * 83.0)
            .round()
            .clamp(15.0, 98.0) as i64
    } else {
        100
    };
    json!({
        "batch": active_batch,
        "total": total,
        "processed": processed,
        "saved": saved,
        "queued": queued,
        "cancelled": cancelled,
        "warnings": warnings,
        "media_imported": media_imported,
        "media_total": media_total,
        "percent": percent,
        "started_at": if started_at == i64::MAX { Value::Null } else { json!(started_at) }
    })
}

pub(crate) fn esc_html(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

pub(crate) async fn broadcast_import_snapshot(
    state: &AppState,
    seller: Uuid,
    batch: Uuid,
    last_title: &str,
    last_phase: &str,
    last_module: Option<Uuid>,
    last_notice: &str,
    emit_finished: bool,
) {
    let stats = sqlx::query_as::<_, (i64, i64, i64, i64, i64, i64, i64, i64, i64, Option<i64>)>(
        "SELECT
            count(*)::bigint,
            count(*) FILTER (WHERE phase NOT IN ('queued', 'cancelled'))::bigint,
            count(*) FILTER (WHERE phase = 'queued')::bigint,
            count(*) FILTER (WHERE phase = 'cancelled')::bigint,
            count(*) FILTER (WHERE phase <> 'cancelled' AND btrim(coalesce(notice, '')) <> '')::bigint,
            coalesce(sum(greatest(0, coalesce(media_imported_count, 0))), 0)::bigint,
            coalesce(sum(greatest(greatest(0, coalesce(media_imported_count, 0)), coalesce(jsonb_array_length(source_images), 0))), 0)::bigint,
            count(*) FILTER (WHERE ai_seo_status IN ('applied', 'needs_review', 'failed'))::bigint,
            count(*) FILTER (WHERE ai_seo_rewrite)::bigint,
            min(EXTRACT(EPOCH FROM accepted_at)::bigint)
         FROM import_rows
         WHERE seller = $1 AND batch = $2",
    )
    .bind(seller)
    .bind(batch)
    .fetch_optional(&state.db)
    .await;
    let Ok(Some((total, saved, queued, cancelled, warnings, media_imported, media_total, ai_seo_done, ai_seo_total, started_at))) = stats else {
        return;
    };
    if total == 0 {
        return;
    }
    let processed = saved + cancelled;
    let row_ratio = processed as f64 / (total.max(1) as f64);
    let media_ratio = if media_total > 0 {
        (media_imported as f64 / media_total as f64).min(1.0)
    } else {
        row_ratio
    };
    let percent = if queued > 0 {
        (15.0 + (row_ratio * 0.85 + media_ratio * 0.15) * 83.0)
            .round()
            .clamp(15.0, 98.0) as i64
    } else {
        100
    };
    let batch_str = batch.to_string();
    state.chat_hub.publish_user_live(
        seller,
        UserLiveEvent::ImportProgress {
            batch: batch_str.clone(),
            total,
            processed,
            saved,
            queued,
            cancelled,
            warnings,
            media_imported,
            media_total,
            ai_seo_done,
            ai_seo_total,
            percent,
            started_at,
            last_title: last_title.chars().take(160).collect(),
            last_phase: last_phase.to_owned(),
            last_module: last_module.map(|m| m.to_string()),
            last_notice: last_notice.chars().take(240).collect(),
        },
    );
    if queued == 0 && emit_finished {
        state.chat_hub.publish_user_live(
            seller,
            UserLiveEvent::ImportFinished {
                batch: batch_str,
                total,
                saved,
                cancelled,
                warnings,
                media_imported,
            },
        );
        let (kind, title) = if cancelled > 0 && saved == 0 {
            ("info", "Импорт партии остановлен.".to_owned())
        } else if warnings > 0 {
            (
                "warn",
                format!("Импорт завершён: {saved} из {total} черновиков, предупреждений: {warnings}."),
            )
        } else {
            (
                "success",
                format!("Импорт завершён: {saved} черновиков готовы к проверке."),
            )
        };
        state.chat_hub.publish_user_live(
            seller,
            UserLiveEvent::ToastNotice {
                kind: kind.to_owned(),
                title,
                href: "/seller/transfer".to_owned(),
            },
        );
    }
}

#[derive(Deserialize)]
pub struct HistoryFragmentQuery {
    #[serde(default)]
    filter: Option<String>,
}

#[derive(sqlx::FromRow)]
struct HistoryFragRow {
    batch: Uuid,
    title: String,
    phase: String,
    notice: String,
    module_id: Option<Uuid>,
    media_imported: i32,
    media_total: i64,
    branded_cover: bool,
    enrich_factual: bool,
    ai_seo_status: String,
    ai_seo_uniqueness: Option<i32>,
    accepted_at: i64,
    accepted_hm: String,
}

fn format_eta_ru(sec: i64) -> String {
    if sec <= 0 {
        return String::new();
    }
    if sec < 5 {
        return "почти готово".into();
    }
    if sec < 60 {
        let r = if sec <= 15 { sec } else { ((sec + 2) / 5) * 5 };
        return format!("~{r} сек");
    }
    let mins = sec / 60;
    let rem = ((sec % 60 + 5) / 10) * 10;
    if rem >= 60 {
        format!("~{} мин", mins + 1)
    } else if rem == 0 || mins >= 5 {
        format!("~{mins} мин")
    } else {
        format!("~{mins} мин {rem} сек")
    }
}

pub async fn history_fragment(
    State(s): State<AppState>,
    h: HeaderMap,
    Query(q): Query<HistoryFragmentQuery>,
) -> Result<axum::response::Response, AppError> {
    let seller = seller_id(&s, &h).await?;
    let filter = match q.filter.as_deref().unwrap_or("all") {
        "warnings" => "warnings",
        "queued" => "queued",
        "saved" => "saved",
        _ => "all",
    };
    let rows: Vec<HistoryFragRow> = sqlx::query_as(
        "SELECT
            r.batch,
            r.title,
            r.phase,
            coalesce(r.notice, '') AS notice,
            m.id AS module_id,
            greatest(0, coalesce(r.media_imported_count, 0))::int4 AS media_imported,
            COALESCE(jsonb_array_length(r.source_images), 0)::bigint AS media_total,
            (r.branded_cover_url IS NOT NULL) AS branded_cover,
            r.enrich_factual,
            coalesce(r.ai_seo_status, 'skipped') AS ai_seo_status,
            (r.ai_seo_report->>'uniqueness_pct')::int4 AS ai_seo_uniqueness,
            EXTRACT(EPOCH FROM r.accepted_at)::bigint AS accepted_at,
            to_char(r.accepted_at AT TIME ZONE 'Europe/Moscow', 'HH24:MI') AS accepted_hm
         FROM import_rows r
         LEFT JOIN modules m ON m.id = r.module_id AND m.seller_id = r.seller
         WHERE r.seller = $1
         ORDER BY r.id DESC
         LIMIT 240",
    )
    .bind(seller)
    .fetch_all(&s.db)
    .await?;

    let total_rows = rows.len();
    let total_warnings = rows
        .iter()
        .filter(|r| !r.notice.trim().is_empty() && r.phase != "cancelled")
        .count();
    let total_queued = rows.iter().filter(|r| r.phase == "queued").count();

    let mut groups: std::collections::BTreeMap<Uuid, Vec<&HistoryFragRow>> =
        std::collections::BTreeMap::new();
    for r in &rows {
        groups.entry(r.batch).or_default().push(r);
    }
    let mut ordered_groups: Vec<(Uuid, Vec<&HistoryFragRow>, i64)> = groups
        .into_iter()
        .map(|(batch, items)| {
            let started = items.iter().map(|r| r.accepted_at).min().unwrap_or(0);
            (batch, items, started)
        })
        .collect();
    ordered_groups.sort_by(|a, b| b.2.cmp(&a.2));

    let now_sec = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    let mut out = format!(
        r#"<div id="import-history-fragment" class="space-y-3" data-history-batches data-history-filter="{filter}" data-total-rows="{total_rows}" data-total-warnings="{total_warnings}" data-total-queued="{total_queued}">"#
    );

    let mut rendered_cards = 0usize;
    for (idx, (batch, items, started_at)) in ordered_groups.iter().enumerate() {
        let mut saved: i64 = 0;
        let mut queued: i64 = 0;
        let mut cancelled: i64 = 0;
        let mut warnings: i64 = 0;
        let mut media_imported: i64 = 0;
        let mut media_total: i64 = 0;
        for r in items {
            match r.phase.as_str() {
                "queued" => queued += 1,
                "cancelled" => cancelled += 1,
                _ => saved += 1,
            }
            if !r.notice.trim().is_empty() && r.phase != "cancelled" {
                warnings += 1;
            }
            let mi = r.media_imported as i64;
            let mt = r.media_total.max(mi);
            media_imported += mi;
            media_total += mt;
        }
        let filtered: Vec<&&HistoryFragRow> = items
            .iter()
            .filter(|r| {
                let is_warn = !r.notice.trim().is_empty() && r.phase != "cancelled";
                match filter {
                    "warnings" => is_warn,
                    "queued" => r.phase == "queued",
                    "saved" => r.phase == "saved" && !is_warn,
                    _ => true,
                }
            })
            .collect();
        if filter != "all" && filtered.is_empty() {
            continue;
        }
        rendered_cards += 1;
        let total = items.len() as i64;
        let processed = saved + cancelled;
        let row_ratio = processed as f64 / (total.max(1) as f64);
        let media_ratio = if media_total > 0 {
            (media_imported as f64 / media_total as f64).min(1.0)
        } else {
            row_ratio
        };
        let percent = if queued > 0 {
            (15.0 + (row_ratio * 0.85 + media_ratio * 0.15) * 83.0)
                .round()
                .clamp(15.0, 98.0) as i64
        } else {
            100
        };
        let eta_sec = if queued > 0 {
            let elapsed = (now_sec - *started_at).max(1);
            let per_item = if processed >= 2 {
                (elapsed as f64 / processed as f64).clamp(0.35, 25.0)
            } else {
                1.4
            };
            let media_rem = (media_total - media_imported).max(0) as f64;
            ((queued as f64 * per_item) + (media_rem * 0.25).min(queued as f64 * 1.2))
                .round()
                .max(1.0) as i64
        } else {
            0
        };
        let stage = if queued > 0 {
            "processing"
        } else if cancelled > 0 && saved == 0 {
            "cancelled"
        } else {
            "done"
        };
        let open_attr = if idx == 0 || queued > 0 || filter != "all" {
            " open"
        } else {
            ""
        };
        let time_hm = items
            .iter()
            .min_by_key(|r| r.accepted_at)
            .map(|r| r.accepted_hm.as_str())
            .unwrap_or("—");
        let head = if queued > 0 {
            format!("Партия от {time_hm} МСК · обработано {processed} из {total} ({percent}%)")
        } else if stage == "cancelled" {
            format!("Партия от {time_hm} МСК · отменена ({cancelled} из {total})")
        } else {
            format!("Партия от {time_hm} МСК · готово {saved} из {total}")
        };
        let mut meta_parts: Vec<String> = Vec::new();
        if queued > 0 {
            meta_parts.push(format!("в очереди: {queued}"));
        }
        if warnings > 0 {
            meta_parts.push(format!("предупреждений: {warnings}"));
        }
        if media_total > 0 {
            meta_parts.push(format!("AVIF: {media_imported}/{media_total}"));
        }
        if queued > 0 && eta_sec > 0 {
            meta_parts.push(format!("осталось {}", format_eta_ru(eta_sec)));
        }
        let meta_text = if meta_parts.is_empty() {
            "Все строки обработаны без замечаний".to_owned()
        } else {
            meta_parts.join(" · ")
        };
        let scale = format!("{:.3}", percent as f64 / 100.0);
        let batch_id = batch.to_string();
        let cancel_btn = if queued > 0 {
            format!(
                r#"<button type="button" class="import-tracker-cancel" data-cancel-batch="{batch_id}">Отменить остаток</button>"#
            )
        } else {
            String::new()
        };
        out.push_str(&format!(
            r#"<details id="import-batch-{batch_id}" class="import-batch-card" data-state="{stage}"{open_attr}><summary class="import-batch-summary"><div class="min-w-0 flex-1"><strong>{head}</strong><div class="import-batch-meta">{meta}</div><div class="import-batch-mini-track"><div class="import-batch-mini-fill" style="transform:scaleX({scale})"></div></div></div>{cancel_btn}</summary><ul class="import-batch-rows">"#,
            head = esc_html(&head),
            meta = esc_html(&meta_text),
        ));
        for r in filtered {
            let is_warn = !r.notice.trim().is_empty() && r.phase != "cancelled";
            let status_base = if !r.notice.trim().is_empty() {
                r.notice.as_str()
            } else {
                match r.phase.as_str() {
                    "queued" => "В очереди",
                    "saved" => "Черновик создан",
                    "cancelled" => "Отменено",
                    other => other,
                }
            };
            let mut status_full = status_base.to_owned();
            if r.media_imported > 0 {
                if r.media_total > r.media_imported as i64 {
                    status_full.push_str(&format!(" · AVIF: {}/{}", r.media_imported, r.media_total));
                } else {
                    status_full.push_str(&format!(" · AVIF: {}", r.media_imported));
                }
            } else if r.media_total > 0 && r.phase == "queued" {
                status_full.push_str(&format!(" · AVIF в очереди: {}", r.media_total));
            }
            if r.branded_cover {
                status_full.push_str(" · Обложка 1280×720");
            }
            if r.enrich_factual && r.phase == "saved" {
                status_full.push_str(" · Факты + FAQ");
            }
            if r.phase == "saved" {
                match r.ai_seo_status.as_str() {
                    "applied" => {
                        if let Some(u) = r.ai_seo_uniqueness {
                            status_full.push_str(&format!(" · SEO-ИИ ✓ ({u}%)"));
                        } else {
                            status_full.push_str(" · SEO-ИИ ✓");
                        }
                    }
                    "needs_review" => status_full.push_str(" · SEO-ИИ: проверить"),
                    "queued" => status_full.push_str(" · SEO-ИИ в очереди"),
                    "reverted" => status_full.push_str(" · SEO-ИИ: возвращён оригинал"),
                    _ => {}
                }
            }
            let tone = if is_warn {
                "warn"
            } else {
                match r.phase.as_str() {
                    "queued" => "queued",
                    "cancelled" => "cancelled",
                    _ => "saved",
                }
            };
            let actions_html = if let Some(mid) = r.module_id {
                format!(
                    r#"<div class="flex flex-wrap items-center gap-2 shrink-0"><button type="button" class="admin-link" data-vcs-connect-module="{mid}" title="Подключить синхронизацию релизов и docs/ с GitHub / GitLab">GitHub</button><a class="admin-link shrink-0" href="/seller/modules/{mid}">Открыть →</a></div>"#
                )
            } else {
                String::new()
            };
            let data_mod = r
                .module_id
                .map(|m| format!(r#" data-history-module-id="{m}" data-history-module-title="{}""#, esc_html(&r.title)))
                .unwrap_or_default();
            out.push_str(&format!(
                r#"<li class="import-batch-row"{data_mod}><div class="min-w-0 flex-1"><span class="font-medium wrap-anywhere">{title}</span><div class="import-row-status" data-tone="{tone}">{status}</div></div>{actions_html}</li>"#,
                title = esc_html(&r.title),
                status = esc_html(&status_full),
            ));
        }
        out.push_str("</ul></details>");
    }
    if rendered_cards == 0 && total_rows > 0 {
        out.push_str(r#"<p class="text-sm text-(--muted) py-2">По выбранному фильтру строк нет.</p>"#);
    }
    out.push_str("</div>");
    Ok(super::session::no_store(Html(out)))
}

#[derive(sqlx::FromRow)]
struct ConciergeFragRow {
    profile_url: String,
    estimated_modules: i16,
    status: String,
}

pub async fn concierge_fragment(
    State(s): State<AppState>,
    h: HeaderMap,
) -> Result<axum::response::Response, AppError> {
    let seller = seller_id(&s, &h).await?;
    let requests: Vec<ConciergeFragRow> = sqlx::query_as(
        "SELECT profile_url, estimated_modules, status
         FROM import_concierge_requests
         WHERE seller_id = $1
         ORDER BY created_at DESC
         LIMIT 20",
    )
    .bind(seller)
    .fetch_all(&s.db)
    .await?;
    let mut out = String::from(r#"<ul id="import-concierge-list" class="space-y-2 text-sm" data-concierge-list>"#);
    for req in requests {
        let badge = match req.status.as_str() {
            "new" => "Принята в работу",
            "in_progress" => "Переносим",
            "completed" => "Готово",
            "cancelled" => "Отменена",
            other => other,
        };
        out.push_str(&format!(
            r#"<li class="border-t py-2 wrap-anywhere">{} · ~{} мод. · {}</li>"#,
            esc_html(&req.profile_url),
            req.estimated_modules,
            esc_html(badge),
        ));
    }
    out.push_str("</ul>");
    Ok(super::session::no_store(Html(out)))
}

#[derive(Deserialize)]
pub struct ConciergeRequestInput {
    profile_url: String,
    #[serde(default = "default_estimated_modules")]
    estimated_modules: i16,
    #[serde(default = "default_true")]
    include_covers: bool,
    #[serde(default = "default_true")]
    include_docs: bool,
    #[serde(default = "default_true")]
    include_faq: bool,
    #[serde(default)]
    notes: String,
}

fn default_estimated_modules() -> i16 {
    10
}

fn default_true() -> bool {
    true
}

pub async fn concierge_list(
    State(s): State<AppState>,
    h: HeaderMap,
) -> Result<axum::response::Response, AppError> {
    let seller = seller_id(&s, &h).await?;
    let requests: Vec<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object(
            'id', id,
            'profile_url', profile_url,
            'estimated_modules', estimated_modules,
            'include_covers', include_covers,
            'include_docs', include_docs,
            'include_faq', include_faq,
            'notes', notes,
            'status', status,
            'created_at', created_at
         )
         FROM import_concierge_requests
         WHERE seller_id = $1
         ORDER BY created_at DESC
         LIMIT 20",
    )
    .bind(seller)
    .fetch_all(&s.db)
    .await?;
    Ok(super::session::no_store(Json(json!({ "requests": requests }))))
}

pub async fn concierge_create(
    State(s): State<AppState>,
    h: HeaderMap,
    Json(input): Json<ConciergeRequestInput>,
) -> Result<axum::response::Response, AppError> {
    require_same_origin(&s, &h)?;
    let seller = seller_id(&s, &h).await?;
    let profile_url = canonical(&input.profile_url)
        .ok_or_else(|| bad("Укажите открытый HTTPS-адрес профиля автора без параметров."))?;
    if !(1..=500).contains(&input.estimated_modules) {
        return Err(bad("Укажите ориентировочное количество модулей (от 1 до 500)."));
    }
    let notes = input.notes.trim().replace('\0', "");
    if notes.chars().count() > 1000 {
        return Err(bad("Комментарий должен быть не длиннее 1 000 символов."));
    }
    let recent: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM import_concierge_requests
         WHERE seller_id = $1 AND created_at > now() - interval '24 hours'",
    )
    .bind(seller)
    .fetch_one(&s.db)
    .await?;
    if recent >= 3 {
        return Err(bad("Лимит заявок на консьерж-перенос: до 3 в сутки."));
    }
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO import_concierge_requests(
            seller_id, profile_url, estimated_modules, include_covers, include_docs, include_faq, notes
         )
         VALUES ($1,$2,$3,$4,$5,$6,$7)
         RETURNING id",
    )
    .bind(seller)
    .bind(&profile_url)
    .bind(input.estimated_modules)
    .bind(input.include_covers)
    .bind(input.include_docs)
    .bind(input.include_faq)
    .bind(&notes)
    .fetch_one(&s.db)
    .await?;
    Ok(super::session::no_store(Json(json!({
        "ok": true,
        "id": id,
        "status": "new",
    }))))
}

const ALLOWED_DIFF_FIELDS: &[&str] = &["price", "summary", "content", "specs", "changelog_md"];
const ALLOWED_LINK_SOURCES: &[&str] = &["liveopencart", "prodelo", "opencartforum", "opencartcom"];

fn is_valid_diff_field(field: &str) -> bool {
    ALLOWED_DIFF_FIELDS.contains(&field)
}

#[derive(Deserialize)]
pub struct ApplyDiffInput {
    module_id: Uuid,
    fields: Vec<String>,
    price: Option<String>,
    summary: Option<String>,
    content: Option<String>,
    specs: Option<Vec<i64>>,
    changelog_md: Option<String>,
    source_kind: Option<String>,
    external_id: Option<String>,
    source_url: Option<String>,
}

pub async fn apply_diff(
    State(s): State<AppState>,
    h: HeaderMap,
    Json(input): Json<ApplyDiffInput>,
) -> Result<axum::response::Response, AppError> {
    require_same_origin(&s, &h)?;
    let seller = seller_id(&s, &h).await?;
    if input.fields.is_empty()
        || input.fields.len() > ALLOWED_DIFF_FIELDS.len()
        || input.fields.iter().any(|f| !is_valid_diff_field(f))
    {
        return Err(bad("Выберите допустимые поля для выборочного обновления."));
    }
    let mut tx = s.db.begin().await?;
    let owned: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM modules WHERE id = $1 AND seller_id = $2 FOR UPDATE",
    )
    .bind(input.module_id)
    .bind(seller)
    .fetch_optional(&mut *tx)
    .await?;
    if owned.is_none() {
        return Err(AppError::NotFound);
    }

    let mut applied: Vec<&'static str> = Vec::new();
    for field in &input.fields {
        match field.as_str() {
            "price" if !applied.contains(&"price") => {
                let raw_price = input
                    .price
                    .as_deref()
                    .ok_or_else(|| bad("Укажите новую цену для обновления."))?;
                let kopecks = super::seller_products::amount(raw_price)
                    .ok_or_else(|| bad("Некорректный формат цены."))?;
                sqlx::query(
                    "UPDATE modules
                     SET previous_price_kopecks = CASE WHEN price_kopecks <> $3 THEN price_kopecks ELSE previous_price_kopecks END,
                         price_changed_at = CASE WHEN price_kopecks <> $3 THEN now() ELSE price_changed_at END,
                         price_kopecks = $3,
                         is_free = ($3 = 0),
                         updated_at = now()
                     WHERE id = $1 AND seller_id = $2",
                )
                .bind(input.module_id)
                .bind(seller)
                .bind(kopecks)
                .execute(&mut *tx)
                .await?;
                applied.push("price");
            }
            "summary" if !applied.contains(&"summary") => {
                let summary = input
                    .summary
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or_default()
                    .replace('\0', "");
                let len = summary.chars().count();
                if !(10..=400).contains(&len) {
                    return Err(bad("Краткое описание должно быть от 10 до 400 символов."));
                }
                sqlx::query(
                    "UPDATE modules SET short_summary = $3, updated_at = now()
                     WHERE id = $1 AND seller_id = $2",
                )
                .bind(input.module_id)
                .bind(seller)
                .bind(&summary)
                .execute(&mut *tx)
                .await?;
                applied.push("summary");
            }
            "content" if !applied.contains(&"content") => {
                let raw = input.content.as_deref().unwrap_or_default();
                let (marked, _) = crate::services::video_embed::description(raw);
                let cleaned = clean_editor_html(&marked);
                if cleaned.trim().is_empty() || cleaned.len() > 60_000 {
                    return Err(bad("Описание пустое или превышает допустимый размер."));
                }
                sqlx::query(
                    "UPDATE modules SET description_html = $3, updated_at = now()
                     WHERE id = $1 AND seller_id = $2",
                )
                .bind(input.module_id)
                .bind(seller)
                .bind(&cleaned)
                .execute(&mut *tx)
                .await?;
                applied.push("content");
            }
            "changelog_md" if !applied.contains(&"changelog_md") => {
                let cl: String = input
                    .changelog_md
                    .as_deref()
                    .unwrap_or_default()
                    .replace('\0', "")
                    .trim()
                    .chars()
                    .take(32_000)
                    .collect();
                if cl.is_empty() {
                    return Err(bad("История версий пустая."));
                }
                sqlx::query(
                    "UPDATE modules SET changelog_md = $3, updated_at = now()
                     WHERE id = $1 AND seller_id = $2",
                )
                .bind(input.module_id)
                .bind(seller)
                .bind(&cl)
                .execute(&mut *tx)
                .await?;
                applied.push("changelog_md");
            }
            "specs" if !applied.contains(&"specs") => {
                let mut ids = input.specs.clone().unwrap_or_default();
                ids.sort_unstable();
                ids.dedup();
                if ids.is_empty() || ids.len() > 64 {
                    return Err(bad("Проверьте список версий CMS и PHP."));
                }
                let valid_count: i64 = sqlx::query_scalar(
                    "SELECT count(*) FROM spec_options o JOIN spec_groups g ON g.id = o.group_id
                     WHERE o.id = ANY($1) AND g.kind IN ('cms', 'php')",
                )
                .bind(&ids)
                .fetch_one(&mut *tx)
                .await?;
                if valid_count as usize != ids.len() {
                    return Err(bad("Переданы неизвестные параметры совместимости."));
                }
                sqlx::query(
                    "WITH chosen AS (
                        SELECT o.id, o.code, g.kind
                        FROM spec_options o JOIN spec_groups g ON g.id = o.group_id
                        WHERE o.id = ANY($3) AND g.kind IN ('cms', 'php')
                     ),
                     vals AS (
                        SELECT ARRAY(SELECT code FROM chosen WHERE kind = 'cms' ORDER BY id) AS cms,
                               ARRAY(SELECT code FROM chosen WHERE kind = 'php' ORDER BY id) AS php
                     )
                     UPDATE modules
                     SET compatible_builds = CASE WHEN cardinality(vals.cms) > 0 THEN vals.cms ELSE compatible_builds END,
                         compatible_php = CASE WHEN cardinality(vals.php) > 0 THEN vals.php ELSE compatible_php END,
                         updated_at = now()
                     FROM vals
                     WHERE id = $1 AND seller_id = $2",
                )
                .bind(input.module_id)
                .bind(seller)
                .bind(&ids)
                .execute(&mut *tx)
                .await?;
                applied.push("specs");
            }
            _ => {}
        }
    }

    if let (Some(kind), Some(ext_id)) = (
        input.source_kind.as_deref().filter(|k| ALLOWED_LINK_SOURCES.contains(k)),
        input.external_id.as_deref().map(str::trim).filter(|e| !e.is_empty() && e.len() <= 180 && !e.chars().any(char::is_control)),
    ) {
        let clean_url = input
            .source_url
            .as_deref()
            .and_then(canonical)
            .unwrap_or_default();
        sqlx::query(
            "INSERT INTO module_external_links(seller_id, module_id, source_kind, external_id, source_url, lang, last_synced_at)
             VALUES ($1, $2, $3, $4, $5, 'ru', now())
             ON CONFLICT (module_id, source_kind, lang) DO UPDATE
             SET external_id = EXCLUDED.external_id,
                 source_url = CASE WHEN EXCLUDED.source_url <> '' THEN EXCLUDED.source_url ELSE module_external_links.source_url END,
                 last_synced_at = now()",
        )
        .bind(seller)
        .bind(input.module_id)
        .bind(kind)
        .bind(ext_id)
        .bind(&clean_url)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    s.cache.bump_catalog();
    Ok(super::session::no_store(Json(json!({
        "ok": true,
        "module_id": input.module_id,
        "applied_fields": applied,
    }))))
}

#[derive(Deserialize)]
pub struct LinkEnInput {
    module_id: Uuid,
    title: String,
    summary: String,
    content: String,
    external_id: Option<String>,
    source_url: Option<String>,
}

pub async fn link_en_translation(
    State(s): State<AppState>,
    h: HeaderMap,
    Json(input): Json<LinkEnInput>,
) -> Result<axum::response::Response, AppError> {
    require_same_origin(&s, &h)?;
    let seller = seller_id(&s, &h).await?;

    let title = input.title.trim().replace('\0', "");
    let summary = input.summary.trim().replace('\0', "");
    if !(3..=160).contains(&title.chars().count()) || title.chars().any(char::is_control) {
        return Err(bad("Укажите корректное англоязычное название (3–160 символов)."));
    }
    if !(10..=400).contains(&summary.chars().count()) {
        return Err(bad("Краткое EN-описание должно быть от 10 до 400 символов."));
    }
    let cleaned_html = clean_editor_html(&input.content);
    if cleaned_html.trim().is_empty() || cleaned_html.len() > 60_000 {
        return Err(bad("EN-описание пустое или превышает допустимый размер."));
    }

    let mut tx = s.db.begin().await?;
    let owned: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM modules WHERE id = $1 AND seller_id = $2 FOR UPDATE",
    )
    .bind(input.module_id)
    .bind(seller)
    .fetch_optional(&mut *tx)
    .await?;
    if owned.is_none() {
        return Err(AppError::NotFound);
    }

    sqlx::query(
        "INSERT INTO module_translations(module_id, lang, title, short_summary, description_html, is_ai_translated, updated_at)
         VALUES ($1, 'en', $2, $3, $4, false, now())
         ON CONFLICT (module_id, lang) DO UPDATE
         SET title = EXCLUDED.title,
             short_summary = EXCLUDED.short_summary,
             description_html = EXCLUDED.description_html,
             is_ai_translated = false,
             updated_at = now()",
    )
    .bind(input.module_id)
    .bind(&title)
    .bind(&summary)
    .bind(&cleaned_html)
    .execute(&mut *tx)
    .await?;

    if let Some(ext_id) = input
        .external_id
        .as_deref()
        .map(str::trim)
        .filter(|e| !e.is_empty() && e.len() <= 180 && !e.chars().any(char::is_control))
    {
        let clean_url = input
            .source_url
            .as_deref()
            .filter(|u| u.starts_with("https://www.opencart.com/") && u.len() <= 350)
            .unwrap_or_default();
        sqlx::query(
            "INSERT INTO module_external_links(seller_id, module_id, source_kind, external_id, source_url, lang, last_synced_at)
             VALUES ($1, $2, 'opencartcom', $3, $4, 'en', now())
             ON CONFLICT (module_id, source_kind, lang) DO UPDATE
             SET external_id = EXCLUDED.external_id,
                 source_url = CASE WHEN EXCLUDED.source_url <> '' THEN EXCLUDED.source_url ELSE module_external_links.source_url END,
                 last_synced_at = now()",
        )
        .bind(seller)
        .bind(input.module_id)
        .bind(ext_id)
        .bind(clean_url)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    s.cache.bump_catalog();
    Ok(super::session::no_store(Json(json!({
        "ok": true,
        "module_id": input.module_id,
        "lang": "en",
        "title": title,
    }))))
}

pub async fn enrich_draft(
    State(s): State<AppState>,
    h: HeaderMap,
    Json(req): Json<crate::services::import_enrichment::EnrichDraftRequest>,
) -> Result<axum::response::Response, AppError> {
    require_same_origin(&s, &h)?;
    let seller = seller_id(&s, &h).await?;
    if req.title.trim().chars().count() < 2 || req.title.trim().chars().count() > 200 {
        return Err(bad("Укажите название модуля для подготовки сводки."));
    }
    if req.content.len() > 60_000 || req.summary.chars().count() > 600 {
        return Err(bad("Текст превышает допустимый размер."));
    }
    if !crate::services::auth::permit(&s.db, "import-enrich-seller", &seller.to_string(), 20, 600)
        .await?
    {
        return Err(AppError::Classified(
            axum::http::StatusCode::TOO_MANY_REQUESTS,
            "Слишком много запросов на подготовку сводки. Попробуйте через несколько минут.",
            "import_enrich_limit",
        ));
    }
    let suggestion =
        crate::services::import_enrichment::suggest_draft_enrichment(&s, seller, &req).await;
    Ok(super::session::no_store(Json(suggestion)))
}

pub async fn seo_rewrite(
    State(s): State<AppState>,
    h: HeaderMap,
    Json(req): Json<crate::services::import_enrichment::SeoRewriteRequest>,
) -> Result<axum::response::Response, AppError> {
    require_same_origin(&s, &h)?;
    let seller = seller_id(&s, &h).await?;
    if req.title.trim().chars().count() < 2 || req.title.trim().chars().count() > 200 {
        return Err(bad("Укажите название модуля для SEO-рерайта."));
    }
    if req.content.len() > 60_000 || req.summary.chars().count() > 600 {
        return Err(bad("Текст превышает допустимый размер."));
    }
    if req.content.trim().chars().count() < 40 && req.summary.trim().chars().count() < 25 {
        return Err(bad("Добавьте описание модуля перед запуском SEO-рерайта."));
    }
    if !crate::services::auth::permit(&s.db, "import-seo-rewrite-seller", &seller.to_string(), 15, 600)
        .await?
    {
        return Err(AppError::Classified(
            axum::http::StatusCode::TOO_MANY_REQUESTS,
            "Слишком много запросов на ИИ-уникализацию. Попробуйте через несколько минут.",
            "import_seo_rewrite_limit",
        ));
    }
    let result = crate::services::import_enrichment::rewrite_and_verify_seo(
        &s,
        seller,
        &req,
        clean_editor_html,
    )
    .await;
    Ok(super::session::no_store(Json(result)))
}

#[derive(Deserialize)]
pub struct SeoRevertRequest {
    module_id: Uuid,
}

pub async fn seo_revert(
    State(s): State<AppState>,
    h: HeaderMap,
    Json(req): Json<SeoRevertRequest>,
) -> Result<axum::response::Response, AppError> {
    require_same_origin(&s, &h)?;
    let seller = seller_id(&s, &h).await?;
    let mut tx = s.db.begin().await?;
    sqlx::query("SET LOCAL lock_timeout='2s'")
        .execute(&mut *tx)
        .await?;
    let row: Option<(Uuid, Value)> = sqlx::query_as(
        "SELECT id, seo_original_snapshot
         FROM import_rows
         WHERE seller = $1 AND module_id = $2 AND seo_original_snapshot IS NOT NULL
         ORDER BY id DESC
         LIMIT 1
         FOR UPDATE",
    )
    .bind(seller)
    .bind(req.module_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((row_id, snapshot)) = row else {
        return Err(bad("Исходный снимок описания для этой карточки не найден."));
    };
    let orig_summary = snapshot["summary"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let orig_html = clean_editor_html(snapshot["description_html"].as_str().unwrap_or_default());
    let updated = sqlx::query(
        "UPDATE modules
         SET short_summary = $3, description_html = $4, updated_at = now()
         WHERE id = $1 AND seller_id = $2 AND status = 'draft'",
    )
    .bind(req.module_id)
    .bind(seller)
    .bind(&orig_summary)
    .bind(&orig_html)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(bad("Откат доступен только для вашего неопубликованного черновика."));
    }
    sqlx::query("UPDATE import_rows SET ai_seo_status = 'reverted' WHERE id = $1")
        .bind(row_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(super::session::no_store(Json(json!({
        "ok": true,
        "module_id": req.module_id,
        "summary": orig_summary,
        "description_html": orig_html,
    }))))
}

pub async fn desk(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
) -> Result<Json<Value>, AppError> {
    if a.user_id != super::admin_access::OWNER || !a.fresh {
        return Err(AppError::Forbidden);
    }
    let (rows, totals, concierge) = tokio::try_join!(
        async {
            sqlx::query_scalar::<_, Value>(
                "SELECT jsonb_build_object('id',i.id,'address',address,'seller',u.username,'phase',phase,'name',u.display_name,'proved',i.proved_at IS NOT NULL) FROM import_sources i JOIN users u ON u.id=i.seller WHERE i.phase<>'revoked' ORDER BY (phase='pending') DESC,created LIMIT 200",
            )
            .fetch_all(&s.db)
            .await
        },
        async {
            sqlx::query_scalar::<_, Value>(
                "SELECT coalesce(jsonb_object_agg(phase,n),'{}'::jsonb) FROM (SELECT phase,count(*) n FROM import_rows WHERE accepted_at>now()-interval '7 days' GROUP BY phase)t",
            )
            .fetch_one(&s.db)
            .await
        },
        async {
            sqlx::query_scalar::<_, Value>(
                "SELECT jsonb_build_object('id',c.id,'seller',u.username,'name',u.display_name,'profile_url',c.profile_url,'estimated_modules',c.estimated_modules,'status',c.status,'notes',c.notes,'created_at',c.created_at)
                 FROM import_concierge_requests c JOIN users u ON u.id=c.seller_id
                 WHERE c.status IN ('new','in_progress') ORDER BY c.created_at ASC LIMIT 100",
            )
            .fetch_all(&s.db)
            .await
        }
    )?;
    Ok(Json(json!({"rows":rows,"totals":totals,"concierge":concierge})))
}
#[derive(Deserialize)]
pub struct Review {
    id: Uuid,
    approve: bool,
    reason: String,
}
pub async fn review(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
    h: HeaderMap,
    Json(r): Json<Review>,
) -> Result<Json<Value>, AppError> {
    require_same_origin(&s, &h)?;
    if a.user_id != super::admin_access::OWNER || !a.fresh {
        return Err(AppError::Forbidden);
    }
    if !(10..=400).contains(&r.reason.trim().chars().count()) {
        return Err(bad("Укажите основание решения."));
    }
    // PostgreSQL 19 RETURNING OLD.phase, NEW.phase guarantees notifications fire only on actual transitions.
    let updated: Option<(Uuid, String, bool, String, String)> = sqlx::query_as(
        "UPDATE import_sources
         SET challenge=NULL,expires=NULL,phase=CASE WHEN $2 THEN 'verified' ELSE 'revoked' END,reason=$3,reviewed=now(),reviewer=$4
         WHERE id=$1 AND (phase='pending' OR (phase='verified' AND NOT $2))
         RETURNING seller, address, (proved_at IS NOT NULL), OLD.phase, NEW.phase",
    )
    .bind(r.id)
    .bind(r.approve)
    .bind(r.reason.trim())
    .bind(a.user_id)
    .fetch_optional(&s.db)
    .await?;
    let Some((seller_id_val, address, proved, old_phase, new_phase)) = updated else {
        return Err(bad("Обновите список."));
    };
    if old_phase != new_phase {
        let reason_clean = r.reason.trim().to_owned();
        s.chat_hub.publish_user_live(
            seller_id_val,
            UserLiveEvent::ImportSourceUpdated {
                id: r.id.to_string(),
                address: address.clone(),
                phase: new_phase,
                proved,
                reason: reason_clean.clone(),
            },
        );
        let toast_title = if r.approve {
            format!("Профиль {address} подтверждён — можно начинать перенос модулей.")
        } else {
            format!("Заявка на профиль {address} отклонена: {reason_clean}")
        };
        s.chat_hub.publish_user_live(
            seller_id_val,
            UserLiveEvent::ToastNotice {
                kind: if r.approve { "success" } else { "warn" }.to_owned(),
                title: toast_title,
                href: "/seller/transfer".to_owned(),
            },
        );
    }
    Ok(Json(json!({"ok":true})))
}

#[derive(Deserialize)]
pub struct ClaimFragmentForm {
    #[serde(default)]
    action: String,
    #[serde(default)]
    address: String,
    #[serde(default)]
    id: Option<Uuid>,
}

async fn render_sources_fragment_html(
    s: &AppState,
    seller: Uuid,
    status_msg: &str,
    status_tone: &str,
) -> Result<axum::response::Response, AppError> {
    use askama::Template;

    #[derive(sqlx::FromRow)]
    struct SrcFragRow {
        id: Uuid,
        address: String,
        phase: String,
        proved: bool,
        reason: String,
        token: Option<String>,
    }
    let raw_sources: Vec<SrcFragRow> = sqlx::query_as(
        "SELECT id, address, phase, (proved_at IS NOT NULL) AS proved, coalesce(reason, '') AS reason,
                CASE WHEN expires > now() AND phase = 'pending' THEN challenge::text END AS token
         FROM import_sources
         WHERE seller = $1
         ORDER BY created DESC
         LIMIT 40",
    )
    .bind(seller)
    .fetch_all(&s.db)
    .await?;

    let sources: Vec<TransferSourceSummary> = raw_sources
        .into_iter()
        .map(|src| TransferSourceSummary {
            id: src.id.to_string(),
            address: src.address,
            phase: src.phase,
            proved: src.proved,
            token: src.token.unwrap_or_default(),
            reason: src.reason,
        })
        .collect();
    let verified_count = sources.iter().filter(|x| x.phase == "verified").count();

    let rendered = TransferSourcesPartialTemplate {
        sources,
        verified_count,
        status_msg: status_msg.to_owned(),
        status_tone: status_tone.to_owned(),
    }
    .render()
    ?;

    let status = if status_tone == "error" {
        StatusCode::UNPROCESSABLE_ENTITY
    } else {
        StatusCode::OK
    };
    Ok(super::session::no_store((status, Html(rendered)).into_response()))
}

pub async fn claim_fragment(
    State(s): State<AppState>,
    h: HeaderMap,
    axum::Form(form): axum::Form<ClaimFragmentForm>,
) -> Result<axum::response::Response, AppError> {
    require_same_origin(&s, &h)?;
    let seller = seller_id(&s, &h).await?;
    let mut tx = s.db.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,153))")
        .bind(seller.to_string())
        .execute(&mut *tx)
        .await?;
    let mut live_event: Option<UserLiveEvent> = None;
    let (msg, tone) = match form.action.as_str() {
        "dismiss" => {
            if let Some(id) = form.id {
                let dismissed_addr: Option<String> = sqlx::query_scalar(
                    "DELETE FROM import_sources WHERE id=$1 AND seller=$2 AND phase='revoked' RETURNING address",
                )
                .bind(id)
                .bind(seller)
                .fetch_optional(&mut *tx)
                .await?;
                if let Some(address) = dismissed_addr {
                    live_event = Some(UserLiveEvent::ImportSourceUpdated {
                        id: id.to_string(),
                        address,
                        phase: "dismissed".to_owned(),
                        proved: false,
                        reason: String::new(),
                    });
                }
            }
            ("Отозванная заявка скрыта.", "info")
        }
        "revoke" => {
            if let Some(id) = form.id {
                let revoked: Option<(String, String, String)> = sqlx::query_as(
                    "UPDATE import_sources SET phase='revoked',reviewed=now(),reviewer=$2,reason='Отозван автором'
                     WHERE id=$1 AND seller=$2 AND phase<>'revoked'
                     RETURNING OLD.phase, NEW.phase, address",
                )
                .bind(id)
                .bind(seller)
                .fetch_optional(&mut *tx)
                .await?;
                if let Some((old_phase, new_phase, address)) = revoked
                    && old_phase != new_phase
                {
                    live_event = Some(UserLiveEvent::ImportSourceUpdated {
                        id: id.to_string(),
                        address,
                        phase: new_phase,
                        proved: false,
                        reason: "Отозван автором".to_owned(),
                    });
                }
            }
            ("Источник отозван.", "info")
        }
        _ => {
            let Some(address) = canonical(&form.address) else {
                tx.rollback().await.ok();
                return render_sources_fragment_html(
                    &s,
                    seller,
                    "Укажите открытый HTTPS-адрес без параметров.",
                    "error",
                )
                .await;
            };
            let count: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM import_sources WHERE seller=$1 AND (phase='pending' OR created>now()-interval '1 hour')",
            )
            .bind(seller)
            .fetch_one(&mut *tx)
            .await?;
            if count >= 5 {
                tx.rollback().await.ok();
                return render_sources_fragment_html(
                    &s,
                    seller,
                    "Дождитесь проверки предыдущих заявок.",
                    "warn",
                )
                .await;
            }
            let inserted: Option<(Uuid, String)> = sqlx::query_as(
                "INSERT INTO import_sources(seller,address) VALUES($1,$2)
                 ON CONFLICT(seller,address) DO UPDATE
                 SET phase='pending',created=now(),challenge=NULL,expires=NULL,proved_at=NULL,reason=NULL
                 WHERE import_sources.phase='revoked'
                 RETURNING id, phase",
            )
            .bind(seller)
            .bind(&address)
            .fetch_optional(&mut *tx)
            .await?;
            if let Some((src_id, src_phase)) = inserted {
                live_event = Some(UserLiveEvent::ImportSourceUpdated {
                    id: src_id.to_string(),
                    address,
                    phase: src_phase,
                    proved: false,
                    reason: String::new(),
                });
                ("Профиль добавлен — получите код подтверждения ниже.", "success")
            } else {
                ("Этот профиль уже есть в списке заявок ниже.", "info")
            }
        }
    };
    tx.commit().await?;
    WAKE.notify_one();
    if let Some(ev) = live_event {
        s.chat_hub.publish_user_live(seller, ev);
    }
    render_sources_fragment_html(&s, seller, msg, tone).await
}

pub async fn proof_fragment(
    State(s): State<AppState>,
    h: HeaderMap,
) -> Result<axum::response::Response, AppError> {
    let seller = seller_id(&s, &h).await?;
    render_sources_fragment_html(&s, seller, "", "info").await
}

struct MediaIngestJob {
    row_id: Uuid,
    batch: Uuid,
    seller_id: Uuid,
    module_id: Uuid,
    title: String,
    category: String,
    builds: Vec<String>,
    generate_branded_cover: bool,
    urls: Vec<String>,
}

struct AiSeoRewriteJob {
    row_id: Uuid,
    batch: Uuid,
    seller_id: Uuid,
    module_id: Uuid,
    title: String,
    builds: Vec<String>,
    php: Vec<String>,
    changelog_md: String,
}

struct RowTick {
    seller: Uuid,
    batch: Uuid,
    title: String,
    phase: String,
    module_id: Option<Uuid>,
    notice: String,
}

async fn ingest_module_media(state: &AppState, job: MediaIngestJob) {
    let mut imported_urls: Vec<String> = Vec::new();
    let allowed_urls: Vec<(String, String)> = job
        .urls
        .into_iter()
        .take(8)
        .filter(|u| super::live_catalog::is_allowed_image_url(u))
        .map(|u| {
            let dk = super::live_catalog::image_dedupe_key(&u);
            (u, dk)
        })
        .collect();

    // Batch-prefetch import_media_cache in 1 query instead of N+1 per-image lookups.
    let dedupe_keys: Vec<String> = allowed_urls.iter().map(|(_, k)| k.clone()).collect();
    let cached_map: HashMap<String, String> = if dedupe_keys.is_empty() {
        HashMap::new()
    } else {
        sqlx::query_as::<_, (String, String)>(
            "SELECT dedupe_key, stored_url FROM import_media_cache WHERE dedupe_key = ANY($1) AND stored_url <> ''",
        )
        .bind(&dedupe_keys)
        .fetch_all(&state.db)
        .await
        .unwrap_or_default()
        .into_iter()
        .collect()
    };

    for (url, dedupe_key) in allowed_urls {
        if let Some(stored_url) = cached_map.get(&dedupe_key) {
            imported_urls.push(stored_url.clone());
            continue;
        }
        // Stop immediately if the author cancelled this batch/row.
        let still_active: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM import_rows WHERE id = $1 AND phase <> 'cancelled')",
        )
        .bind(job.row_id)
        .fetch_one(&state.db)
        .await
        .unwrap_or(true);
        if !still_active {
            break;
        }
        let referer = url::Url::parse(&url).ok().and_then(|u| {
            u.host_str().map(|host| format!("https://{host}/"))
        });
        let fetched = super::live_catalog::fetch_allowlisted_image_polite(
            state,
            &url,
            referer.as_deref(),
            None,
            None,
        )
        .await;
        let (bytes, etag, last_mod) = match fetched {
            Ok(Some(v)) => v,
            Ok(None) => continue,
            Err(
                crate::services::polite_http::PoliteError::Paused(_)
                | crate::services::polite_http::PoliteError::RateLimited(_)
                | crate::services::polite_http::PoliteError::AntiBot(_),
            ) => {
                tracing::info!(module_id = %job.module_id, "Media ingestion paused cleanly by host circuit breaker");
                break;
            }
            Err(_) => continue,
        };
        match crate::services::media::import(state, Some(job.seller_id), &bytes, true).await {
            Ok(stored) => {
                let _ = sqlx::query(
                    "INSERT INTO import_media_cache (dedupe_key, source_url, stored_url, etag, last_modified, fetched_at)
                     VALUES ($1, $2, $3, $4, $5, now())
                     ON CONFLICT (dedupe_key) DO UPDATE
                     SET stored_url = EXCLUDED.stored_url,
                         etag = coalesce(EXCLUDED.etag, import_media_cache.etag),
                         last_modified = coalesce(EXCLUDED.last_modified, import_media_cache.last_modified),
                         fetched_at = now()",
                )
                .bind(&dedupe_key)
                .bind(&url)
                .bind(&stored.url)
                .bind(etag)
                .bind(last_mod)
                .execute(&state.db)
                .await;
                imported_urls.push(stored.url);
            }
            Err(err) => {
                tracing::warn!(error = %err, module_id = %job.module_id, "AVIF import skipped for source image");
            }
        }
    }
    if imported_urls.is_empty() {
        broadcast_import_snapshot(
            state,
            job.seller_id,
            job.batch,
            &job.title,
            "saved",
            Some(job.module_id),
            "",
            true,
        )
        .await;
        return;
    }
    let mut entries: Vec<Value> = imported_urls
        .iter()
        .enumerate()
        .map(|(idx, url)| {
            let role = if idx == 0 { "cover" } else { "screen" };
            let alt = crate::services::import_enrichment::seo_image_alt(
                &job.title,
                &job.category,
                &job.builds,
                role,
                idx + 1,
            );
            let seo_slug =
                crate::services::import_enrichment::seo_media_slug(&job.title, role, idx + 1);
            let seo_path = crate::services::media::image_location(url)
                .map(|(id, ext)| format!("/img/{seo_slug}/{id}.{ext}"))
                .unwrap_or_default();
            json!({
                "type": "image",
                "url": url,
                "alt": alt,
                "seo_slug": seo_slug,
                "seo_url": seo_path,
            })
        })
        .collect();

    // Generate a separate non-distorted 1280x720 branded catalog cover (never mirrors or crops).
    let mut branded_cover_url: Option<String> = None;
    if job.generate_branded_cover {
        match crate::services::media::create_branded_module_cover(
            state,
            job.seller_id,
            &imported_urls[0],
        )
        .await
        {
            Ok(branded) => {
                let cover_slug = crate::services::import_enrichment::seo_media_slug(
                    &job.title,
                    "branded-cover",
                    1,
                );
                let cover_alt = crate::services::import_enrichment::seo_image_alt(
                    &job.title,
                    &job.category,
                    &job.builds,
                    "branded-cover",
                    1,
                );
                let seo_url = crate::services::media::image_location(&branded.url)
                    .map(|(id, ext)| format!("/img/{cover_slug}/{id}.{ext}"))
                    .unwrap_or_default();
                entries.push(json!({
                    "type": "card_cover",
                    "url": branded.url,
                    "alt": cover_alt,
                    "seo_slug": cover_slug,
                    "seo_url": seo_url,
                }));
                branded_cover_url = Some(branded.url);
            }
            Err(err) => {
                tracing::debug!(error = %err, module_id = %job.module_id, "Branded cover framing skipped");
            }
        }
    }

    let first_cover = imported_urls[0].clone();
    let imported_count = imported_urls.len() as i32;
    let res = sqlx::query(
        "UPDATE modules
         SET cover_url = CASE WHEN btrim(coalesce(cover_url, '')) = '' THEN $2 ELSE cover_url END,
             gallery_media = gallery_media || $3::jsonb,
             updated_at = now()
         WHERE id = $1 AND seller_id = $4",
    )
    .bind(job.module_id)
    .bind(&first_cover)
    .bind(Value::Array(entries))
    .bind(job.seller_id)
    .execute(&state.db)
    .await;
    if res.is_ok() {
        let _ = sqlx::query(
            "UPDATE import_rows
             SET media_imported_count = $2,
                 source_images = '[]'::jsonb,
                 branded_cover_url = coalesce($3, branded_cover_url)
             WHERE id = $1",
        )
        .bind(job.row_id)
        .bind(imported_count)
        .bind(branded_cover_url)
        .execute(&state.db)
        .await;
        broadcast_import_snapshot(
            state,
            job.seller_id,
            job.batch,
            &job.title,
            "media_saved",
            Some(job.module_id),
            "",
            true,
        )
        .await;
    } else {
        broadcast_import_snapshot(
            state,
            job.seller_id,
            job.batch,
            &job.title,
            "saved",
            Some(job.module_id),
            "",
            true,
        )
        .await;
    }
}

async fn run_ai_seo_rewrite_job(state: &AppState, job: AiSeoRewriteJob) {
    let still_active: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM import_rows WHERE id = $1 AND phase = 'saved' AND ai_seo_status = 'queued')",
    )
    .bind(job.row_id)
    .fetch_one(&state.db)
    .await
    .unwrap_or(false);
    if !still_active {
        return;
    }

    let draft: Option<(String, String)> = sqlx::query_as(
        "SELECT short_summary, description_html FROM modules WHERE id = $1 AND seller_id = $2 AND status = 'draft'",
    )
    .bind(job.module_id)
    .bind(job.seller_id)
    .fetch_optional(&state.db)
    .await
    .ok()
    .flatten();
    let Some((orig_summary, orig_html)) = draft else {
        return;
    };

    let snapshot = json!({
        "summary": orig_summary,
        "description_html": orig_html,
    });
    let _ = sqlx::query("UPDATE import_rows SET seo_original_snapshot = $2 WHERE id = $1")
        .bind(job.row_id)
        .bind(DbJson(&snapshot))
        .execute(&state.db)
        .await;

    let req = crate::services::import_enrichment::SeoRewriteRequest {
        title: job.title.clone(),
        summary: orig_summary,
        content: orig_html,
        builds: job.builds,
        php: job.php,
        changelog_md: job.changelog_md,
    };

    let result = crate::services::import_enrichment::rewrite_and_verify_seo(
        state,
        job.seller_id,
        &req,
        clean_editor_html,
    )
    .await;

    let next_status = if result.status == "approved" {
        let updated = sqlx::query(
            "UPDATE modules
             SET short_summary = $3, description_html = $4, updated_at = now()
             WHERE id = $1 AND seller_id = $2 AND status = 'draft'",
        )
        .bind(job.module_id)
        .bind(job.seller_id)
        .bind(&result.suggested_summary)
        .bind(&result.suggested_html)
        .execute(&state.db)
        .await;
        if updated.map(|r| r.rows_affected() > 0).unwrap_or(false) {
            "applied"
        } else {
            "needs_review"
        }
    } else if result.status == "unavailable" {
        "failed"
    } else {
        "needs_review"
    };

    let report_json = serde_json::to_value(&result).unwrap_or_else(|_| json!({}));
    let _ = sqlx::query(
        "UPDATE import_rows SET ai_seo_status = $2, ai_seo_report = $3 WHERE id = $1",
    )
    .bind(job.row_id)
    .bind(next_status)
    .bind(DbJson(report_json))
    .execute(&state.db)
    .await;

    broadcast_import_snapshot(
        state,
        job.seller_id,
        job.batch,
        &job.title,
        "saved",
        Some(job.module_id),
        "",
        true,
    )
    .await;
}

static WAKE: tokio::sync::Notify = tokio::sync::Notify::const_new();
static MEDIA_SEM: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
static AI_SEO_SEM: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(3);

pub async fn run(s: AppState) {
    // Decoupled bounded channels prevent slow Stage 2 (AVIF media) or Stage 3 (LLM SEO)
    // tasks from head-of-line stalling fast Stage 1 draft creation.
    let (media_tx, mut media_rx) = tokio::sync::mpsc::channel::<MediaIngestJob>(128);
    let media_state = s.clone();
    tokio::spawn(async move {
        while let Some(job) = media_rx.recv().await {
            if let Ok(permit) = MEDIA_SEM.acquire().await {
                let st = media_state.clone();
                tokio::spawn(async move {
                    let _guard = permit;
                    ingest_module_media(&st, job).await;
                });
            }
        }
    });

    let (seo_tx, mut seo_rx) = tokio::sync::mpsc::channel::<AiSeoRewriteJob>(128);
    let seo_state = s.clone();
    tokio::spawn(async move {
        while let Some(seo_job) = seo_rx.recv().await {
            if let Ok(permit) = AI_SEO_SEM.acquire().await {
                let st = seo_state.clone();
                tokio::spawn(async move {
                    let _guard = permit;
                    let row_id = seo_job.row_id;
                    let seller_id = seo_job.seller_id;
                    let batch = seo_job.batch;
                    let title = seo_job.title.clone();
                    let module_id = seo_job.module_id;
                    if tokio::time::timeout(
                        Duration::from_secs(45),
                        run_ai_seo_rewrite_job(&st, seo_job),
                    )
                    .await
                    .is_err()
                    {
                        tracing::warn!(row_id = %row_id, "AI SEO rewrite timed out after 45s");
                        let _ = sqlx::query(
                            "UPDATE import_rows SET ai_seo_status = 'failed' WHERE id = $1 AND ai_seo_status = 'queued'",
                        )
                        .bind(row_id)
                        .execute(&st.db)
                        .await;
                        broadcast_import_snapshot(
                            &st,
                            seller_id,
                            batch,
                            &title,
                            "saved",
                            Some(module_id),
                            "",
                            true,
                        )
                        .await;
                    }
                });
            }
        }
    });

    loop {
        let delay = match s.priority.run(next_with_media(&s.db)).await {
            Ok((Some(tick), maybe_job, maybe_seo_job)) => {
                broadcast_import_snapshot(
                    &s,
                    tick.seller,
                    tick.batch,
                    &tick.title,
                    &tick.phase,
                    tick.module_id,
                    &tick.notice,
                    maybe_job.is_none() && maybe_seo_job.is_none(),
                )
                .await;
                if let Some(job) = maybe_job {
                    if let Err(tokio::sync::mpsc::error::TrySendError::Full(job)) = media_tx.try_send(job) {
                        let tx = media_tx.clone();
                        tokio::spawn(async move {
                            let _ = tx.send(job).await;
                        });
                    }
                }
                if let Some(seo_job) = maybe_seo_job {
                    if let Err(tokio::sync::mpsc::error::TrySendError::Full(seo_job)) = seo_tx.try_send(seo_job) {
                        let tx = seo_tx.clone();
                        tokio::spawn(async move {
                            let _ = tx.send(seo_job).await;
                        });
                    }
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
                continue;
            }
            Ok((None, _, _)) => 30,
            Err(_) => {
                tracing::warn!("module import queue unavailable");
                60
            }
        };
        tokio::select! {_=WAKE.notified()=>(),_=tokio::time::sleep(Duration::from_secs(delay))=>()}
    }
}

#[cfg(test)]
async fn next(pool: &sqlx::PgPool) -> Result<bool, AppError> {
    Ok(next_with_media(pool).await?.0.is_some())
}

async fn has_similar_title(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    seller: Uuid,
    title: &str,
) -> Result<bool, AppError> {
    use futures_util::TryStreamExt;
    // Matches functional index idx_modules_seller_lower_title (seller_id, lower(btrim(title))).
    let exact: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM modules WHERE seller_id = $1 AND lower(btrim(title)) = lower(btrim($2)))",
    )
    .bind(seller)
    .bind(title.trim())
    .fetch_one(&mut **tx)
    .await?;
    if exact {
        return Ok(true);
    }
    let score = super::live_catalog::title_matcher(title);
    let mut titles = sqlx::query_scalar::<_, String>(
        "SELECT title FROM modules WHERE seller_id=$1 ORDER BY id DESC LIMIT 300",
    )
    .bind(seller)
    .fetch(&mut **tx);
    while let Some(name) = titles.try_next().await? {
        if score(&name) > 0 {
            return Ok(true);
        }
    }
    Ok(false)
}

async fn next_with_media(
    pool: &sqlx::PgPool,
) -> Result<(Option<RowTick>, Option<MediaIngestJob>, Option<AiSeoRewriteJob>), AppError> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL lock_timeout='2s'")
        .execute(&mut *tx)
        .await?;
    let Some((id, batch, seller, source, key, DbJson(mut form), DbJson(source_images), generate_branded_cover, enrich_factual, ai_seo_rewrite)) =
        sqlx::query_as::<_, (Uuid, Uuid, Uuid, Option<Uuid>, String, DbJson<ProductForm>, DbJson<Vec<String>>, bool, bool, bool)>(
            "SELECT id,batch,seller,source_id,external_id,payload,source_images,generate_branded_cover,enrich_factual,ai_seo_rewrite
             FROM import_rows WHERE phase='queued' ORDER BY id LIMIT 1 FOR UPDATE SKIP LOCKED",
        )
        .fetch_optional(&mut *tx)
        .await?
    else {
        return Ok((None, None, None));
    };
    let row_title = form.title.clone();
    let row_category_id = form.category_id;
    let row_changelog = form.changelog_md.clone().unwrap_or_default();
    let mut job_builds: Vec<String> = Vec::new();
    let mut job_php: Vec<String> = Vec::new();
    let mut job_category = String::new();
    // Serialise identity matching across worker replicas, even for different slugs.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,154))")
        .bind(seller.to_string())
        .execute(&mut *tx)
        .await?;
    let approved=sqlx::query_scalar::<_,Uuid>("SELECT id FROM users WHERE id=$1 AND is_seller AND seller_status='approved' AND NOT is_anonymized FOR SHARE").bind(seller).fetch_optional(&mut *tx).await?.is_some();
    let allowed = if let Some(source) = source {
        sqlx::query_scalar::<_,Uuid>("SELECT id FROM import_sources WHERE id=$1 AND seller=$2 AND phase='verified' AND reviewed <= (SELECT accepted_at FROM import_rows WHERE id=$3) FOR SHARE").bind(source).bind(seller).bind(id).fetch_optional(&mut *tx).await?.is_some()
    } else {
        true
    };
    let mut module = None;
    let mut notice = String::new();
    if !approved || !allowed {
        notice = "Проверьте разрешение на перенос.".into()
    } else {
        let matches=sqlx::query_as::<_,(Uuid,Value,Option<Value>)>(
            "SELECT m.id,jsonb_build_object('title',m.title,'summary',m.short_summary,'price',m.price_kopecks,'category',m.category_id,
             'body',encode(sha256(convert_to(m.description_html,'UTF8')),'hex')),r.baseline
             FROM modules m LEFT JOIN import_rows r ON r.module_id=m.id AND r.seller=m.seller_id
               AND r.phase='saved' AND r.source_id IS NOT DISTINCT FROM $4 AND r.external_id=$5
             WHERE m.seller_id=$1 AND (m.slug=$2 OR lower(trim(m.title))=lower(trim($3)) OR r.id IS NOT NULL)
             LIMIT 2").bind(seller).bind(form.slug.trim()).bind(form.title.trim()).bind(source).bind(&key).fetch_all(&mut *tx).await?;
        if matches.len() > 1 {
            notice = "Есть несколько совпадений. Сверьте адрес и идентификатор товара.".into();
        } else if let Some((mid, current, base)) = matches.first() {
            module = Some(*mid);
            notice = match (base, super::seller_products::import_snapshot(&form)) {
                (Some(old), Ok(new)) => differences(old, current, &new),
                _ => "Есть совпадение. Проверьте карточку, данные сохранены без изменений.".into(),
            };
        } else if ["live:", "prodelo:", "ocf:", "occom:"].iter().any(|p| key.starts_with(p))
            && (super::live_catalog::is_trial(&form.title)
                || super::seller_products::amount(&form.price) == Some(0))
        {
            notice = "Для пробной версии проверьте условия доступа в основной карточке.".into();
        } else if ["live:", "prodelo:", "ocf:", "occom:"].iter().any(|p| key.starts_with(p))
            && has_similar_title(&mut tx, seller, &form.title).await?
        {
            notice = "Найдена похожая разработка. Проверьте каталог перед переносом.".into();
        } else {
            if let Ok(Some(cat_name)) = sqlx::query_scalar::<_, String>(
                "SELECT name_ru FROM categories WHERE id=$1",
            )
            .bind(row_category_id)
            .fetch_optional(&mut *tx)
            .await
            {
                job_category = cat_name;
            }
            let mut cms_labels: Vec<String> = Vec::new();
            let mut php_labels: Vec<String> = Vec::new();
            if let Some(specs_json) = form.specs.as_deref()
                && let Ok(spec_ids) = serde_json::from_str::<Vec<i64>>(specs_json)
                && !spec_ids.is_empty()
                && let Ok(spec_rows) = sqlx::query_as::<_, (String, String)>(
                    "SELECT g.kind, o.label
                     FROM spec_options o JOIN spec_groups g ON g.id = o.group_id
                     WHERE o.id = ANY($1) AND g.kind IN ('cms', 'php')
                     ORDER BY o.id",
                )
                .bind(&spec_ids)
                .fetch_all(&mut *tx)
                .await
            {
                for (kind, label) in spec_rows {
                    if kind == "cms" {
                        cms_labels.push(label);
                    } else if kind == "php" {
                        php_labels.push(label);
                    }
                }
            }
            job_builds = cms_labels.clone();
            job_php = php_labels.clone();

            if enrich_factual {
                let price_kopecks = super::seller_products::amount(&form.price);
                let is_free = price_kopecks == Some(0);
                let changelog_str = form.changelog_md.as_deref().unwrap_or_default();
                let existing_faq: Vec<(String, String)> = form
                    .faq
                    .as_deref()
                    .and_then(|s| serde_json::from_str(s).ok())
                    .unwrap_or_default();
                let enriched_faq = crate::services::import_enrichment::build_factual_faq(
                    &form.title,
                    &cms_labels,
                    &php_labels,
                    changelog_str,
                    is_free,
                    form.test_copy,
                    &existing_faq,
                );
                let faq_len = enriched_faq.len();
                if !enriched_faq.is_empty()
                    && let Ok(serialized) = serde_json::to_string(&enriched_faq)
                {
                    form.faq = Some(serialized);
                }
                form.summary = crate::services::import_enrichment::build_factual_summary(
                    &form.summary,
                    &cms_labels,
                    &php_labels,
                    price_kopecks,
                    !changelog_str.trim().is_empty(),
                    faq_len,
                );
                if !form.content.contains("Краткая сводка и совместимость") {
                    let table_html = crate::services::import_enrichment::build_factual_specs_table_html(
                        &form.title,
                        &cms_labels,
                        &php_labels,
                        changelog_str,
                        price_kopecks,
                        form.test_copy,
                        faq_len,
                    );
                    if !table_html.is_empty() && form.content.len() + table_html.len() <= 59_500 {
                        form.content.push_str(&table_html);
                    }
                }
            }

            let mut sp = tx.begin().await?;
            match persist(
                &mut sp,
                seller,
                Some(seller),
                "/seller/modules",
                false,
                None,
                form,
            )
            .await
            {
                Ok(mid) => {
                    sp.commit().await?;
                    module = Some(mid)
                }
                Err(err) => {
                    sp.rollback().await?;
                    notice = match err {
                        AppError::BadRequest(m) => m,
                        _ => "Не удалось создать черновик. Проверьте данные и повторите.".into(),
                    }
                }
            }
        }
    }
    let phase = if notice.is_empty() { "saved" } else { "review" };
    sqlx::query("UPDATE import_rows SET phase=$2,module_id=$3,notice=$4,payload=NULL,
      baseline=CASE WHEN $2='saved' THEN (SELECT jsonb_build_object('title',title,'summary',short_summary,'price',price_kopecks,'category',category_id,
        'body',encode(sha256(convert_to(description_html,'UTF8')),'hex')) FROM modules WHERE id=$3) END WHERE id=$1")
        .bind(id)
        .bind(phase)
        .bind(module)
        .bind(&notice)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    let media_job = if phase == "saved" && !source_images.is_empty() {
        module.map(|module_id| MediaIngestJob {
            row_id: id,
            batch,
            seller_id: seller,
            module_id,
            title: row_title.clone(),
            category: job_category,
            builds: job_builds.clone(),
            generate_branded_cover,
            urls: source_images,
        })
    } else {
        None
    };
    let seo_job = if phase == "saved" && ai_seo_rewrite {
        module.map(|module_id| AiSeoRewriteJob {
            row_id: id,
            batch,
            seller_id: seller,
            module_id,
            title: row_title.clone(),
            builds: job_builds,
            php: job_php,
            changelog_md: row_changelog,
        })
    } else {
        None
    };
    let tick = RowTick {
        seller,
        batch,
        title: row_title,
        phase: phase.to_owned(),
        module_id: module,
        notice,
    };
    Ok((Some(tick), media_job, seo_job))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sources() {
        assert_eq!(
            canonical("https://LIVEOPENCART.ru/varyagnord/").as_deref(),
            Some("https://liveopencart.ru/varyagnord")
        );
        assert_eq!(
            canonical("https://www.liveopencart.ru/varyagnord/").as_deref(),
            Some("https://liveopencart.ru/varyagnord")
        );
        assert_eq!(
            canonical("https://PRODELO.biz/developers/strizh-dev/").as_deref(),
            Some("https://prodelo.biz/developers/strizh-dev")
        );
        assert_eq!(
            canonical("https://www.prodelo.biz/strizh-dev/").as_deref(),
            Some("https://prodelo.biz/strizh-dev")
        );
        assert_eq!(
            canonical("https://www.opencartforum.com/profile/12345-strizh/content/").as_deref(),
            Some("https://opencartforum.com/profile/12345-strizh")
        );
        assert_eq!(
            canonical("https://opencart.com/index.php?route=marketplace/extension&filter_member=GeekoDev&page=2").as_deref(),
            Some("https://www.opencart.com/index.php?route=marketplace/extension&filter_member=GeekoDev")
        );
        assert_eq!(
            canonical("https://www.opencart.com/index.php?route=marketplace/extension&filter_member=HuntBee%20Services&page=3").as_deref(),
            Some("https://www.opencart.com/index.php?route=marketplace/extension&filter_member=HuntBee%20Services")
        );
        assert_eq!(
            canonical("https://opencart.com/index.php?route=marketplace/extension&filter_member=HuntBee+Services").as_deref(),
            Some("https://www.opencart.com/index.php?route=marketplace/extension&filter_member=HuntBee%20Services")
        );
        for bad in [
            "http://example.org",
            "https://user@example.org",
            "https://example.org/?secret=x",
            "https://example.org/#password",
            "https://prodelo.biz/strizh-dev?page=2",
            "https://www.opencart.com/index.php?route=marketplace/extension&filter_member=GeekoDev&evil=1",
            "https://www.opencart.com/index.php?route=marketplace/extension&filter_member=Bad%2FName",
        ] {
            assert!(canonical(bad).is_none())
        }
        assert!(is_valid_diff_field("price"));
        assert!(is_valid_diff_field("specs"));
        assert!(!is_valid_diff_field("status"));
        assert!(!is_valid_diff_field("seller_id"));
    }
}

#[tokio::test]
#[ignore = "Run on an isolated seeded PostgreSQL fixture only"]
async fn import_fixture() {
    let pool = sqlx::PgPool::connect(&std::env::var("GR04_TEST_DATABASE").unwrap())
        .await
        .unwrap();
    let seller:Uuid=sqlx::query_scalar("SELECT id FROM users WHERE is_seller AND seller_status='approved' AND NOT is_anonymized LIMIT 1").fetch_one(&pool).await.unwrap();
    let cat: Uuid = sqlx::query_scalar("SELECT id FROM categories WHERE published LIMIT 1")
        .fetch_one(&pool)
        .await
        .unwrap();
    let batch = Uuid::now_v7();
    for (i, key, price, specs) in [
        (0, "a", "490.50", "[]"),
        (1, "a", "500", "[]"),
        (2, "b", "bad", "[]"),
        (3, "c", "0", "[99999999]"),
        (4, "d", "0", "[]"),
    ] {
        let slug = format!("demo-{batch}-{i}");
        let form = json!({"slug":slug,"title":slug,"content":"Описание","summary":"Кратко","price":price,"category_id":cat,"specs":specs});
        sqlx::query("INSERT INTO import_rows(batch,seller,external_id,title,payload) VALUES ($1,$2,$3,$4,$5)").bind(batch).bind(seller).bind(format!("{batch}-{key}")).bind(slug).bind(form).execute(&pool).await.unwrap();
    }
    for _ in 0..5 {
        assert!(next(&pool).await.unwrap())
    }
    let result = sqlx::query_as::<_, (String, String)>(
        "SELECT phase,notice FROM import_rows WHERE batch=$1 ORDER BY id",
    )
    .bind(batch)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        result.iter().map(|x| x.0.as_str()).collect::<Vec<_>>(),
        ["saved", "review", "review", "review", "saved"],
        "{result:?}"
    );
    assert!(
        result[1].1.contains("название — изменено в источнике"),
        "{result:?}"
    );
    let actual=sqlx::query_as::<_,(String,i64)>("SELECT status::text,price_kopecks FROM modules WHERE seller_id=$1 AND slug LIKE $2 ORDER BY slug").bind(seller).bind(format!("demo-{batch}-%")).fetch_all(&pool).await.unwrap();
    assert_eq!(actual, vec![("draft".into(), 49050), ("draft".into(), 0)]);
    let source=sqlx::query_scalar::<_,Uuid>("INSERT INTO import_sources(seller,address,phase,reviewed) VALUES ($1,$2,'verified',now()) RETURNING id")
        .bind(seller).bind(format!("https://example.org/{batch}")).fetch_one(&pool).await.unwrap();
    let queue=sqlx::query_scalar::<_,Uuid>("INSERT INTO import_rows(batch,seller,source_id,external_id,title,payload) VALUES ($1,$2,$3,'unique','sample',$4) RETURNING id")
        .bind(batch).bind(seller).bind(source).bind(json!({"slug":format!("revoked-{batch}"),"title":"sample","category_id":cat,"summary":"test","price":"10","content":"sample"})).fetch_one(&pool).await.unwrap();
    sqlx::query("UPDATE import_sources SET phase='revoked' WHERE id=$1")
        .bind(source)
        .execute(&pool)
        .await
        .unwrap();
    assert!(next(&pool).await.unwrap());
    let rejected:bool=sqlx::query_scalar("SELECT phase='review' AND payload IS NULL AND module_id IS NULL FROM import_rows WHERE id=$1").bind(queue).fetch_one(&pool).await.unwrap();
    assert!(rejected);
}

fn differences(old: &Value, local: &Value, new: &Value) -> String {
    let mut details = Vec::new();
    for (key, label) in [
        ("title", "название"),
        ("summary", "анонс"),
        ("price", "цена"),
        ("category", "раздел"),
        ("body", "описание"),
    ] {
        if local[key] == new[key] {
            continue;
        }
        let origin = if old[key] == local[key] {
            "изменено в источнике"
        } else if old[key] == new[key] {
            "изменено у нас"
        } else {
            "конфликт"
        };
        details.push(format!("{label} — {origin}"));
    }
    if details.is_empty() {
        return "Карточка уже есть. Цена, раздел и тексты совпадают.".into();
    }
    format!("Без перезаписи. {}", details.join(", "))
}

#[test]
fn detects_conflicts() {
    let msg = differences(
        &json!({"price":42,"title":"a","body":"a"}),
        &json!({"price":44,"title":"b","body":"a"}),
        &json!({"price":43,"title":"a","body":"b"}),
    );
    assert!(
        msg.contains("цена — конфликт")
            && msg.contains("название — изменено у нас")
            && msg.contains("описание — изменено в источнике")
    );
}
