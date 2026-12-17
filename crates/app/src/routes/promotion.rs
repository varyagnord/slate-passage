mod privacy;
mod value;
pub use value::{value_cost, value_settings};
use cookie::{Cookie, SameSite};
pub use privacy::{capture, choice, config, visitor};

use axum::{
    Form,
    extract::{Extension, Path, Query, State},
    response::{IntoResponse, Redirect, Response},
};
use miropencart_templates::promotion as view;
use reqwest::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};
use url::Url;

use super::{admin_access::OWNER, auth::AdminSession};
use crate::{
    error::{AppError, HtmlTemplate},
    services::{auth::issue_token, oauth_secret, promotion as service},
    state::AppState,
};

const BASE: &str = "/admin/promotion";
fn bad(message: &str) -> AppError {
    AppError::BadRequest(message.into())
}
fn owner(actor: AdminSession) -> Result<(), AppError> {
    if actor.user_id != OWNER {
        return Err(AppError::Forbidden);
    }
    Ok(())
}
fn change(actor: AdminSession) -> Result<(), AppError> {
    owner(actor)?;
    if !actor.fresh {
        return Err(AppError::Classified(
            StatusCode::PRECONDITION_REQUIRED,
            "Подтвердите вход в разделе «Безопасность».",
            "admin_step_up",
        ));
    }
    Ok(())
}
fn provider(value: &str) -> Result<&str, AppError> {
    if service::PROVIDERS.contains(&value) {
        Ok(value)
    } else {
        Err(AppError::NotFound)
    }
}
fn label(provider: &str) -> &'static str {
    match provider {
        "metrika" => "Яндекс Метрика",
        "webmaster" => "Яндекс Вебмастер",
        "google" => "Google Search Console",
        "direct" => "Яндекс Директ",
        _ => "Сайт",
    }
}
fn same_site_url(state: &AppState, text: &str) -> Result<Url, AppError> {
    let url = Url::parse(text).map_err(|_| bad("Введите полный адрес страницы"))?;
    if ![&state.config.primary_origin, &state.config.docs_origin]
        .iter()
        .any(|o| o.origin() == url.origin())
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(bad("Укажите канонический адрес витрины или документации"));
    }
    Ok(url)
}

pub async fn index(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
) -> Result<Response, AppError> {
    page(state, actor, "overview".into(), ReportQuery::default()).await
}

#[derive(Default, Deserialize)]
pub struct ReportQuery {
    report: Option<String>,
    host: Option<String>,
    campaign: Option<String>,
}

pub async fn tab(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Path(tab): Path<String>,
    Query(query): Query<ReportQuery>,
) -> Result<Response, AppError> {
    page(state, actor, tab, query).await
}

fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.chars().take(140).collect(),
        Value::Number(_) | Value::Bool(_) => v.to_string(),
        _ => String::new(),
    }
}
fn report_rows(data: &Value, campaign: Option<i64>) -> (Vec<String>, Vec<Vec<String>>) {
    let source = data
        .as_array()
        .or_else(|| data["rows"].as_array())
        .or_else(|| data["data"].as_array())
        .or_else(|| data["sitemaps"].as_array())
        .or_else(|| data["uploads"].as_array());
    if let Some(source) = source {
        if let Some(keys) = source.first().and_then(|row| row.as_object()) {
            let headings = keys
                .keys()
                .filter(|k| k.as_str() != "Id" || source.len() < 50)
                .take(12)
                .cloned()
                .collect::<Vec<_>>();
            let rows = source
                .iter()
                .filter(|row| {
                    campaign.is_none_or(|id| {
                        row.get("CampaignId")
                            .is_none_or(|value| text(value) == id.to_string())
                    })
                })
                .take(100)
                .map(|row| {
                    headings
                        .iter()
                        .map(|key| {
                            if key == "Cost" || key.starts_with("Revenue_") {
                                return text(&row[key]).parse::<i64>().map_or_else(
                                    |_| "—".into(),
                                    |v| format!("{:.2}", v as f64 / 1_000_000.0),
                                );
                            }
                            if let Some(list) = row[key].as_array() {
                                return list
                                    .iter()
                                    .map(|item| text(item.get("name").unwrap_or(item)))
                                    .collect::<Vec<_>>()
                                    .join(" · ");
                            }
                            text(&row[key])
                        })
                        .collect()
                })
                .collect();
            return (headings, rows);
        }
    }
    let mut rows = Vec::new();
    flatten("", data, &mut rows, 0);
    (vec!["Показатель".into(), "Значение".into()], rows)
}
fn report_label(value: &str) -> String {
    match value {
        "overview" => "Сводка",
        "sitemaps" => "Карты сайта",
        "diagnostics" => "Диагностика",
        "index_history" => "История обхода",
        "in_search" => "Страницы в поиске",
        "QUERY" => "Поисковые запросы",
        "URL" => "Страницы в выдаче",
        "important" => "Важные страницы",
        "recrawl_quota" => "Квота переобхода",
        "recrawl" => "Очередь переобхода",
        "recrawl_request" => "Запрос на переобход",
        "inspection" => "Проверка URL в Google",
        "direct_goals" => "Конверсии по целям · автоматическая атрибуция",
        "crm_uploads" => "Проверка загрузок заказов CRM",
        "direct_cost" => "Расходы и конверсии кампаний",
        "direct_queries" => "Запросы из рекламы",
        "direct_placements" => "Показы по площадкам",
        "goals" => "Цели и синхронизация",
        "goal_report" => "Достижения целей",
        "offline_uploads" => "Загрузки офлайн-конверсий",
        "counter" => "Счётчик",
        "alice_import" => "Видимость в ответах Алисы · выгрузка",
        "web_generativeAi_page" => "ИИ в поиске Google по страницам",
        "webMultimodal_generativeAi_date" => "ИИ в визуальном поиске Google",
        "discover_generativeAi_date" => "ИИ в Google Discover",
        "web_overall_date" => "Поиск Google по дням",
        "web_overall_page_query" => "Страницы и запросы Google",
        "image_overall_date" => "Картинки Google",
        "video_overall_date" => "Видео Google",
        "news_overall_date" => "Новости в поиске Google",
        "discover_overall_date" => "Google Discover",
        "googleNews_overall_date" => "Google Новости",
        "webMultimodal_overall_date" => "Визуальный поиск Google",
        other => other,
    }
    .into()
}
fn flatten(prefix: &str, value: &Value, rows: &mut Vec<Vec<String>>, depth: usize) {
    if depth > 4 || rows.len() >= 60 {
        return;
    }
    if let Some(values) = value.as_object() {
        for (key, value) in values {
            let next = if prefix.is_empty() {
                key.to_string()
            } else {
                format!("{prefix} · {key}")
            };
            flatten(&next, value, rows, depth + 1);
        }
    } else if let Some(values) = value.as_array() {
        for (index, value) in values.iter().take(15).enumerate() {
            flatten(&format!("{prefix} · {}", index + 1), value, rows, depth + 1);
        }
    } else if !value.is_null() {
        rows.push(vec![prefix.to_owned(), text(value)]);
    }
}

