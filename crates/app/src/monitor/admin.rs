use super::*;
use crate::{
    error::{AppError, HtmlTemplate},
    routes::auth::AdminSession,
};
use axum::{
    Form,
    extract::{Extension, Query},
    http::HeaderMap,
    response::{Html, IntoResponse, Redirect, Response},
};
use miropencart_templates::monitor as view;
use serde::{Deserialize, Serialize};
use worker::{Incident, utc_moscow};

async fn permitted(s: &AppState, a: &AdminSession, perm: &str) -> Result<bool, AppError> {
    Ok(sqlx::query_scalar("SELECT coalesce((SELECT allowed FROM user_permission_overrides WHERE user_id=u.id AND permission_code=$2),
    EXISTS(SELECT 1 FROM role_permissions WHERE role_code=u.role_code AND permission_code=$2)) FROM users u WHERE u.id=$1")
        .bind(a.user_id).bind(perm).fetch_one(&s.db).await?)
}
async fn check(s: &AppState, a: &AdminSession, perm: &str) -> Result<(), AppError> {
    if permitted(s, a, perm).await? {
        Ok(())
    } else {
        Err(AppError::Forbidden)
    }
}
async fn state(s: &AppState) -> Result<(String, i64, Vec<Incident>), AppError> {
    let row: Option<(i64, i64, sqlx::types::Json<Vec<Incident>>)> =
        sqlx::query_as("SELECT heartbeat,lost,incidents FROM monitor_runtime")
            .fetch_optional(&s.db)
            .await?;
    let Some((at, lost, incidents)) = row.filter(|r| r.0 > 0) else {
        return Ok(("Ожидаем первые данные мониторинга".into(), 0, vec![]));
    };
    let flowing: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM monitor_minutes WHERE minute >= $1 AND source <> 'edge' AND last_at >= $2)")
        .bind((now()-90)/60*60).bind(now()-90).fetch_one(&s.db).await?;
    let text = if now() - at > 60 {
        format!("Данные не поступают с {}", utc_moscow(at))
    } else if let Some(i) = incidents.first() {
        format!(
            "{} · {} сбоев · с {}",
            i.operation,
            i.total,
            utc_moscow(i.opened)
        )
    } else if !flowing {
        "Ожидаем данные от приложения".into()
    } else {
        format!("Монитор работает · {}", utc_moscow(at))
    };
    Ok((text, lost, incidents.0))
}
pub async fn badge(s: &AppState, a: &AdminSession) -> Result<String, AppError> {
    if permitted(s, a, "monitor.read").await? {
        Ok(state(s).await?.0)
    } else {
        Ok(String::new())
    }
}
#[derive(Default, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct Filter {
    period: String,
    site: String,
    operation: String,
    source: String,
    status: String,
    mode: String,
    cause: String,
    code: String,
    page: u32,
    #[serde(skip_serializing)]
    cache: String,
}
fn url(f: &Filter) -> String {
    format!(
        "/admin/health?{}",
        serde_urlencoded::to_string(f).expect("scalar filters")
    )
}
fn options(values: &[(&str, &str)]) -> Vec<(String, String)> {
    values
        .iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect()
}
fn source_label(s: &str) -> &str {
    match s {
        "api" => "API и вебхуки",
        "edge" => "Caddy",
        "probe" => "Проверка здоровья",
        "htmx" => "HTMX",
        "asset" => "Ресурс",
        _ => "Страница",
    }
}
pub async fn journal(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
    Query(mut f): Query<Filter>,
) -> Result<Response, AppError> {
    check(&s, &a, "monitor.read").await?;
    let (summary, lost, incidents) = state(&s).await?;
    let settings = permitted(&s, &a, "monitor.configure").await?;
    let hours = match f.period.as_str() {
        "1" => 1,
        "168" => 168,
        "720" => 720,
        "2160" => 2160,
        _ => 24,
    };
    f.period = hours.to_string();
    let since = now() - hours * 3600;
    let offset = i64::from(f.page.min(100_000)) * 50;
    let states:Vec<i32>=sqlx::query_scalar("SELECT DISTINCT status FROM monitor_minutes WHERE minute>=$1 AND status>=400 ORDER BY status").bind(since/60*60).fetch_all(&s.db).await?;
    let ops: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT operation FROM monitor_minutes WHERE minute>=$1 ORDER BY operation",
    )
    .bind(since / 60 * 60)
    .fetch_all(&s.db)
    .await?;
    let mut op_opts = options(&[("", "Все операции")]);
    op_opts.extend(ops.into_iter().map(|s| (s.clone(), s)));
    let mut status_opts = options(&[("", "Все коды")]);
    status_opts.extend(states.into_iter().map(|s| (s.to_string(), s.to_string())));
    let filters = vec![
        (
            "period".into(),
            "Период".into(),
            options(&[
                ("1", "Час"),
                ("24", "Сутки"),
                ("168", "Неделя"),
                ("720", "30 дней"),
                ("2160", "90 дней"),
            ]),
            f.period.clone(),
        ),
        (
            "site".into(),
            "Сайт".into(),
            options(&[
                ("", "Оба сайта"),
                ("market", "Витрина"),
                ("docs", "Документация"),
            ]),
            f.site.clone(),
        ),
        (
            "source".into(),
            "Источник".into(),
            options(&[
                ("", "Все"),
                ("page", "Страница"),
                ("htmx", "HTMX"),
                ("edge", "Caddy"),
                ("asset", "Ресурс"),
                ("probe", "Проверка здоровья"),
                ("api", "API и вебхуки"),
            ]),
            f.source.clone(),
        ),
        (
            "status".into(),
            "HTTP".into(),
            status_opts,
            f.status.clone(),
        ),
        (
            "operation".into(),
            "Операция".into(),
            op_opts,
            f.operation.clone(),
        ),
        (
            "mode".into(),
            "Показывать".into(),
            options(&[
                ("", "Сбои"),
                ("all", "Все ошибки"),
                ("expected", "Ожидаемые отказы"),
            ]),
            f.mode.clone(),
        ),
    ];
    let detailed = !f.code.is_empty() || !f.cause.is_empty();
    let code = f.code.trim().replace('-', "").to_ascii_lowercase();
    let mut groups = vec![];
    let mut details = vec![];
    let more;
    if detailed {
        let rows: Vec<(Uuid, i64, String, String, i32, String, String, i64, String)> = if !f
            .code
            .is_empty()
        {
            if !matches!(code.len(), 12 | 32) || !code.bytes().all(|b| b.is_ascii_hexdigit()) {
                vec![]
            } else {
                sqlx::query_as("SELECT id,at,operation,cause,status,page,referring_page,elapsed_ms,release FROM monitor_events WHERE left(replace(id::text,'-',''),12)=left($1,12) AND (length($1)=12 OR replace(id::text,'-','')=$1) ORDER BY at DESC LIMIT 50").bind(&code).fetch_all(&s.db).await?
            }
        } else {
            sqlx::query_as("SELECT id,at,operation,cause,status,page,referring_page,elapsed_ms,release FROM monitor_events WHERE at>=$1 AND site=$2 AND operation=$3 AND source=$4 AND status=$5 AND cause=$6 ORDER BY at DESC,id DESC LIMIT 51 OFFSET $7").bind(since).bind(&f.site).bind(&f.operation).bind(&f.source).bind(f.status.parse::<i32>().unwrap_or(-1)).bind(&f.cause).bind(offset).fetch_all(&s.db).await?
        };
        more = rows.len() > 50;
        for (id, at, title, c, status, page, referring, duration, release) in
            rows.into_iter().take(50)
        {
            let (cause, hint) = explanation(&c);
            details.push(view::Detail {
                code: id.simple().to_string()[..12].into(),
                at: utc_moscow(at),
                title,
                cause: cause.into(),
                hint: hint.into(),
                status,
                page,
                referring,
                duration,
                release,
            });
        }
    } else {
        let rows:Vec<(String,String,String,i32,String,i64,i64,i64,i64)>=sqlx::query_as("WITH totals AS (
          SELECT site,operation,source,status,cause,sum(total)::bigint n,min(first_at) first,max(last_at) last
          FROM monitor_minutes WHERE minute>=$1 AND ($2='' OR site=$2) AND ($3='' OR operation=$3) AND ($4='' OR source=$4)
          GROUP BY 1,2,3,4,5), ratios AS(SELECT *,sum(n) OVER(PARTITION BY site,operation,source)::bigint denominator,
          (status>=500 OR cause IN ('release_missing','payments_unconfigured','provider_payload','oauth_exchange')) serious FROM totals)
          SELECT site,operation,source,status,cause,n,first,last,denominator FROM ratios WHERE (status>=400 OR serious) AND ($5='' OR status::text=$5) AND ($6='all' OR serious=($6<>'expected')) ORDER BY n DESC,last DESC,site,operation,source,status,cause LIMIT 51 OFFSET $7")
            .bind(since/60*60).bind(&f.site).bind(&f.operation).bind(&f.source).bind(&f.status).bind(&f.mode).bind(offset).fetch_all(&s.db).await?;
        more = rows.len() > 50;
        for (site, title, source, status, cause, count, first, last, denominator) in
            rows.into_iter().take(50)
        {
            let link = Filter {
                site: site.clone(),
                operation: title.clone(),
                source: source.clone(),
                status: status.to_string(),
                cause: cause.clone(),
                page: 0,
                ..f.clone()
            };
            groups.push(view::Row {
                title,
                reason: explanation(&cause).0.into(),
                source: source_label(&source).into(),
                site: if site == "docs" {
                    "Документация"
                } else {
                    "Витрина"
                }
                .into(),
                status,
                count,
                denominator,
                first: utc_moscow(first),
                last: utc_moscow(last),
                url: url(&link),
            });
        }
    }
    let next = if more {
        f.page = f.page.saturating_add(1);
        url(&f)
    } else {
        String::new()
    };
    let snap = s.cache.snapshot();
    let cache = view::CacheStats {
        total_hit_rate: format!("{:.1}", snap.hit_rate_percent()),
        page_hit_rate: format!("{:.1}", snap.page_hit_rate_percent()),
        data_hit_rate: format!("{:.1}", snap.data_hit_rate_percent()),
        page_hits: snap.page_hits,
        page_stale_hits: snap.page_stale_hits,
        page_misses: snap.page_misses,
        page_evictions: snap.page_evictions,
        page_entries: snap.page_entries,
        page_used_mb: format!("{:.1}", snap.page_used_bytes as f64 / (1024.0 * 1024.0)),
        page_budget_mb: snap.page_budget_bytes / (1024 * 1024),
        data_hits: snap.data_hits,
        data_misses: snap.data_misses,
        data_evictions: snap.data_evictions,
        data_entries: snap.data_entries,
        data_used_mb: format!("{:.1}", snap.data_used_bytes as f64 / (1024.0 * 1024.0)),
        data_budget_mb: snap.data_budget_bytes / (1024 * 1024),
        search_hits: snap.search_hits,
        search_misses: snap.search_misses,
        search_entries: snap.search_entries,
        revalidating_inflight: snap.revalidating_inflight,
        catalog_epoch: snap.catalog_epoch,
        reviews_epoch: snap.reviews_epoch,
        layout_epoch: snap.layout_epoch,
        locale_epoch: snap.locale_epoch,
        content_epoch: snap.content_epoch,
        forum_epoch: snap.forum_epoch,
        exchange_epoch: snap.exchange_epoch,
        autopublish_epoch: snap.autopublish_epoch,
        video_gateway_epoch: snap.video_gateway_epoch,
        soft_ttl_secs: snap.soft_ttl_secs,
        hard_ttl_secs: snap.hard_ttl_secs,
    };
    let cache_purged = f.cache == "purged";
    Ok(HtmlTemplate(view::Journal {
        lang: "ru".into(),
        summary,
        dropped: lost,
        incidents: incidents
            .iter()
            .map(|i| {
                format!(
                    "{} · {} · с {} · {} событий",
                    i.site,
                    i.operation,
                    utc_moscow(i.opened),
                    i.total
                )
            })
            .collect(),
        settings,
        cache,
        cache_purged,
        filters,
        code: f.code,
        groups,
        details,
        detailed,
        next,
    })
    .into_response())
}
#[derive(Deserialize)]
pub struct Notice {
    notice: Option<String>,
}
pub async fn configure(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
    Query(q): Query<Notice>,
) -> Result<Response, AppError> {
    check(&s, &a, "monitor.configure").await?;
    let cfg = worker::settings().await?;
    let results = worker::deliveries()
        .await?
        .into_iter()
        .map(|d| (utc_moscow(d.at), d.email, d.kind, d.status))
        .collect();
    Ok(HtmlTemplate(view::Settings {
        lang: "ru".into(),
        enabled: cfg.enabled,
        addresses: cfg.addresses.join("\n"),
        results,
        notice: match q.notice.as_deref() {
            Some("saved") => "Настройки сохранены.",
            Some("test") => "Тестовые письма поставлены в очередь.",
            _ => "",
        }
        .into(),
    })
    .into_response())
}
#[derive(Deserialize)]
pub struct Change {
    addresses: String,
    enabled: Option<String>,
}
pub async fn save(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
    Form(f): Form<Change>,
) -> Result<Response, AppError> {
    check(&s, &a, "monitor.configure").await?;
    let enabled = f.enabled.is_some();
    let mut addresses = vec![];
    for addr in f
        .addresses
        .split([',', ';', '\n'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let email = crate::services::mail::email_address(addr)
            .ok_or_else(|| AppError::BadRequest("Проверьте адрес получателя.".into()))?;
        if !addresses.contains(&email) {
            addresses.push(email);
        }
    }
    if addresses.len() > 20 || enabled && addresses.is_empty() {
        return Err(AppError::BadRequest(
            "Для рассылки укажите от 1 до 20 получателей.".into(),
        ));
    }
    let cfg = worker::Settings {
        enabled,
        addresses,
        revision: Uuid::new_v4(),
    };
    atomic(
        &root().join("settings.json"),
        &serde_json::to_vec(&cfg).map_err(anyhow::Error::from)?,
    )
    .await
    .map_err(anyhow::Error::from)?;
    Ok(Redirect::to("/admin/health/settings?notice=saved").into_response())
}
pub async fn test_mail(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
) -> Result<Response, AppError> {
    check(&s, &a, "monitor.configure").await?;
    let cfg = worker::settings().await?;
    if cfg.addresses.is_empty() {
        return Err(AppError::BadRequest(
            "Сначала сохраните получателей.".into(),
        ));
    }
    let dir = root().join("tests");
    fs::create_dir_all(&dir)
        .await
        .map_err(anyhow::Error::from)?;
    atomic(
        &dir.join(format!("{}.json", Uuid::new_v4())),
        cfg.revision.to_string().as_bytes(),
    )
    .await
    .map_err(anyhow::Error::from)?;
    Ok(Redirect::to("/admin/health/settings?notice=test").into_response())
}

pub async fn purge_cache(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    check(&s, &a, "monitor.configure").await?;
    s.cache.purge_all();
    s.presentation.layout.invalidate();
    s.presentation.advisor.invalidate();
    tracing::info!(admin_id = %a.user_id, "Администратор очистил L1/L2-кэш витрины");
    if headers.contains_key("hx-request") {
        let snap = s.cache.snapshot();
        let html = format!(
            "<hx-partial hx-target=\"#health-cache-status\" hx-swap=\"innerHTML\"><div class=\"rounded-xl border border-emerald-200 bg-emerald-50 px-4 py-3 text-sm text-emerald-900\" role=\"status\"><strong>L1/L2-кэш очищен.</strong> Записей в page-кэше: {}, data-кэше: {}, hit-rate {:.1}%.</div></hx-partial>",
            snap.page_entries,
            snap.data_entries,
            snap.hit_rate_percent()
        );
        let mut resp = Html(html).into_response();
        resp.headers_mut().insert(
            axum::http::header::HeaderName::from_static("hx-trigger"),
            axum::http::HeaderValue::from_static(r#"{"miro:toast":{"message":"Кэш витрины полностью очищен","tone":"success"}}"#),
        );
        return Ok(resp);
    }
    Ok(Redirect::to("/admin/health?cache=purged").into_response())
}