async fn page(
    state: AppState,
    actor: AdminSession,
    tab: String,
    query: ReportQuery,
) -> Result<Response, AppError> {
    if !["overview", "search", "metrika", "direct", "connections", "value"].contains(&tab.as_str()) {
        return Err(AppError::NotFound);
    }
    let is_owner = actor.user_id == OWNER;
    let campaign_filter = query
        .campaign
        .as_deref()
        .and_then(|value| value.parse::<i64>().ok());
    if !is_owner {
        owner_or_read(&state, actor).await?;
        if tab == "connections" {
            return Err(AppError::Forbidden);
        }
    }
    let mut connections = Vec::new();
    for kind in service::PROVIDERS {
        let row:Option<(String,String,bool,bool,String,Value,String,bool)>=sqlx::query_as(
            "SELECT client_id,resource,credentials IS NOT NULL,requested_write,status,discovered,
            coalesce(to_char(last_ok AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI'),''),
            EXISTS(SELECT FROM promotion_oauth_state s WHERE s.provider=c.provider AND
                s.session_hash=$2 AND s.verifier LIKE 'manual:%' AND s.started_at>now()-interval '10 minutes')
            FROM promotion_connections c WHERE provider=$1")
            .bind(kind).bind(actor.digest.as_slice()).fetch_optional(&state.db).await?;
        let (client, resource, connected, write, status, discovered, last_ok, waiting_for_code) =
            row.unwrap_or_default();
        let options = if *kind == "metrika" {
            discovered
                .as_array()
                .into_iter()
                .flatten()
                .map(|item| (text(&item["id"]), text(&item["name"])))
                .collect()
        } else {
            Vec::new()
        };
        connections.push(view::ConnectionCard {
            waiting_for_code,
            kind: (*kind).into(),
            label: label(kind).into(),
            client,
            resource,
            connected,
            write,
            status: if status.is_empty() {
                "Не подключено".into()
            } else {
                status
            },
            options,
            last_ok,
        });
    }
    let provider_filter = match tab.as_str() {
        "search" => vec!["webmaster", "google"],
        "metrika" => vec!["metrika"],
        "value" => vec!["metrika","direct"],
        "direct" => vec!["direct"],
        "overview" => vec!["metrika", "direct", "google", "webmaster"],
        _ => vec![],
    };
    let mut raw:Vec<(String,String,String,Value,String)>=sqlx::query_as(
        "SELECT provider,report,resource,data,to_char(fetched_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI')
         FROM promotion_snapshots WHERE provider=ANY($1) AND report<>'campaigns' AND report<>'rub_spend'
           AND ($2::text IS NULL OR report=$2)
           AND (NOT $5 OR report IN ('direct_goals','crm_uploads')) AND ($3::text IS NULL OR resource LIKE $3||'%')
           AND ($4 OR report IN ('overview','direct_cost','web_overall_date','web_generativeAi_page'))
         ORDER BY provider,report,resource LIMIT 100"
    ).bind(provider_filter).bind(query.report.as_deref()).bind(query.host.as_deref().filter(|host|!host.is_empty())).bind(tab!="overview").bind(tab=="value").fetch_all(&state.db).await?;
    if tab == "search"
        && query
            .report
            .as_deref()
            .is_none_or(|value| value == "alice_import")
    {
        let imported: Vec<(String,String,String,Value,String)>=sqlx::query_as(
            "SELECT 'webmaster','alice_import',host,data,to_char(uploaded_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI')
             FROM promotion_alice_imports WHERE $1::text IS NULL OR host LIKE $1||'%'")
            .bind(query.host.as_deref().filter(|host|!host.is_empty())).fetch_all(&state.db).await?;
        raw.extend(imported);
    }
    let reports = raw
        .into_iter()
        .map(|(provider, report, resource, data, at)| {
            let (headings, rows) = report_rows(&data, campaign_filter);
            view::Report {
                provider: label(&provider).into(),
                report: report_label(&report),
                resource,
                headings,
                rows,
                at,
            }
        })
        .collect();
    let rules:Vec<(i64,bool,Option<i64>,String,Option<String>,bool,String)>=sqlx::query_as("SELECT campaign_id,enabled,
        spend_limit_kopecks,period,landing_path,require_purchase,outcome FROM promotion_rules ORDER BY campaign_id").fetch_all(&state.db).await?;
    let campaign_data:Option<Value>=sqlx::query_scalar("SELECT s.data FROM promotion_snapshots s JOIN promotion_connections c
        ON c.provider=s.provider AND c.resource=s.resource WHERE s.provider='direct' AND s.report='campaigns'").fetch_optional(&state.db).await?;
    let signals = if tab=="direct" { value::signals(&state).await? } else { Default::default() };
    let campaigns = campaign_data
        .as_ref()
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let id = row["Id"].as_i64()?;
            if campaign_filter.is_some_and(|wanted| wanted != id) {
                return None;
            }
            let (enabled, limit, period, path, purchase, outcome) = rules
                .iter()
                .find(|r| r.0 == id)
                .map(|r| (r.1, r.2, r.3.clone(), r.4.clone(), r.5, r.6.clone()))
                .unwrap_or_default();
            let current_goal = row["UnifiedCampaign"]["PriorityGoals"]["Items"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|g| text(&g["GoalId"]))
                .collect::<Vec<_>>()
                .join(", ");
            Some(view::Campaign {
                id,
                name: text(&row["Name"]),
                state: text(&row["State"]),
                enabled,
                limit: limit.map_or_else(String::new, |v| format!("{}.{:02}", v / 100, v % 100)),
                period,
                path: path.unwrap_or_default(),
                purchase,
                outcome,
                before: service::direct::goal_etag(row),
                current_goal,
                goal_signals: signals.get(&id).cloned(),
            })
        })
        .collect();
    let history: Vec<(String, String, String, String)> = sqlx::query_as(
        "SELECT provider,action,status,coalesce(result,'В очереди')
        FROM promotion_jobs ORDER BY enqueued_at DESC LIMIT 20",
    )
    .fetch_all(&state.db)
    .await?;
    let events: Vec<(String, String, i64)> = sqlx::query_as(
        "SELECT event,status,count(*) FROM promotion_events
        WHERE occurred_at>now()-interval '30 days' GROUP BY event,status ORDER BY event,status",
    )
    .fetch_all(&state.db)
    .await?;
    let (orders, gross, returns, income, free_files):(i64,i64,i64,i64,i64)=sqlx::query_as(
        "SELECT count(*),coalesce(sum(gross),0)::bigint,coalesce(sum(refunded),0)::bigint,
           coalesce(sum(platform_net),0)::bigint,
           (SELECT count(*) FROM module_file_issues WHERE free AND occurred_at>now()-interval '30 days')
         FROM promotion_order_value WHERE paid_at>now()-interval '30 days'"
    ).fetch_one(&state.db).await?;
    let summary: Option<String> = sqlx::query_scalar(
        "SELECT value #>> '{}' FROM site_settings WHERE key='promotion_ai_summary'",
    )
    .fetch_optional(&state.db)
    .await?;
    let scopes: Option<Value> =
        sqlx::query_scalar("SELECT value FROM site_settings WHERE key='promotion_indexnow_groups'")
            .fetch_optional(&state.db)
            .await?;
    let groups = service_indexnow_groups(scopes.as_ref());
    let index:Vec<(bool,i64,String,String)>=sqlx::query_as(
        "SELECT d.docs,(SELECT count(*) FROM public_indexnow_jobs WHERE on_docs=d.docs),
        coalesce((SELECT to_char(last_accepted_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI')
                    FROM public_indexnow_status WHERE on_docs=d.docs),''),
        coalesce((SELECT last_error FROM public_indexnow_jobs WHERE on_docs=d.docs AND last_error IS NOT NULL ORDER BY due_at DESC LIMIT 1),'')
        FROM (VALUES (false),(true)) d(docs)"
    ).fetch_all(&state.db).await?;
    let search = if tab == "search" && is_owner {
        Some(super::admin::search_settings(&state, false).await?)
    } else {
        None
    };
    let flag = |key| crate::services::site_flags::enabled(&state.db, key);
    let (live, goals, weekly) = tokio::try_join!(
        flag("promotion_metrika_live"),
        flag("promotion_sync_goals"),
        flag("promotion_ai_weekly")
    )?;
    let paid_goal:Option<(i64,i64)>=sqlx::query_as("SELECT g.counter,g.goal_id FROM promotion_goals g JOIN promotion_connections c
        ON c.provider='metrika' AND c.resource=g.counter::text WHERE g.event='market_paid' AND g.synced_at>now()-interval '1 day'")
        .fetch_optional(&state.db).await?;
    let value = if tab=="value" { Some(value::summary(&state).await?) } else { None };
    Ok(HtmlTemplate(view::PromotionPage {
        tab,
        owner: is_owner,
        host_filter: query.host.unwrap_or_default(),
        campaign_filter: campaign_filter.map(|id| id.to_string()).unwrap_or_default(),
        connections,
        reports,
        campaigns,
        orders,
        gross: format_money(gross),
        returns: format_money(returns),
        income: format_money(income),
        free_files,
        search,
        index,
        groups,
        live,
        goals,
        weekly,
        events,
        history,
        summary: summary.unwrap_or_default(),
        paid_goal,
        value,
    })
    .into_response())
}

async fn owner_or_read(state: &AppState, actor: AdminSession) -> Result<(), AppError> {
    let allowed:bool=sqlx::query_scalar("SELECT coalesce((SELECT allowed FROM user_permission_overrides
        WHERE user_id=u.id AND permission_code='promotion.read'),EXISTS(SELECT FROM role_permissions
        WHERE role_code=u.role_code AND permission_code='promotion.read')) FROM users u WHERE u.id=$1")
        .bind(actor.user_id).fetch_one(&state.db).await?;
    if allowed {
        Ok(())
    } else {
        Err(AppError::Forbidden)
    }
}

#[derive(Deserialize)]
pub struct Connect {
    client_id: String,
    client_secret: String,
    resource: Option<String>,
    write: Option<String>,
    manual: Option<String>,
}
pub async fn connect(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Path(kind): Path<String>,
    Form(form): Form<Connect>,
) -> Result<Response, AppError> {
    change(actor)?;
    let kind = provider(&kind)?;
    let client = form.client_id.trim();
    let value = form.client_secret.trim();
    let resource = form.resource.as_deref().unwrap_or("").trim();
    if client.is_empty()
        || client.len() > 240
        || value.len() > 512
        || resource.len() > 100
        || !resource
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_' | b'@'))
    {
        return Err(bad("Проверьте параметры OAuth"));
    }
    if kind == "metrika" && !resource.is_empty() && !resource.bytes().all(|c| c.is_ascii_digit()) {
        return Err(bad("Номер счётчика состоит из цифр"));
    }
    let secret = if value.is_empty() {
        let stored = service::connection(&state, kind)
            .await?
            .filter(|c| c.client_id == client)
            .ok_or_else(|| bad("Укажите секрет приложения"))?;
        stored.client_secret
    } else {
        oauth_secret::seal(value.as_bytes(), &format!("promotion/{kind}/client"))?
    };
    let digest = issue_token()?;
    let verifier = issue_token()?;
    let manual = kind != "google" && form.manual.is_some();
    let proof = if manual {
        format!("manual:{verifier}")
    } else {
        verifier.clone()
    };
    let browser = issue_token()?;
    let write = form.write.is_some();
    let mut tx = state.db.begin().await?;
    let attempt: i64 = sqlx::query_scalar(
        "INSERT INTO promotion_connections(provider,client_id,client_secret,resource,requested_write,status)
         VALUES($1,$2,$3,$4,$5,'Ожидает OAuth')
         ON CONFLICT(provider) DO UPDATE SET oauth_attempt=promotion_connections.oauth_attempt+1,
             status=CASE WHEN promotion_connections.credentials IS NULL THEN excluded.status ELSE promotion_connections.status END
         RETURNING oauth_attempt",
    )
    .bind(kind).bind(client).bind(&secret).bind(resource).bind(write).fetch_one(&mut *tx).await?;
    sqlx::query("DELETE FROM promotion_oauth_state WHERE provider=$1")
        .bind(kind)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO promotion_oauth_state(token_hash,session_hash,provider,verifier,write_requested,browser_hash,
        generation,client_id,client_secret,resource) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)")
        .bind(service::hash(&digest)).bind(actor.digest.as_slice()).bind(kind).bind(&proof).bind(write)
        .bind(service::hash(&browser)).bind(attempt).bind(client).bind(secret).bind(resource).execute(&mut *tx).await?;
    audit(&mut tx, actor, "oauth_connect", kind).await?;
    tx.commit().await?;
    let url = if manual {
        Url::parse(YANDEX_CODE_URL).map_err(anyhow::Error::from)?
    } else {
        callback_url(&state, kind)?
    };
    let mut authorize = Url::parse(service::oauth_urls(kind).0).map_err(anyhow::Error::from)?;
    authorize.query_pairs_mut().extend_pairs([
        ("client_id", client),
        ("redirect_uri", url.as_str()),
        ("response_type", "code"),
        ("state", &digest),
        ("code_challenge", &service::challenge(&verifier)),
        ("code_challenge_method", "S256"),
        ("scope", service::scope(kind, write)),
    ]);
    if kind == "google" {
        authorize
            .query_pairs_mut()
            .extend_pairs([("access_type", "offline"), ("prompt", "consent")]);
    }
    oauth_response(&state, authorize.as_str(), browser, 900)
}

fn callback_url(state: &AppState, provider: &str) -> Result<Url, AppError> {
    Ok(state
        .config
        .primary_origin
        .join(&format!("{BASE}/oauth/{provider}"))
        .map_err(anyhow::Error::from)?)
}

#[derive(Deserialize)]
pub struct Callback {
    state: String,
    code: Option<String>,
    error: Option<String>,
}
#[derive(sqlx::FromRow)]
struct PendingOAuth {
    verifier: String,
    write_requested: bool,
    generation: i64,
    client_id: String,
    client_secret: Vec<u8>,
    resource: String,
}
const OAUTH_COOKIE: &str = "miro_promotion_oauth";

fn oauth_response(
    state: &AppState,
    target: &str,
    browser: String,
    age: u64,
) -> Result<Response, AppError> {
    let cookie = Cookie::build((OAUTH_COOKIE, browser))
        .secure(state.config.primary_origin.scheme() == "https")
        .path("/admin/promotion/oauth")
        .http_only(true)
        .same_site(SameSite::Lax)
        .max_age(std::time::Duration::from_secs(age))
        .build();
    let mut response = super::visitor::no_store(Redirect::to(target));
    response.headers_mut().insert(
        axum::http::header::REFERRER_POLICY,
        axum::http::HeaderValue::from_static("no-referrer"),
    );
    response.headers_mut().append(
        axum::http::header::SET_COOKIE,
        cookie
            .encoded()
            .to_string()
            .parse()
            .map_err(anyhow::Error::from)?,
    );
    Ok(response)
}

pub async fn callback(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(kind): Path<String>,
    Query(form): Query<Callback>,
) -> Result<Response, AppError> {
    let kind = provider(&kind)?;
    let browser = headers
        .get_all(axum::http::header::COOKIE)
        .iter()
        .filter_map(|header| header.to_str().ok())
        .flat_map(Cookie::split_parse)
        .filter_map(Result::ok)
        .find(|cookie| cookie.name() == OAUTH_COOKIE)
        .ok_or(AppError::Forbidden)?;
    if form.state.len() != 43 || browser.value().len() != 43 {
        return Err(AppError::Forbidden);
    }
    let Some(pending)=sqlx::query_as::<_,PendingOAuth>(
        "DELETE FROM promotion_oauth_state o USING promotion_connections c
          WHERE c.provider=o.provider AND o.token_hash=$1 AND o.provider=$2 AND o.browser_hash=$3
          AND o.started_at>now()-interval '15 minutes' AND EXISTS (SELECT FROM admin_live_sessions a
            WHERE a.token_hash=o.session_hash AND a.user_id=$4 AND a.confirmed)
          RETURNING o.verifier,o.write_requested,o.generation,coalesce(o.client_id,c.client_id) AS client_id,
              coalesce(o.client_secret,c.client_secret) AS client_secret,coalesce(o.resource,c.resource) AS resource")
        .bind(service::hash(&form.state)).bind(kind).bind(service::hash(browser.value())).bind(OWNER)
        .fetch_optional(&state.db).await?
        else{return Err(bad("Разрешение устарело. Откройте подключение ещё раз."));};
    if form.error.is_some() {
        sqlx::query(
            "UPDATE promotion_connections SET status='Разрешение OAuth отклонено'
            WHERE provider=$1 AND oauth_attempt=$2 AND credentials IS NULL",
        )
        .bind(kind)
        .bind(pending.generation)
        .execute(&state.db)
        .await?;
    } else {
        if pending.verifier.starts_with("manual:") {
            return Err(AppError::Forbidden);
        }
        let code = form
            .code
            .ok_or_else(|| bad("От провайдера не получен код"))?;
        finish_connection(
            &state,
            kind,
            code,
            pending,
            callback_url(&state, kind)?.to_string(),
        )
        .await?;
    }
    oauth_response(&state, "/admin/promotion/connections", String::new(), 0)
}

const YANDEX_CODE_URL: &str = "https://oauth.yandex.ru/verification_code";

async fn finish_connection(
    state: &AppState,
    kind: &str,
    code: String,
    pending: PendingOAuth,
    redirect_uri: String,
) -> Result<(), AppError> {
    if code.is_empty() || code.len() > 1024 {
        return Err(bad("Проверьте код подтверждения"));
    }
    let conn = service::Connection {
        provider: kind.to_owned(),
        client_id: pending.client_id,
        client_secret: pending.client_secret,
        resource: pending.resource,
        credentials: None,
    };
    let verifier = pending.verifier.trim_start_matches("manual:");
    let creds = service::exchange(
        state,
        &conn,
        vec![
            ("grant_type", "authorization_code".into()),
            ("code", code),
            ("code_verifier", verifier.to_owned()),
            ("redirect_uri", redirect_uri),
        ],
        None,
        pending.write_requested,
    )
    .await
    .map_err(|_| bad("Сервис не принял код подтверждения. Запросите новый код через OAuth."))?;
    let mut tx = state.db.begin().await?;
    let changed = sqlx::query(
        "UPDATE promotion_connections SET credentials=$2,status='Проверяется',next_sync=now(),
            client_id=$4,client_secret=$5,requested_write=$6,
            measurement_secret=CASE WHEN resource=$7 THEN measurement_secret END,
            resource=$7,generation=generation+1,discovered='[]',last_ok=NULL,failures=0
         WHERE provider=$1 AND oauth_attempt=$3",
    )
    .bind(kind)
    .bind(service::seal_credentials(kind, &creds)?)
    .bind(pending.generation)
    .bind(conn.client_id)
    .bind(conn.client_secret)
    .bind(pending.write_requested)
    .bind(conn.resource)
    .execute(&mut *tx)
    .await?;
    if changed.rows_affected() != 1 {
        return Err(bad("Подключение уже заменено. Откройте настройки сервиса."));
    }
    sqlx::query("DELETE FROM promotion_snapshots WHERE provider=$1")
        .bind(kind)
        .execute(&mut *tx)
        .await?;
    if kind == "direct" {
        sqlx::query("UPDATE promotion_rules SET enabled=false,revision=revision+1")
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

#[derive(Deserialize)]
pub struct YandexCode {
    code: String,
}
pub async fn yandex_code(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Path(kind): Path<String>,
    Form(form): Form<YandexCode>,
) -> Result<Redirect, AppError> {
    owner(actor)?;
    let kind = provider(&kind)?;
    if kind == "google" {
        return Err(AppError::NotFound);
    }
    let pending:PendingOAuth=sqlx::query_as(
        "DELETE FROM promotion_oauth_state o USING promotion_connections c
        WHERE c.provider=o.provider AND o.provider=$1 AND o.session_hash=$2 AND o.verifier LIKE 'manual:%'
        AND o.started_at>now()-interval '10 minutes'
        RETURNING o.verifier,o.write_requested,o.generation,coalesce(o.client_id,c.client_id) AS client_id,
            coalesce(o.client_secret,c.client_secret) AS client_secret,coalesce(o.resource,c.resource) AS resource")
        .bind(kind).bind(actor.digest.as_slice()).fetch_optional(&state.db).await?
        .ok_or_else(||bad("Запросите код с этой страницы и завершите вход в течение 10 минут"))?;
    finish_connection(
        &state,
        kind,
        form.code.trim().to_owned(),
        pending,
        YANDEX_CODE_URL.into(),
    )
    .await?;
    Ok(Redirect::to("/admin/promotion/connections"))
}

async fn audit(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    actor: AdminSession,
    action: &str,
    target: &str,
) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO promotion_audit(actor_id,action,target) VALUES($1,$2,$3)")
        .bind(actor.user_id)
        .bind(action)
        .bind(target)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

#[derive(Deserialize)]
pub struct Operation {
    provider: String,
    action: String,
    target: Option<String>,
    before: Option<String>,
    value: Option<String>,
}
pub async fn action(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Form(form): Form<Operation>,
) -> Result<Redirect, AppError> {
    change(actor)?;
    let target = form.target.unwrap_or_default();
    let mut tx = state.db.begin().await?;
    let mut params = json!({});
    let back = match (form.provider.as_str(), form.action.as_str()) {
        ("local", "ai") => "/admin/promotion",
        (p, "sync" | "disconnect") => {
            provider(p)?;
            "/admin/promotion/connections"
        }
        ("metrika", "measurement_key" | "create_counter" | "webvisor_on" | "webvisor_off") => "/admin/promotion/metrika",
        ("webmaster", "sitemap" | "recrawl") | ("google", "sitemap" | "inspect") => {
            same_site_url(&state, &target)?;
            "/admin/promotion/search"
        }
        ("direct", "report") => "/admin/promotion/direct",
        ("direct", "apply_goal") => {
            let id = target
                .parse::<i64>()
                .map_err(|_| bad("Неверная кампания"))?;
            let value = parse_money(form.value.as_deref().unwrap_or(""))?
                .checked_mul(10_000)
                .ok_or_else(|| bad("Ценность слишком велика"))?;
            if value <= 0 {
                return Err(bad("Укажите ценность конверсии"));
            }
            let (counter,goal):(i64,i64)=sqlx::query_as("SELECT g.counter,g.goal_id FROM promotion_goals g
                JOIN promotion_connections c ON c.provider='metrika' AND c.resource=g.counter::text
                JOIN promotion_snapshots s ON s.provider='metrika' AND s.report='goal_report' AND s.resource=c.resource
                WHERE g.event='market_paid' AND g.synced_at>now()-interval '1 day'
                AND s.fetched_at>now()-interval '1 day' AND EXISTS (
                   SELECT FROM jsonb_array_elements_text(coalesce(s.data->'query'->'metrics','[]')) WITH ORDINALITY AS m(metric,n)
                   WHERE metric='ym:s:goal'||g.goal_id||'reaches' AND (s.data->'totals'->>(n::int-1))::float8>0)")
                .fetch_optional(&mut *tx).await?.ok_or_else(||bad("Метрика ещё не подтвердила достижения цели оплаты"))?;
            let campaigns:Value=sqlx::query_scalar("SELECT s.data FROM promotion_snapshots s JOIN promotion_connections c
                ON c.provider=s.provider AND c.resource=s.resource WHERE s.provider='direct' AND s.report='campaigns'")
                .fetch_one(&mut *tx).await?;
            let current = campaigns
                .as_array()
                .into_iter()
                .flatten()
                .find(|row| row["Id"].as_i64() == Some(id))
                .ok_or_else(|| bad("Кампания не найдена"))?;
            let before = service::direct::goal_etag(current);
            if form.before.as_deref() != Some(before.as_str()) {
                return Err(bad("Обновите сводку кампании"));
            }
            params = json!({"counter":counter,"goal":goal,"value":value,"before":before});
            "/admin/promotion/direct"
        }
        _ => return Err(bad("Недоступная операция")),
    };
    if form.action == "disconnect" {
        sqlx::query("UPDATE promotion_connections SET credentials=NULL,measurement_secret=NULL,generation=generation+1,
            oauth_attempt=oauth_attempt+1,status='Отключено' WHERE provider=$1")
            .bind(&form.provider).execute(&mut *tx).await?;
        sqlx::query("DELETE FROM promotion_oauth_state WHERE provider=$1")
            .bind(&form.provider)
            .execute(&mut *tx)
            .await?;
        if form.provider == "direct" {
            sqlx::query("UPDATE promotion_rules SET enabled=false,revision=revision+1")
                .execute(&mut *tx)
                .await?;
        }
    } else {
        if form.provider != "local" {
            let generation:i64=sqlx::query_scalar("SELECT generation FROM promotion_connections WHERE provider=$1 AND credentials IS NOT NULL")
                .bind(&form.provider).fetch_optional(&mut *tx).await?.ok_or_else(||bad("Сначала подключите сервис"))?;
            params["generation"] = json!(generation);
        }
        sqlx::query("INSERT INTO promotion_jobs(provider,action,target,params,actor_id) VALUES($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING")
            .bind(&form.provider).bind(&form.action).bind(target.trim()).bind(params).bind(actor.user_id).execute(&mut *tx).await?;
    }
    audit(&mut tx, actor, &form.action, &form.provider).await?;
    tx.commit().await?;
    Ok(Redirect::to(back))
}

pub const GROUPS: [(&str, &str); 9] = [
    ("module", "Карточки и видео"),
    ("catalog", "Разделы каталога"),
    ("docs", "Документация"),
    ("blog", "Блог"),
    ("news", "Новости"),
    ("authors", "Авторы"),
    ("integrations", "Интеграции"),
    ("forum", "Форум и ответы"),
    ("exchange", "Биржа и публичные задания"),
];
fn service_indexnow_groups(setting: Option<&Value>) -> Vec<(String, String, bool)> {
    GROUPS
        .into_iter()
        .map(|(key, label)| {
            (
                key.into(),
                label.into(),
                setting
                    .and_then(Value::as_array)
                    .is_none_or(|list| list.iter().any(|v| v == key)),
            )
        })
        .collect()
}

#[derive(Deserialize)]
pub struct Preferences {
    live: Option<String>,
    goals: Option<String>,
    weekly: Option<String>,
}
pub async fn preferences(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Form(form): Form<Preferences>,
) -> Result<Redirect, AppError> {
    change(actor)?;
    if form.live.is_some() {
        let ready:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM promotion_connections c JOIN promotion_snapshots s
            ON s.provider=c.provider AND s.resource=c.resource WHERE c.provider='metrika' AND s.report='counter'
            AND c.credentials IS NOT NULL)").fetch_one(&state.db).await?;
        if !ready {
            return Err(bad("Сначала подключите и проверьте счётчик"));
        }
    }
    let mut tx = state.db.begin().await?;
    for (flag, value) in [
        ("promotion_metrika_live", form.live),
        ("promotion_sync_goals", form.goals),
        ("promotion_ai_weekly", form.weekly),
    ] {
        sqlx::query(
            "INSERT INTO site_settings (key,value) VALUES($1,to_jsonb($2::boolean))
            ON CONFLICT(key) DO UPDATE SET value=excluded.value,updated_at=now()",
        )
        .bind(flag)
        .bind(value.is_some())
        .execute(&mut *tx)
        .await?;
    }
    audit(&mut tx, actor, "preferences", "metrika").await?;
    tx.commit().await?;
    Ok(Redirect::to("/admin/promotion/metrika"))
}

#[derive(Deserialize)]
pub struct SearchOptions {
    module: Option<String>,
    catalog: Option<String>,
    docs: Option<String>,
    blog: Option<String>,
    news: Option<String>,
    authors: Option<String>,
    integrations: Option<String>,
    forum: Option<String>,
    exchange: Option<String>,
    retry: Option<String>,
}
pub async fn search_options(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Form(form): Form<SearchOptions>,
) -> Result<Redirect, AppError> {
    change(actor)?;
    let mut tx = state.db.begin().await?;
    if form.retry.is_some() {
        sqlx::query("UPDATE public_indexnow_jobs SET due_at=now() WHERE last_error IS NOT NULL")
            .execute(&mut *tx)
            .await?;
    } else {
        let selected = [
            ("module", form.module),
            ("catalog", form.catalog),
            ("docs", form.docs),
            ("blog", form.blog),
            ("news", form.news),
            ("authors", form.authors), ("integrations", form.integrations),
            ("forum", form.forum), ("exchange", form.exchange),
        ]
        .into_iter()
        .filter_map(|(key, value)| value.map(|_| key))
        .collect::<Vec<_>>();
        sqlx::query(
            "INSERT INTO site_settings(key,value) VALUES ('promotion_indexnow_groups',$1)
            ON CONFLICT(key) DO UPDATE SET value=excluded.value,updated_at=now()",
        )
        .bind(json!(selected))
        .execute(&mut *tx)
        .await?;
    }
    audit(&mut tx, actor, "indexnow", "public").await?;
    tx.commit().await?;
    Ok(Redirect::to("/admin/promotion/search"))
}

fn format_money(value: i64) -> String {
    let absolute = value.unsigned_abs();
    format!(
        "{}{}.{:02} ₽",
        if value < 0 { "−" } else { "" },
        absolute / 100,
        absolute % 100
    )
}

fn parse_money(value: &str) -> Result<i64, AppError> {
    let value = value.trim();
    let (rub, fraction) = value.split_once(['.', ',']).unwrap_or((value, ""));
    let invalid = || bad("Введите сумму в рублях с точностью до двух знаков");
    if rub.is_empty()
        || fraction.len() > 2
        || !rub
            .bytes()
            .chain(fraction.bytes())
            .all(|c| c.is_ascii_digit())
    {
        return Err(invalid());
    }
    let amount = rub.parse::<i64>().map_err(|_| invalid())?;
    let pennies = fraction.parse::<i64>().unwrap_or(0) * if fraction.len() == 1 { 10 } else { 1 };
    amount
        .checked_mul(100)
        .and_then(|value| value.checked_add(pennies))
        .ok_or_else(invalid)
}

#[derive(Deserialize)]
pub struct Rule {
    enabled: Option<String>,
    limit: String,
    period: String,
    path: String,
    purchase: Option<String>,
}
pub async fn rule(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Path(id): Path<i64>,
    Form(form): Form<Rule>,
) -> Result<Redirect, AppError> {
    change(actor)?;
    let limit = (!form.limit.trim().is_empty())
        .then(|| parse_money(&form.limit))
        .transpose()?;
    let path = (!form.path.trim().is_empty()).then(|| form.path.trim().to_owned());
    let purchase = form.purchase.is_some();
    if !["day", "week"].contains(&form.period.as_str())
        || id <= 0
        || limit.is_some_and(|value| value <= 0)
    {
        return Err(bad("Проверьте порог и период правила"));
    }
    if let Some(path) = &path {
        let url = state
            .config
            .primary_origin
            .join(path)
            .map_err(anyhow::Error::from)?;
        if !path.starts_with('/')
            || url.path() != path
            || same_site_url(&state, url.as_str()).is_err()
            || url.origin() != state.config.primary_origin.origin()
            || (purchase
                && !path
                    .strip_prefix("/module/")
                    .is_some_and(|s| !s.is_empty() && !s.contains('/')))
        {
            return Err(bad(
                "Укажите публичный путь на витрине. Для проверки покупки нужна карточка модуля.",
            ));
        }
    }
    let mut tx = state.db.begin().await?;
    let enabled = form.enabled.is_some();
    if enabled && limit.is_none() && path.is_none() {
        return Err(bad("Добавьте хотя бы одно условие остановки"));
    }
    if enabled {
        let preview:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM promotion_rules WHERE campaign_id=$1 AND last_probe IS NOT NULL
            AND spend_limit_kopecks IS NOT DISTINCT FROM $2 AND period=$3 AND landing_path IS NOT DISTINCT FROM $4
            AND require_purchase=$5)").bind(id).bind(limit).bind(&form.period).bind(&path).bind(purchase).fetch_one(&mut *tx).await?;
        if !preview {
            return Err(bad(
                "Сохраните правила без включения и дождитесь первой проверки",
            ));
        }
    }
    sqlx::query("INSERT INTO promotion_rules(campaign_id,enabled,spend_limit_kopecks,period,landing_path,require_purchase)
        VALUES($1,$2,$3,$4,$5,$6) ON CONFLICT(campaign_id) DO UPDATE SET
          enabled=excluded.enabled,revision=promotion_rules.revision+1,spend_limit_kopecks=$3,period=$4,landing_path=$5,require_purchase=$6,
          consecutive_failures=0,last_probe=NULL,paused_at=NULL,outcome='',updated_at=now()")
        .bind(id).bind(enabled).bind(limit).bind(&form.period).bind(path).bind(purchase).execute(&mut *tx).await?;
    audit(&mut tx, actor, "direct_rule", &id.to_string()).await?;
    tx.commit().await?;
    Ok(Redirect::to("/admin/promotion/direct"))
}

#[derive(Deserialize)]
pub struct AliceImport {
    host: String,
    table: String,
}

pub async fn import_alice(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Form(form): Form<AliceImport>,
) -> Result<Redirect, AppError> {
    change(actor)?;
    let host = same_site_url(&state, &form.host)?;
    if host.path() != "/" {
        return Err(bad("Выберите витрину или документацию"));
    }
    let mut lines = form
        .table
        .trim_start_matches('\u{feff}')
        .lines()
        .filter(|line| !line.trim().is_empty());
    let titles = lines
        .next()
        .ok_or_else(|| bad("Вставьте строки таблицы вместе с заголовками"))?;
    let headings = titles.split('\t').map(str::trim).collect::<Vec<_>>();
    if !(2..=12).contains(&headings.len())
        || headings
            .iter()
            .any(|name| name.is_empty() || name.len() > 120)
        || headings
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            != headings.len()
    {
        return Err(bad(
            "Скопируйте таблицу из редактора вместе с первой строкой",
        ));
    }
    let mut data = Vec::new();
    for line in lines.take(501) {
        let cells = line.split('\t').map(str::trim).collect::<Vec<_>>();
        if cells.len() != headings.len() || cells.iter().any(|cell| cell.len() > 750) {
            return Err(bad("У всех строк должно быть одинаковое число колонок"));
        }
        let row = headings
            .iter()
            .zip(cells)
            .map(|(key, value)| (key.to_string(), json!(value)))
            .collect::<serde_json::Map<_, _>>();
        data.push(row);
    }
    if data.is_empty() || data.len() > 500 {
        return Err(bad("Вставьте от 1 до 500 строк"));
    }
    let mut tx = state.db.begin().await?;
    sqlx::query(
        "INSERT INTO promotion_alice_imports(host,data) VALUES($1,$2)
        ON CONFLICT(host) DO UPDATE SET data=excluded.data,uploaded_at=now()",
    )
    .bind(host.as_str())
    .bind(json!(data))
    .execute(&mut *tx)
    .await?;
    audit(&mut tx, actor, "alice_import", host.as_str()).await?;
    tx.commit().await?;
    Ok(Redirect::to("/admin/promotion/search"))
}

pub async fn alice_probe(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
) -> Result<Response, AppError> {
    owner(actor)?;
    let answer = super::alice::probe(&state).await?;
    Ok(super::visitor::no_store((
        [(
            axum::http::header::CONTENT_TYPE,
            "text/plain; charset=utf-8",
        )],
        answer,
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_money_input() {
        assert_eq!(parse_money("490,5").unwrap(), 49_050);
        assert_eq!(parse_money("1.01").unwrap(), 101);
        assert!(parse_money("2.001").is_err());
        assert!(parse_money("-2").is_err());
        assert!(parse_money("9223372036854775807").is_err());
    }
}
