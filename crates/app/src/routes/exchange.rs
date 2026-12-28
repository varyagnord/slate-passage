use super::{
    auth::{AdminSession, require_same_origin},
    customer, visitor,
};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    services::{
        chat_hub::{ExchangeFeedEvent, WS_PING_INTERVAL, WS_PONG_TIMEOUT},
        exchange::{
            self, AdminDisputeRow, ExchangeBidRow, ExchangeDealDetailRow, ExchangeMilestoneRow,
        },
        exchange_domain::{OcmodGateStatus, detect_contact_leak},
    },
    state::AppState,
};
use axum::{
    Form, Json,
    body::Bytes,
    extract::{
        Extension, Multipart, Path, Query, State,
        ws::{Message as WsMessage, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{Html, IntoResponse, Redirect, Response},
};
use miropencart_templates::{
    Kopecks,
    exchange::{
        AdminDisputeView, AdminExchangeTemplate, ExchangeAiBriefPanelTemplate, ExchangeBidView,
        ExchangeDealChatBlockTemplate, ExchangeDealMessageView, ExchangeDealMilestonesBlockTemplate,
        ExchangeDealTemplate, ExchangeFixedServiceView, ExchangeIndexTemplate, ExchangeNewTemplate,
        ExchangeMilestoneView, ExchangeTaskBidsBlockTemplate, ExchangeTaskDetailTemplate,
        ExchangeTaskView, MatchedModuleView, SynergyNodeView,
    },
};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::{OwnedSemaphorePermit, broadcast};
use uuid::Uuid;

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct FeedQuery {
    pub category: String,
    pub from_forum: String,
    pub module: String,
    pub service: String,
    pub template: String,
    pub q: String,
    pub sort: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct BidForm {
    pub price_rub: i64,
    pub days: i32,
    pub pitch: String,
    pub boost: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct AcceptBidForm {
    pub bid_id: Uuid,
    pub settlement_mode: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct CreateTaskForm {
    #[serde(default)]
    pub brief: String,
    pub illustrations: String,
    pub title: String,
    pub summary: String,
    pub category: String,
    pub oc_version: String,
    pub php_version: String,
    pub theme_name: String,
    pub budget_min_rub: i64,
    pub budget_max_rub: i64,
    pub deadline_days: i32,
    pub settlement_mode: String,
    pub is_urgent: String,
    pub is_private_nda: String,
    pub is_friendly_repeat: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct AdminSettingsForm {
    pub invoice_enabled: String,
    pub npd_enabled: String,
    pub card_enabled: String,
    pub card_limit_rub: i32,
    pub card_mandate:String, pub card_agreement:String,

    pub revision: i64,
    pub enabled: String,
    pub fee_standard_bps: i32,
    pub fee_pro_bps: i32,
    pub fee_friendly_bps: i32,
    pub b2b_surcharge_bps: i32,
    pub pro_monthly_rub: i64,
    pub urgent_boost_rub: i64,
    pub bid_boost_rub: i64,
    pub nda_private_rub: i64,
    pub pro_head_start_minutes: i32,
    pub auto_accept_days: i32,
    pub require_ocmod_scan: String,

    pub allow_b2b_nominal_escrow: String,
    pub notify_tg_max_on_new_task: String,
    pub anti_bypass_guard_enabled: String,
    pub ai_brief_enabled: String,
}

#[derive(Default, Deserialize)]
pub struct ResolveDisputeForm {
    pub buyer_refund_percent: i64,
    pub basis:String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct AiBriefQuery {
    #[serde(alias = "summary")]
    pub goal: String,
    pub oc_version: String,
}

fn private_no_store(inner: impl IntoResponse) -> Response {
    let mut resp = super::visitor::no_store(inner);
    resp.headers_mut()
        .insert("x-robots-tag", HeaderValue::from_static("noindex, nofollow"));
    resp.headers_mut()
        .insert(header::REFERRER_POLICY, HeaderValue::from_static("same-origin"));
    resp
}

fn checked(v: &str) -> bool {
    matches!(v, "1" | "on" | "true")
}

fn is_hx(headers: &HeaderMap) -> bool {
    headers.get("hx-request").is_some_and(|v| v == "true")
}

fn with_toast(mut resp: Response, message: &str, tone: &str) -> Response {
    crate::delivery::vary_hx_request(&mut resp);
    let trig = json!({ "miro:toast": { "message": message, "tone": tone } }).to_string();
    if let Ok(val) = HeaderValue::from_str(&trig) {
        resp.headers_mut()
            .insert(axum::http::header::HeaderName::from_static("hx-trigger"), val);
    }
    resp
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct DealMessageForm {
    pub body: String,
    pub milestone_id: Option<Uuid>,
}

struct TaskPrefill {
    category: String,
    active_template: String,
    module_slug: String,
    module_title: String,
    title: String,
    summary: String,
    oc_version: String,
    budget_min: String,
    budget_max: String,
    deadline_days: String,
}

async fn resolve_task_prefill(state: &AppState, q: &FeedQuery) -> Result<TaskPrefill, AppError> {
    let mut prefill = TaskPrefill {
        category: q.category.clone(),
        active_template: String::new(),
        module_slug: String::new(),
        module_title: String::new(),
        title: String::new(),
        summary: String::new(),
        oc_version: String::new(),
        budget_min: String::new(),
        budget_max: String::new(),
        deadline_days: String::new(),
    };

    let mod_slug = q.module.trim();
    if !mod_slug.is_empty()
        && mod_slug.len() <= 80
        && mod_slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        let found: Option<(String, Vec<String>)> = sqlx::query_as(
            "SELECT m.title, ARRAY(SELECT coalesce((SELECT b.label FROM cms_builds b WHERE b.code=build LIMIT 1), build) FROM unnest(m.compatible_builds) build) FROM modules m WHERE m.slug=$1 AND m.status='published' AND NOT m.is_demo LIMIT 1",
        )
        .bind(mod_slug)
        .fetch_optional(&state.db)
        .await?;
        if let Some((mod_title, builds)) = found {
            prefill.module_slug = mod_slug.to_owned();
            prefill.module_title = mod_title.clone();
            prefill.oc_version = builds.first().cloned().unwrap_or_default();
            let action_label = if q.service == "adapt" {
                "Адаптация модуля"
            } else {
                "Установка и адаптация модуля"
            };
            prefill.title = format!("{action_label} «{mod_title}» под шаблон магазина")
                .chars()
                .take(140)
                .collect();
            let compat_note = if builds.is_empty() {
                String::new()
            } else {
                format!(" Поддерживаемые сборки: {}.", builds.join(", "))
            };
            prefill.summary = format!(
                "Нужна установка и проверка совместимости модуля «{mod_title}» (/module/{mod_slug}) на магазине OpenCart / ocStore.{compat_note} Задачи: поставить архив без правки ядра, адаптировать вывод под текущий шаблон и проверить работу на тестовой копии."
            );
            prefill.budget_min = "3000".to_owned();
            prefill.budget_max = "6000".to_owned();
            prefill.deadline_days = "2".to_owned();
            return Ok(prefill);
        }
    }

    match q.template.trim() {
        "vat5" | "checks" => {
            prefill.active_template = "vat5".to_owned();
            prefill.category = "54fz-payments".to_owned();
            prefill.title = "Проверить ставку НДС в электронном чеке 54-ФЗ".to_owned();
            prefill.summary = "Сверьте ставку в заказе и в электронном чеке с настройками магазина. Покажите результат на тестовых данных для оплаты и возврата без правки ядра.".to_owned();
            prefill.oc_version = "ocStore 3".to_owned();
            prefill.budget_min = "8500".to_owned();
            prefill.budget_max = "15000".to_owned();
            prefill.deadline_days = "4".to_owned();
        }
        "cwv" | "speed" => {
            prefill.active_template = "cwv".to_owned();
            prefill.category = "speed-cwv".to_owned();
            prefill.title = "Ускорить загрузку каталога на телефоне".to_owned();
            prefill.summary = "При выборе фильтра товары появляются с задержкой. Найдите причину и сравните время загрузки и LCP до и после изменений на одной категории.".to_owned();
            prefill.oc_version = "ocStore 3".to_owned();
            prefill.budget_min = "12000".to_owned();
            prefill.budget_max = "22000".to_owned();
            prefill.deadline_days = "6".to_owned();
        }
        "1c" => {
            prefill.active_template = "1c".to_owned();
            prefill.category = "erp-1c-sync".to_owned();
            prefill.title = "Настроить обмен заказами и остатками с 1С".to_owned();
            prefill.summary = "Передавайте новые заказы в 1С, а остатки по складам — в магазин. Покажите на примере, что при повторном обмене заказ не дублируется.".to_owned();
            prefill.oc_version = "ocStore 3".to_owned();
            prefill.budget_min = "28000".to_owned();
            prefill.budget_max = "45000".to_owned();
            prefill.deadline_days = "12".to_owned();
        }
        _ => {}
    }

    Ok(prefill)
}

fn extract_initials(name: &str) -> String {
    let parts: Vec<char> = name
        .split_whitespace()
        .filter_map(|w| w.chars().find(|c| c.is_alphanumeric()))
        .take(2)
        .collect();
    if parts.len() == 2 {
        parts.into_iter().flat_map(|c| c.to_uppercase()).collect()
    } else {
        name.chars()
            .filter(|c| c.is_alphanumeric())
            .take(2)
            .flat_map(|c| c.to_uppercase())
            .collect()
    }
}

fn format_oc_label(raw: &str) -> String {
    let v = raw.trim();
    if v.is_empty() || v == "Не указана" {
        return "Не указана".to_owned();
    }
    let lower = v.to_lowercase();
    if lower.contains("opencart") || lower.contains("ocstore") {
        v.to_owned()
    } else {
        format!("OpenCart {v}")
    }
}

fn format_php_label(raw: &str) -> String {
    let v = raw.trim();
    if v.is_empty() || v == "Не указана" {
        return "Не указана".to_owned();
    }
    if v.to_lowercase().contains("php") {
        v.to_owned()
    } else {
        format!("PHP {v}")
    }
}

pub async fn index(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Query(q): Query<FeedQuery>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, AppError> {
    let (settings, viewer) = tokio::try_join!(
        exchange::load_settings_cached(&state),
        customer::current(&state, &headers),
    )?;
    let viewer_is_pro = if let Some(u) = viewer.as_ref() {
        exchange::is_pro_executor_cached(&state, u.id).await?
    } else {
        false
    };
    let (mut tasks, services) = if settings.enabled {
        tokio::try_join!(
            exchange::list_public_tasks(&state, Some(&q.category), viewer_is_pro),
            exchange::list_fixed_services(&state),
        )?
    } else {
        (vec![], vec![])
    };
    if !tasks.is_empty() {
        let paths: Vec<_> = tasks.iter().map(|t| format!("/exchange/tasks/{}", t.slug)).collect();
        let rows: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT path,title,summary FROM public_locale_ready WHERE NOT on_docs AND lang=$1 AND path=ANY($2)"
        ).bind(&lang).bind(&paths).fetch_all(&state.db).await?;
        let mut copy: std::collections::HashMap<_, _> = rows.into_iter().map(|(p, t, s)| (p, (t, s))).collect();
        for (task, path) in tasks.iter_mut().zip(paths) {
            if let Some((title, summary)) = copy.remove(&path) {
                task.title = title;
                task.summary = summary;
            }
        }
    }
    let total_tasks_count = tasks.len();
    let query_norm = q.q.trim().to_lowercase();
    if !query_norm.is_empty() {
        tasks.retain(|t| {
            t.title.to_lowercase().contains(&query_norm)
                || t.summary.to_lowercase().contains(&query_norm)
                || t.oc_version.to_lowercase().contains(&query_norm)
                || t.php_version.to_lowercase().contains(&query_norm)
                || t.buyer_name.to_lowercase().contains(&query_norm)
        });
    }
    match q.sort.trim() {
        "fewest_bids" => tasks.sort_by_key(|t| t.bids_count),
        "budget_desc" => tasks.sort_by(|a, b| b.budget_max_kopecks.cmp(&a.budget_max_kopecks)),
        _ => {}
    }
    let prefill = resolve_task_prefill(&state, &q).await?;
    let tpl = ExchangeIndexTemplate {
        lang,
        enabled: settings.enabled,
        suggest: settings.ai_brief_enabled,
        b2b: settings.allow_b2b_nominal_escrow,
        active_category: q.category,
        active_query: q.q.trim().to_owned(),
        active_sort: match q.sort.trim() {
            "fewest_bids" => "fewest_bids".to_owned(),
            "budget_desc" => "budget_desc".to_owned(),
            _ => "default".to_owned(),
        },
        total_tasks_count,
        from_forum_slug: q.from_forum,
        prefill_module_slug: prefill.module_slug,
        prefill_module_title: prefill.module_title,
        prefill_title: prefill.title,
        prefill_summary: prefill.summary,
        prefill_oc_version: prefill.oc_version,
        signed_in: viewer.is_some(),
        viewer_is_pro,
        fee_standard_pct: (settings.fee_standard_bps as f64 / 100.0).to_string().replace(".", ","),
        fee_pro_pct: (settings.fee_pro_bps as f64 / 100.0).to_string().replace(".", ","),
        fee_friendly_pct: (settings.fee_friendly_bps as f64 / 100.0).to_string().replace(".", ","),
        tasks: tasks
            .into_iter()
            .map(|t| ExchangeTaskView {
                slug: t.slug,
                title: t.title,
                summary: t.summary,
                buyer_photo: t.buyer_photo,
                buyer_name: t.buyer_name.clone(),
                buyer_initials: extract_initials(&t.buyer_name),
                category: t.category,
                oc_version: format_oc_label(&t.oc_version),
                php_version: format_php_label(&t.php_version),
                theme_name: t.theme_name,
                budget_min: Kopecks(t.budget_min_kopecks).to_string(),
                budget_max: Kopecks(t.budget_max_kopecks).to_string(),
                deadline_days: t.deadline_days,
                settlement_mode: t.settlement_mode,
                is_urgent: t.is_urgent,
                is_friendly_repeat: t.is_friendly_repeat,
                bids_count: t.bids_count,
                created_at: t.created_at_label,
                pro_head_start_active: t.pro_head_start_active,
            })
            .collect(),
        services: services
            .into_iter()
            .map(|s| ExchangeFixedServiceView {
                slug: s.slug,
                module_slug: s.module_slug,
                module_title: s.module_title,
                author_photo: s.author_photo,
                author_name: s.author_name.clone(),
                author_initials: extract_initials(&s.author_name),
                title: s.title,
                description: s.description,
                oc_versions: s.oc_versions,
                module_price: Kopecks(s.module_price_kopecks).to_string(),
                setup_price: Kopecks(s.setup_price_kopecks).to_string(),
                turnaround_days: s.turnaround_days,
                orders_count: s.orders_count,
            })
            .collect(),
    };
    Ok(HtmlTemplate(tpl))
}

pub async fn new_task_page(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Query(q): Query<FeedQuery>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, AppError> {
    let (settings, viewer) = tokio::try_join!(
        exchange::load_settings_cached(&state),
        customer::current(&state, &headers),
    )?;
    let viewer_is_pro = if let Some(u) = viewer.as_ref() {
        exchange::is_pro_executor_cached(&state, u.id).await?
    } else {
        false
    };
    let prefill = resolve_task_prefill(&state, &q).await?;
    let cards=super::exchange_cards::offered(&state,&settings);
    let tpl = ExchangeNewTemplate {
        invoice_enabled:settings.invoice_enabled,card_enabled:cards,card_limit_rub:settings.card_limit_rub,
        lang,
        enabled: settings.enabled && (cards || settings.invoice_enabled),
        suggest: settings.ai_brief_enabled,
        b2b: settings.allow_b2b_nominal_escrow,
        active_category: prefill.category,
        active_template: prefill.active_template,
        from_forum_slug: q.from_forum,
        prefill_module_slug: prefill.module_slug,
        prefill_module_title: prefill.module_title,
        prefill_title: prefill.title,
        prefill_summary: prefill.summary,
        prefill_oc_version: prefill.oc_version,
        prefill_budget_min: prefill.budget_min,
        prefill_budget_max: prefill.budget_max,
        prefill_deadline_days: prefill.deadline_days,
        signed_in: viewer.is_some(),
        viewer_is_pro,
        fee_standard_pct: (settings.fee_standard_bps as f64 / 100.0).to_string().replace(".", ","),
        fee_pro_pct: (settings.fee_pro_bps as f64 / 100.0).to_string().replace(".", ","),
        fee_friendly_pct: (settings.fee_friendly_bps as f64 / 100.0).to_string().replace(".", ","),
    };
    Ok(HtmlTemplate(tpl))
}

pub async fn ai_brief_preview(
    State(state): State<AppState>,
    Query(query): Query<AiBriefQuery>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, AppError> {
    let settings = exchange::load_settings_cached(&state).await?;
    let req: AiBriefQuery = if headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.contains("application/json"))
    {
        serde_json::from_slice(&body).unwrap_or(query)
    } else if !body.is_empty() {
        serde_urlencoded::from_bytes(&body).unwrap_or(query)
    } else {
        query
    };

    if !settings.enabled || !settings.ai_brief_enabled {
        if is_hx(&headers) {
            return Ok(Html("<div class=\"text-secondary small\">ИИ-бриф временно отключён администратором.</div>").into_response());
        }
        return Ok(Json(json!({ "enabled": false, "matches": [], "synergy_graph": [] })).into_response());
    }
    let (matches, synergy) = tokio::try_join!(
        exchange::match_catalog_solutions_cached(&state, &req.goal),
        exchange::synergy_graph_cached(&state, "", &req.oc_version, &req.goal),
    )?;
    if is_hx(&headers) {
        let lower = req.goal.to_lowercase();
        let (category, complexity, min_rub, max_rub, days) = if lower.contains("обмен")
            || lower.contains("1с")
            || lower.contains("api")
            || lower.contains("crm")
        {
            ("integrations", "Средняя / высокая", 18000, 45000, 7)
        } else if lower.contains("оплат") || lower.contains("чек") || lower.contains("эквайр") {
            ("payment-delivery", "Средняя", 12000, 28000, 5)
        } else if lower.contains("верст") || lower.contains("шаблон") || lower.contains("tema") {
            ("themes", "Средняя", 9000, 22000, 4)
        } else if lower.contains("seo") || lower.contains("скорост") || lower.contains("кэш") {
            ("seo-perf", "Низкая / средняя", 7000, 18000, 3)
        } else {
            ("custom-dev", "Средняя", 10000, 25000, 5)
        };
        let checklist = vec![
            format!("Совместимость со сборкой {}", if req.oc_version.trim().is_empty() { "ocStore 3.x / OpenCart 3.x" } else { req.oc_version.trim() }),
            "Установка и удаление без правки core-файлов (через OCMOD)".to_owned(),
            "Прохождение автосканера безопасности и тест на staging-копии".to_owned(),
        ];
        let matched_modules = matches
            .iter()
            .map(|m| MatchedModuleView {
                slug: m.slug.clone(),
                title: m.title.clone(),
                summary: m.summary.clone(),
                price: Kopecks(m.price_kopecks).to_string(),
            })
            .collect();
        let synergy_nodes = synergy
            .iter()
            .map(|n| SynergyNodeView {
                node_kind: n.node_kind.clone(),
                slug: n.slug.clone(),
                title: n.title.clone(),
                subtitle: n.subtitle.clone(),
                price: if n.price_kopecks > 0 { Kopecks(n.price_kopecks).to_string() } else { String::new() },
            })
            .collect();
        let mut resp = HtmlTemplate(ExchangeAiBriefPanelTemplate {
            category: category.to_owned(),
            complexity: complexity.to_owned(),
            suggested_budget_min: min_rub,
            suggested_budget_max: max_rub,
            suggested_days: days,
            checklist,
            matched_modules,
            synergy_nodes,
        })
        .into_response();
        crate::delivery::vary_hx_request(&mut resp);
        return Ok(resp);
    }

    let payload: Vec<_> = matches
        .iter()
        .map(|m| {
            json!({
                "slug": m.slug,
                "title": m.title,
                "summary": m.summary,
                "license_price": Kopecks(m.price_kopecks).to_string(),
                "bundle_setup_price": "3 500 ₽"
            })
        })
        .collect();
    let synergy_payload: Vec<_> = synergy
        .iter()
        .map(|n| {
            json!({
                "node_kind": n.node_kind,
                "slug": n.slug,
                "title": n.title,
                "subtitle": n.subtitle,
                "price": if n.price_kopecks > 0 { Kopecks(n.price_kopecks).to_string() } else { String::new() },
                "relevance": n.relevance
            })
        })
        .collect();
    Ok(Json(json!({
        "enabled": true,
        "oc_version": req.oc_version,
        "matches": payload,
        "synergy_graph": synergy_payload
    }))
    .into_response())
}

pub async fn create_task(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
    Form(form): Form<CreateTaskForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let (user_opt, settings) = tokio::try_join!(
        customer::current(&state, &headers),
        exchange::load_settings_cached(&state),
    )?;
    let user = user_opt.ok_or(AppError::Unauthorized)?;
    if !settings.enabled {
        return Err(AppError::Classified(
            StatusCode::FORBIDDEN,
            "Биржа временно недоступна",
            "forbidden",
        ));
    }

    let title = form.title.trim();
    let summary = form.summary.trim();
    let brief = form.brief.trim();
    if brief.chars().count()>24000 || brief.chars().any(|c|c.is_control() && !c.is_whitespace()) {
        return Err(AppError::BadRequest("Техническое задание должно содержать до 24 000 символов обычного текста.".into()));
    }
    let title_len = title.chars().count();
    let summary_len = summary.chars().count();
    if !(8..=200).contains(&title_len) || !(20..=8000).contains(&summary_len) {
        return Err(AppError::BadRequest(
            "Заголовок должен быть от 8 до 200 символов, описание задачи — от 20 до 8000 символов".into(),
        ));
    }

    if form.budget_min_rub < 500 || form.budget_max_rub < form.budget_min_rub || form.budget_max_rub > 50_000_000 {
        return Err(AppError::BadRequest("Проверьте границы бюджета. Минимум 500 ₽, верхняя граница не ниже минимальной.".into()));
    }
    let min_rub = form.budget_min_rub.clamp(500, 50_000_000);
    let max_rub = form.budget_max_rub.clamp(min_rub, 50_000_000);
    let min_k = min_rub.saturating_mul(100);
    let max_k = max_rub.saturating_mul(100);
    if checked(&form.is_urgent) || checked(&form.is_private_nda) || checked(&form.is_friendly_repeat) {
        return Err(AppError::BadRequest("Продвижение и специальные тарифы пока недоступны.".into()));
    }
    let pages = super::exchange_brief::prepare(&form.illustrations).await?;
    let mut tx = state.db.begin().await?;
    let settings = exchange::lock_intake(&mut tx).await?;
    super::exchange_cards::check_route(&state,&settings,&form.settlement_mode,max_k)?;
    if form.settlement_mode=="b2b_elba_nominal" {
        return Err(AppError::BadRequest("Задачи с оплатой по счёту отключены.".into()));
    }
    let is_urgent = checked(&form.is_urgent);
    let is_private_nda = checked(&form.is_private_nda);
    let is_friendly = checked(&form.is_friendly_repeat);
    let settlement = if form.settlement_mode=="agent_transfer" { "agent_transfer" } else if form.settlement_mode == "b2b_elba_nominal" && settings.allow_b2b_nominal_escrow {
        "b2b_elba_nominal"
    } else {
        "b2c_cloudpayments"
    };

    let boost_paid = (if is_urgent { settings.urgent_boost_kopecks } else { 0 })
        + (if is_private_nda { settings.nda_private_kopecks } else { 0 });

    let slug = format!(
        "task-{}",
        Uuid::new_v4().simple().to_string()[..10].to_ascii_lowercase()
    );

    if !matches!(form.category.as_str(),""|"custom-dev"|"54fz-payments"|"speed-cwv"|"erp-1c-sync"|"themes")
        || !(1..=180).contains(&form.deadline_days) || form.oc_version.chars().count()>80 || form.php_version.chars().count()>40
        || !matches!(form.settlement_mode.as_str(),"b2c_cloudpayments"|"b2b_elba_nominal"|"agent_transfer") {
        return Err(AppError::BadRequest("Проверьте категорию, версии, способ оплаты и срок задачи.".into()));
    }
    let category = if form.category.trim().is_empty() {
        "custom-dev"
    } else {
        form.category.trim()
    };
    let oc_version = if form.oc_version.trim().is_empty() {
        "Не указана"
    } else {
        form.oc_version.trim()
    };

    let task_id: Uuid = sqlx::query_scalar(
        "INSERT INTO exchange_tasks
            (slug, buyer_id, title, summary, spec_markdown, category, oc_version, php_version,
             theme_name, budget_min_kopecks, budget_max_kopecks, deadline_days, settlement_mode,
             is_urgent, is_private_nda, is_friendly_repeat, boost_paid_kopecks, visible_to_all_at, source_lang)
         VALUES ($1, $2, $3, $4, $18, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16,
                 now() + make_interval(mins => $17), $19) RETURNING id",
    )
    .bind(&slug)
    .bind(user.id)
    .bind(title)
    .bind(summary)
    .bind(category)
    .bind(oc_version)
    .bind(if form.php_version.trim().is_empty() { "Не указана" } else { form.php_version.trim() })
    .bind(form.theme_name.trim())
    .bind(min_k)
    .bind(max_k)
    .bind(form.deadline_days.clamp(1, 180))
    .bind(settlement)
    .bind(is_urgent)
    .bind(is_private_nda)
    .bind(is_friendly)
    .bind(boost_paid)
    .bind(settings.pro_head_start_minutes)
    .bind(brief)
    .bind(&lang)
    .fetch_one(&mut *tx)
    .await?;
    if !pages.is_empty() {
        sqlx::query("INSERT INTO exchange_brief_pages(task_id,position,image)
            SELECT $1,n::smallint,img FROM unnest($2::bytea[]) WITH ORDINALITY AS p(img,n)")
            .bind(task_id).bind(pages).execute(&mut *tx).await?;
    }
    tx.commit().await?;

    state.cache.bump_exchange();
    if !is_private_nda {
        state.chat_hub.publish_exchange_feed(ExchangeFeedEvent::TaskCreated {
            slug: slug.clone(),
            title: title.to_owned(),
            category: category.to_owned(),
            budget_label: format!("{} – {}", Kopecks(min_k), Kopecks(max_k)),
            oc_version: oc_version.to_owned(),
            is_urgent,
        });
    }
    Ok(Redirect::to(&miropencart_templates::locale::path(
        &lang,
        &format!("/exchange/tasks/{slug}"),
    ))
    .into_response())
}

pub async fn task_detail(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path(slug): Path<String>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    if !exchange::load_settings_cached(&state).await?.enabled { return Err(AppError::NotFound); }
    let (viewer, task_opt) = tokio::try_join!(
        customer::current(&state, &headers),
        exchange::load_task_for_route(&state, &slug),
    )?;
    let Some(mut task) = task_opt else {
        return Err(AppError::NotFound);
    };

    if task.is_private_nda && viewer.as_ref().is_none_or(|v| v.id != task.buyer_id) {
        let is_pro = if let Some(v) = viewer.as_ref() {
            exchange::is_pro_executor_cached(&state, v.id).await?
        } else {
            false
        };
        if !is_pro {
            return Err(AppError::Classified(
                StatusCode::FORBIDDEN,
                "Закрытый NDA-тендер доступен только PRO-исполнителям с подписанным ПЭП-договором",
                "forbidden",
            ));
        }
    }

    let task_id = task.id;
    let load_bids_from_db = |pool: sqlx::PgPool, tid: Uuid, locale:String| async move {
        sqlx::query_as::<_, ExchangeBidRow>(
            "SELECT b.id, b.executor_id, coalesce(u.photo_id::text,'') AS executor_photo, coalesce(u.display_name, 'Исполнитель') AS executor_name,
                    (s.seller_id IS NOT NULL) AS executor_pro,
                    b.price_kopecks, b.days, coalesce(tr.title,b.pitch) AS pitch, b.is_boosted, b.contact_leak_flagged, b.status,
                    to_char(b.created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI') AS created_at_label
             FROM exchange_bids b
             JOIN exchange_tasks et ON et.id=b.task_id
             LEFT JOIN community_ready tr ON tr.path='/exchange/tasks/'||et.slug||'#bid-'||b.id AND tr.lang=$2
             JOIN users u ON u.id = b.executor_id
             LEFT JOIN exchange_pro_subscriptions s
               ON s.seller_id = b.executor_id AND s.status = 'active' AND s.expires_at > now()
             WHERE b.task_id = $1
             ORDER BY b.is_boosted DESC, b.created_at ASC",
        )
        .bind(tid).bind(locale)
        .fetch_all(&pool)
        .await
        .map_err(AppError::from)
    };

    let mut bids = if task.is_private_nda {
        load_bids_from_db(state.db.clone(), task_id,lang.clone()).await?
    } else {
        let locale=lang.clone();
        let key = format!("exchange:bids:{lang}:{}:{}:{}",state.cache.locale_epoch(), state.cache.exchange_epoch(), task_id);
        let db = state.db.clone();
        let cached = state
            .cache
            .get_or_load(
                key,
                |v: &Vec<ExchangeBidRow>| (v.len() * 256 + 64) as u32,
                move || load_bids_from_db(db, task_id,locale),
            )
            .await?;
        (*cached).clone()
    };

    let is_buyer = viewer.as_ref().is_some_and(|u| u.id == task.buyer_id);
    let allowed_pages = if task.page_count == 0 || task.is_private_nda {
        false
    } else if task.status == "open" || is_buyer {
        true
    } else if let Some(user) = &viewer && matches!(task.status.as_str(), "in_deal" | "completed") {
        sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM exchange_deals WHERE task_id=$1 AND executor_id=$2)")
            .bind(task_id).bind(user.id).fetch_one(&state.db).await?
    } else { false };
    if !task.is_private_nda {
        let copy: Option<(String,String,String)> = sqlx::query_as(
            "SELECT title,summary,coalesce(fields->>'brief','') FROM public_locale_ready
             WHERE NOT on_docs AND path=$1 AND lang=$2"
        ).bind(format!("/exchange/tasks/{slug}")).bind(&lang).fetch_optional(&state.db).await?;
        if let Some((title,summary,brief))=copy {
            task.title=title;
            task.summary=summary;
            task.brief=brief;
        }
    }
    if task.is_private_nda && let Some(user)=viewer.as_ref() {
        let translations:Vec<(String,Uuid,String)>=sqlx::query_as(
            "SELECT r.kind,r.item_id,r.translated_body FROM private_task_translations r
             JOIN private_task_inputs i ON i.task_id=r.task_id AND i.kind=r.kind AND i.item_id=r.item_id
               AND i.lang=r.lang AND md5(i.body)=r.revision
             WHERE r.task_id=$1 AND r.lang=$2 AND EXISTS(SELECT FROM exchange_tasks t
                 WHERE t.id=$1 AND (t.buyer_id=$3 OR EXISTS(SELECT FROM exchange_bids b WHERE b.task_id=t.id AND b.executor_id=$3)))")
             .bind(task_id).bind(&lang).bind(user.id).fetch_all(&state.db).await?;
        for (kind,id,value) in translations {
            match kind.as_str(){
                "title"=>task.title=value,
                "summary"=>task.summary=value,
                "brief"=>task.brief=value,
                "bid" if is_buyer=>if let Some(b)=bids.iter_mut().find(|b|b.id==id){b.pitch=value},
                _=>{}
            }
        }
    }
    let policy=exchange::load_settings_cached(&state).await?;
    let tpl = ExchangeTaskDetailTemplate {
        payable:policy.enabled && super::exchange_cards::check_route(&state,&policy,&task.settlement_mode,task.budget_max_kopecks).is_ok(),
        lang,
        task_id: task_id.to_string(),
        slug,
        title: task.title,
        brief: task.brief,
        pages: if allowed_pages { (1..=task.page_count).collect() } else { Vec::new() },
        summary: task.summary,
        buyer_photo:task.buyer_photo, buyer_initials: extract_initials(&task.buyer_name), buyer_name: task.buyer_name,
        category: task.category,
        oc_version: task.oc_version,
        php_version: task.php_version,
        theme_name: task.theme_name,
        budget_min: Kopecks(task.budget_min_kopecks).to_string(),
        budget_max: Kopecks(task.budget_max_kopecks).to_string(),
        deadline_days: task.deadline_days,
        settlement_mode: task.settlement_mode,
        is_urgent: task.is_urgent,
        is_private_nda: task.is_private_nda,
        is_friendly_repeat: task.is_friendly_repeat,
        status: task.status,
        created_at: task.created_at_label,
        signed_in: viewer.is_some(),
        is_buyer,
        bids: bids
            .into_iter()
            .map(|b| ExchangeBidView {
                id: b.id.to_string(),
                executor_photo:b.executor_photo, executor_name: b.executor_name,
                executor_pro: b.executor_pro,
                price: Kopecks(b.price_kopecks).to_string(),
                days: b.days,
                pitch: b.pitch,
                is_boosted: b.is_boosted,
                contact_leak_flagged: b.contact_leak_flagged,
                status: b.status,
                created_at: b.created_at_label,
            })
            .collect(),
    };

    if task.is_private_nda {
        Ok(private_no_store(HtmlTemplate(tpl)))
    } else {
        Ok(HtmlTemplate(tpl).into_response())
    }
}

pub async fn post_bid(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path(slug): Path<String>,
    headers: HeaderMap,
    Form(form): Form<BidForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let user = customer::current(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    let (task_id, settlement_mode, status, is_private_nda): (Uuid, String, String, bool) =
        sqlx::query_as(
            "SELECT id, settlement_mode, status, is_private_nda
             FROM exchange_tasks WHERE slug = $1",
        )
        .bind(&slug)
        .fetch_optional(&state.db)
        .await?
        .ok_or(AppError::NotFound)?;

    let leaks = detect_contact_leak(&form.pitch);
    if !leaks.is_empty() {
        let settings = exchange::load_settings_cached(&state).await?;
        if settings.anti_bypass_guard_enabled {
            return Err(AppError::BadRequest(format!(
                "Обнаружены контакты ({}): удалите их из отклика. Для обсуждения используйте переписку на сайте.",
                leaks.join(", ")
            )));
        }
    }

    let pitch_len = form.pitch.trim().chars().count();
    if !(15..=2500).contains(&pitch_len) {
        return Err(AppError::BadRequest(
            "Сопроводительный отклик должен быть от 15 до 2500 символов.".into(),
        ));
    }
    if !(500..=50_000_000).contains(&form.price_rub) || !(1..=180).contains(&form.days) {
        return Err(AppError::BadRequest("Проверьте цену и срок предложения.".into()));
    }
    let price_kopecks = form.price_rub * 100;
    let days = form.days;

    exchange::submit_bid(
        &state,
        task_id,
        user.id,
        price_kopecks,
        days,
        &form.pitch,
        &lang,
        checked(&form.boost),
    )
    .await?;

    if is_hx(&headers) {
        let rows = sqlx::query_as::<_, ExchangeBidRow>(
            "SELECT b.id, b.executor_id, coalesce(u.photo_id::text,'') AS executor_photo, coalesce(u.display_name, 'Исполнитель') AS executor_name,
                    (s.seller_id IS NOT NULL) AS executor_pro,
                    b.price_kopecks, b.days, coalesce(tr.title,b.pitch) AS pitch, b.is_boosted, b.contact_leak_flagged, b.status,
                    to_char(b.created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI') AS created_at_label
             FROM exchange_bids b
             JOIN exchange_tasks et ON et.id=b.task_id
             LEFT JOIN community_ready tr ON tr.path='/exchange/tasks/'||et.slug||'#bid-'||b.id AND tr.lang=$2
             JOIN users u ON u.id = b.executor_id
             LEFT JOIN exchange_pro_subscriptions s
               ON s.seller_id = b.executor_id AND s.status = 'active' AND s.expires_at > now()
             WHERE b.task_id = $1
             ORDER BY b.is_boosted DESC, b.created_at ASC",
        )
        .bind(task_id).bind(&lang)
        .fetch_all(&state.db)
        .await?;
        let bids = rows
            .into_iter()
            .map(|b| ExchangeBidView {
                id: b.id.to_string(),
                executor_photo:b.executor_photo, executor_name: b.executor_name,
                executor_pro: b.executor_pro,
                price: Kopecks(b.price_kopecks).to_string(),
                days: b.days,
                pitch: b.pitch,
                is_boosted: b.is_boosted,
                contact_leak_flagged: b.contact_leak_flagged,
                status: b.status,
                created_at: b.created_at_label,
            })
            .collect();
        let resp = HtmlTemplate(ExchangeTaskBidsBlockTemplate {
            payable:true,
            slug,
            settlement_mode,
            status,
            is_buyer: false,
            bids,
        })
        .into_response();
        let resp = if is_private_nda { private_no_store(resp) } else { visitor::no_store(resp) };
        return Ok(with_toast(resp, "Отклик опубликован в тендере", "success"));
    }

    Ok(Redirect::to(&miropencart_templates::locale::path(
        &lang,
        &format!("/exchange/tasks/{slug}"),
    ))
    .into_response())
}

pub async fn accept_bid(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path(slug): Path<String>,
    headers: HeaderMap,
    Form(form): Form<AcceptBidForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let user = customer::current(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    let task_id: Uuid = sqlx::query_scalar("SELECT id FROM exchange_tasks WHERE slug = $1")
        .bind(&slug)
        .fetch_optional(&state.db)
        .await?
        .ok_or(AppError::NotFound)?;

    let deal_id = exchange::accept_bid_start_escrow(
        &state,
        task_id,
        form.bid_id,
        user.id,
        &form.settlement_mode,
    )
    .await?;

    Ok(private_no_store(Redirect::to(&miropencart_templates::locale::path(
        &lang,
        &format!("/exchange/deals/{deal_id}"),
    ))))
}

pub async fn deal_room(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let user = customer::current(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    let deal = sqlx::query_as::<_, ExchangeDealDetailRow>(
        "SELECT d.id, d.deal_number, d.buyer_id, coalesce(bu.photo_id::text,'') AS buyer_photo, coalesce(bu.display_name, 'Заказчик') AS buyer_name,
                d.executor_id, coalesce(eu.photo_id::text,'') AS executor_photo, coalesce(eu.display_name, 'Исполнитель') AS executor_name,
                d.title, d.settlement_channel, d.fee_tier,
                d.gross_kopecks, d.applied_fee_bps, d.b2b_surcharge_bps,
                coalesce(q.platform_fee,d.platform_fee_kopecks) AS platform_fee_kopecks, coalesce(q.executor_net,d.executor_net_kopecks) AS executor_net_kopecks,
                CASE WHEN q.state='confirmed' THEN 'released' ELSE d.payment_hold_status END AS payment_hold_status, d.payout_bank, CASE WHEN commerce_allowed(d.executor_id,0) THEN 'Профиль проверен' ELSE 'Нужна проверка профиля' END AS npd_check_status, d.status
         FROM exchange_deals d
         JOIN users bu ON bu.id = d.buyer_id
         JOIN users eu ON eu.id = d.executor_id
         LEFT JOIN exchange_settlement_queue q ON q.deal_id=d.id
         WHERE d.id = $1",
    )
    .bind(id)
    .fetch_optional(&state.db)
    .await?
    .ok_or(AppError::NotFound)?;

    if user.id != deal.buyer_id && user.id != deal.executor_id {
        return Err(AppError::Classified(
            StatusCode::FORBIDDEN,
            "Доступ к сделке разрешён только её участникам",
            "forbidden",
        ));
    }

    let (milestones, deal_messages) = tokio::try_join!(
        load_milestones_for_deal(&state, id),
        exchange::load_deal_messages(&state.db, id,&lang),
    )?;

    let tpl = ExchangeDealTemplate {
        card:if deal.settlement_channel=="b2c_cloudpayments_54fz" {sqlx::query_as("SELECT receipt#>>'{Items,0,label}',receipt#>>'{Items,0,PurveyorData,Name}',reviewed_by IS NOT NULL AND checked_tx IS NULL AND (requested_at IS NULL OR pay_url IS NOT NULL) FROM exchange_card_orders WHERE deal_id=$1").bind(id).fetch_optional(&state.db).await?}else{None},
        invoice: if user.id==deal.buyer_id && deal.payment_hold_status=="b2b_invoice_issued" {sqlx::query_as("SELECT buyer_inn,bik,account,to_char(issued_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY'),payment_ref::text FROM exchange_agent_invoices WHERE deal_id=$1").bind(id).fetch_optional(&state.db).await?}else{None},
        lang,
        deal_id: deal.id.to_string(),
        deal_number: deal.deal_number,
        title: deal.title,
        buyer_photo:deal.buyer_photo, buyer_initials: extract_initials(&deal.buyer_name), buyer_name: deal.buyer_name,
        executor_photo:deal.executor_photo, executor_name: deal.executor_name,
        is_buyer: user.id == deal.buyer_id,
        is_executor: user.id == deal.executor_id,
        settlement_channel: deal.settlement_channel,
        fee_tier: deal.fee_tier,
        gross: Kopecks(deal.gross_kopecks).to_string(),
        total_fee_pct: (deal.applied_fee_bps + deal.b2b_surcharge_bps) / 100,
        platform_fee: Kopecks(deal.platform_fee_kopecks).to_string(),
        executor_net: Kopecks(deal.executor_net_kopecks).to_string(),
        payment_hold_status: deal.payment_hold_status,
        payout_bank: deal.payout_bank,
        npd_check_status: deal.npd_check_status,
        status: deal.status,
        milestones,
        messages: deal_messages
            .into_iter()
            .map(|m| ExchangeDealMessageView {
                id: m.id.to_string(),
                sender_photo:m.sender_photo, sender_name: m.sender_name,
                is_own: m.sender_id == user.id,
                origin_channel: m.origin_channel,
                contact_leak_flagged: m.contact_leak_flagged,
                body: m.body,
                created_at: m.created_at_label,
            })
            .collect(),
    };
    Ok(private_no_store(HtmlTemplate(tpl)))
}

async fn load_milestones_for_deal(
    state: &AppState,
    deal_id: Uuid,
) -> Result<Vec<ExchangeMilestoneView>, AppError> {
    let rows = sqlx::query_as::<_, ExchangeMilestoneRow>(
        "SELECT id, position, title, amount_kopecks, status,
                coalesce(deliverable_archive_name, '') AS deliverable_archive_name,
                ocmod_scan_status, coalesce(ocmod_scan_summary, '') AS ocmod_scan_summary,
                act_pep_signed,
                coalesce(to_char(auto_accept_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI'), '') AS auto_accept_label
         FROM exchange_milestones
         WHERE deal_id = $1
         ORDER BY position ASC",
    )
    .bind(deal_id)
    .fetch_all(&state.db)
    .await?;

    Ok(rows
        .into_iter()
        .map(|m| ExchangeMilestoneView {
            id: m.id.to_string(),
            position: m.position,
            title: m.title,
            amount: Kopecks(m.amount_kopecks).to_string(),
            status: m.status,
            deliverable_archive_name: m.deliverable_archive_name,
            ocmod_scan_status: m.ocmod_scan_status,
            ocmod_scan_summary: m.ocmod_scan_summary,
            act_pep_signed: m.act_pep_signed,
            auto_accept_label: m.auto_accept_label,
        })
        .collect())
}

pub async fn upload_milestone_deliverable(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path((deal_id, milestone_id)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let user = customer::current(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;

    let mut filename = String::from("deliverable.ocmod.zip");
    let mut bytes: Vec<u8> = Vec::new();
    while let Some(field) = multipart.next_field().await.map_err(|_| AppError::BadRequest("Некорректный файл".into()))? {
        if field.name() == Some("archive") {
            if let Some(name) = field.file_name() {
                let base = name.rsplit(['/', '\\']).next().unwrap_or("");
                let cleaned: String = base
                    .chars()
                    .filter(|c| !c.is_control() && !matches!(c, '"' | '\'' | ';'))
                    .take(120)
                    .collect();
                if !cleaned.trim().is_empty() {
                    filename = cleaned.trim().to_owned();
                }
            }
            let data = field.bytes().await.map_err(|_| AppError::BadRequest("Ошибка чтения архива".into()))?;
            bytes = data.to_vec();
            break;
        }
    }
    if bytes.len() < 4 || !filename.to_ascii_lowercase().ends_with(".zip") || &bytes[..2] != b"PK" {
        return Err(AppError::BadRequest(
            "Приложите корректный ZIP/OCMOD-архив (расширение .zip) для автосканера".into(),
        ));
    }

    let (gate, summary) = exchange::scan_and_submit_milestone(
        &state,
        deal_id,
        milestone_id,
        user.id,
        &filename,
        &bytes,
    )
    .await?;

    if gate == OcmodGateStatus::CriticalBlocked {
        return Err(AppError::BadRequest(format!(
            "Загрузка заблокирована автосканером OCMOD: {summary}"
        )));
    }

    if is_hx(&headers) {
        let milestones = load_milestones_for_deal(&state, deal_id).await?;
        let resp = private_no_store(HtmlTemplate(ExchangeDealMilestonesBlockTemplate {
            deal_id: deal_id.to_string(),
            is_buyer: false,
            is_executor: true,
            milestones,
        }));
        return Ok(with_toast(resp, "Архив проверен автосканером и отправлен заказчику", "success"));
    }

    Ok(private_no_store(Redirect::to(&miropencart_templates::locale::path(
        &lang,
        &format!("/exchange/deals/{deal_id}"),
    ))))
}

pub async fn accept_milestone(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path((deal_id, milestone_id)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let user = customer::current(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;

    exchange::accept_milestone(&state, deal_id, milestone_id, user.id).await?;

    if is_hx(&headers) {
        let milestones = load_milestones_for_deal(&state, deal_id).await?;
        let resp = private_no_store(HtmlTemplate(ExchangeDealMilestonesBlockTemplate {
            deal_id: deal_id.to_string(),
            is_buyer: true,
            is_executor: false,
            milestones,
        }));
        return Ok(with_toast(resp, "Этап принят. Расчёт направлен на проверку", "success"));
    }

    Ok(private_no_store(Redirect::to(&miropencart_templates::locale::path(
        &lang,
        &format!("/exchange/deals/{deal_id}"),
    ))))
}

pub async fn post_deal_message(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path(deal_id): Path<Uuid>,
    headers: HeaderMap,
    Form(form): Form<DealMessageForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let user = customer::current(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    exchange::create_deal_message(&state, deal_id, user.id, &form.body, form.milestone_id,&lang).await?;

    if is_hx(&headers) {
        let rows = exchange::load_deal_messages(&state.db, deal_id,&lang).await?;
        let messages = rows
            .into_iter()
            .map(|m| ExchangeDealMessageView {
                id: m.id.to_string(),
                sender_photo:m.sender_photo, sender_name: m.sender_name,
                is_own: m.sender_id == user.id,
                origin_channel: m.origin_channel,
                contact_leak_flagged: m.contact_leak_flagged,
                body: m.body,
                created_at: m.created_at_label,
            })
            .collect();
        let resp = private_no_store(HtmlTemplate(ExchangeDealChatBlockTemplate {
            deal_id: deal_id.to_string(),
            messages,
        }));
        return Ok(with_toast(resp, "Сообщение отправлено", "success"));
    }

    Ok(private_no_store(Redirect::to(&miropencart_templates::locale::path(
        &lang,
        &format!("/exchange/deals/{deal_id}#deal-chat"),
    ))))
}

// ============================================================================
// ADMIN CONSOLE (/admin/exchange)
// ============================================================================

pub async fn admin_index(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Extension(_actor): Extension<AdminSession>,
) -> Result<impl IntoResponse, AppError> {
    let settings_fut = exchange::load_settings(&state.db);
    let disputes_fut = async {
        sqlx::query_as::<_, AdminDisputeRow>(
            "SELECT disp.id, d.id AS deal_id, d.deal_number, d.title AS deal_title,
                    d.gross_kopecks, (d.applied_fee_bps + d.b2b_surcharge_bps) AS total_fee_bps,
                    disp.reason, coalesce(disp.ai_arbitration_summary, '') AS ai_arbitration_summary,
                    disp.status
             FROM exchange_disputes disp
             JOIN exchange_deals d ON d.id = disp.deal_id
             WHERE disp.status='open' ORDER BY disp.created_at
             LIMIT 30",
        )
        .fetch_all(&state.db)
        .await
        .map_err(AppError::from)
    };
    let (settings, disputes) = tokio::try_join!(settings_fut, disputes_fut)?;

    let metrics:(i64,i64,i64,i64) = sqlx::query_as("SELECT
        (SELECT count(*) FROM exchange_tasks WHERE status='open'),
        (SELECT count(*) FROM exchange_deals WHERE status='awaiting_funding'),
        (SELECT count(*) FROM exchange_settlement_queue WHERE state<>'confirmed'),
        (SELECT count(*) FROM payout_npd_requests WHERE state='queued')").fetch_one(&state.db).await?;
    let tpl = AdminExchangeTemplate {
        metrics,
        lang,
        mandates:sqlx::query_as("SELECT x.seller::text,p.legal_name,a.agreement_number,x.reference FROM exchange_authorizations x JOIN seller_profiles p ON p.user_id=x.seller JOIN seller_agreements a ON a.id=x.agreement_id WHERE x.enabled ORDER BY x.changed_at DESC LIMIT 100").fetch_all(&state.db).await?,
        cards_ready:super::exchange_cards::configured(&state),
        cards:super::exchange_cards::report(&state).await?,
        settings: miropencart_templates::exchange::AdminExchangeSettingsView {
            invoice_enabled:settings.invoice_enabled,card_enabled:settings.card_enabled,card_limit_rub:settings.card_limit_rub,npd_enabled:settings.npd_enabled,card_mandate:String::new(),card_agreement:String::new(),
            revision: settings.revision,
            enabled: settings.enabled,
            fee_standard_bps: settings.fee_standard_bps,
            fee_pro_bps: settings.fee_pro_bps,
            fee_friendly_bps: settings.fee_friendly_bps,
            b2b_surcharge_bps: settings.b2b_surcharge_bps,
            pro_monthly_kopecks: settings.pro_monthly_kopecks,
            urgent_boost_kopecks: settings.urgent_boost_kopecks,
            bid_boost_kopecks: settings.bid_boost_kopecks,
            nda_private_kopecks: settings.nda_private_kopecks,
            pro_head_start_minutes: settings.pro_head_start_minutes,
            auto_accept_days: settings.auto_accept_days,
            require_ocmod_scan: settings.require_ocmod_scan,
            require_npd_check_before_payout: settings.require_npd_check_before_payout,
            allow_b2b_nominal_escrow: settings.allow_b2b_nominal_escrow,
            notify_tg_max_on_new_task: settings.notify_tg_max_on_new_task,
            notify_email_bridge: settings.notify_email_bridge,
            anti_bypass_guard_enabled: settings.anti_bypass_guard_enabled,
            ai_brief_enabled: settings.ai_brief_enabled,
        },
        disputes: disputes
            .into_iter()
            .map(|d| AdminDisputeView {
                id: d.id.to_string(),
                deal_id: d.deal_id.to_string(),
                deal_number: d.deal_number,
                deal_title: d.deal_title,
                gross: Kopecks(d.gross_kopecks).to_string(),
                total_fee_pct: d.total_fee_bps / 100,
                reason: d.reason,
                ai_summary: d.ai_arbitration_summary,
                status: d.status,
            })
            .collect(),
    };
    Ok(HtmlTemplate(tpl))
}

pub async fn admin_save_settings(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    headers: HeaderMap,
    Form(form): Form<AdminSettingsForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    if !(0..=4000).contains(&form.fee_standard_bps) || !(0..=4000).contains(&form.fee_pro_bps)
        || !(0..=2000).contains(&form.fee_friendly_bps) || !(0..=1000).contains(&form.b2b_surcharge_bps)
        || !(0..=1440).contains(&form.pro_head_start_minutes) || !(1..=30).contains(&form.auto_accept_days)
        || [form.pro_monthly_rub,form.urgent_boost_rub,form.bid_boost_rub,form.nda_private_rub].iter().any(|v|!(0..=50_000_000).contains(v)) {
        return Err(AppError::BadRequest("Проверьте диапазоны ставок, сроков и цен.".into()));
    }
    let mut tx=super::admin_access::management(&state,actor).await?;
    let cards=checked(&form.card_enabled);
    let invoice=checked(&form.invoice_enabled);
    let agreement=form.card_agreement.trim();
    let old=exchange::load_settings(&mut *tx).await?;
    if (cards,invoice,agreement,form.card_limit_rub)!=(old.card_enabled,old.invoice_enabled,old.card_agreement.as_str(),old.card_limit_rub)
        && (actor.user_id!=super::admin_access::OWNER || !actor.fresh){return Err(AppError::Forbidden)}
    let mandate=form.card_mandate.trim();
    if !agreement.is_empty() || !mandate.is_empty() {super::exchange_cards::register_mandate(&mut tx,agreement,mandate,actor.user_id).await?;}
    if !(500..=1000000).contains(&form.card_limit_rub) || agreement.len()>100 || mandate.chars().count()>100 ||
        (cards && !super::exchange_cards::configured(&state)) {
        return Err(AppError::BadRequest("Проверьте лимит, допуск терминала и подписанное соглашение исполнителя.".into()))
    }
    sqlx::query("SELECT set_config('miro.exchange_actor',$1,true)").bind(actor.user_id.to_string()).execute(&mut *tx).await?;
    let saved=sqlx::query(
        "UPDATE exchange_settings
         SET enabled = $1,
             fee_standard_bps = $2,
             fee_pro_bps = $3,
             fee_friendly_bps = $4,
             b2b_surcharge_bps = $5,
             pro_monthly_kopecks = $6,
             urgent_boost_kopecks = $7,
             bid_boost_kopecks = $8,
             nda_private_kopecks = $9,
             pro_head_start_minutes = $10,
             auto_accept_days = $11,
             require_ocmod_scan = $12,
             require_npd_check_before_payout = $13,
             allow_b2b_nominal_escrow = $14,
             notify_tg_max_on_new_task = $15,
             anti_bypass_guard_enabled = $16,
             ai_brief_enabled = $17, invoice_enabled=$19,card_enabled=$20,card_limit_rub=$21,card_agreement=$22,card_mandate=$23,npd_enabled=$24,revision=revision+1,
             updated_at = now()
         WHERE id = 1 AND revision=$18",
    )
    .bind(checked(&form.enabled))
    .bind(form.fee_standard_bps.clamp(0, 4000))
    .bind(form.fee_pro_bps.clamp(0, 4000))
    .bind(form.fee_friendly_bps.clamp(0, 2000))
    .bind(form.b2b_surcharge_bps.clamp(0, 1000))
    .bind(form.pro_monthly_rub.clamp(0, 50_000_000).saturating_mul(100))
    .bind(form.urgent_boost_rub.clamp(0, 50_000_000).saturating_mul(100))
    .bind(form.bid_boost_rub.clamp(0, 50_000_000).saturating_mul(100))
    .bind(form.nda_private_rub.clamp(0, 50_000_000).saturating_mul(100))
    .bind(form.pro_head_start_minutes.clamp(0, 1440))
    .bind(form.auto_accept_days.clamp(1, 30))
    .bind(true)
    .bind(true)
    .bind(old.allow_b2b_nominal_escrow)
    .bind(checked(&form.notify_tg_max_on_new_task))
    .bind(checked(&form.anti_bypass_guard_enabled))
    .bind(checked(&form.ai_brief_enabled))
    .bind(form.revision).bind(invoice).bind(cards).bind(form.card_limit_rub).bind(agreement).bind(mandate).bind(checked(&form.npd_enabled))
    .execute(&mut *tx)
    .await?;
    if saved.rows_affected()!=1 {
        return Err(AppError::BadRequest("Другой администратор изменил настройки. Обновите страницу.".into()));
    }
    tx.commit().await?;

    state.cache.bump_exchange();
    if is_hx(&headers) {
        return Ok(with_toast(
            Html("<span class=\"badge bg-success-subtle text-success border border-success-subtle\">Настройки Биржи сохранены</span>").into_response(),
            "Тарифы и правила Биржи сохранены",
            "success",
        ));
    }
    Ok(Redirect::to("/admin/exchange").into_response())
}

pub async fn admin_resolve_dispute(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Form(form): Form<ResolveDisputeForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let tx=super::admin_access::management(&state,actor).await?;
    exchange::resolve_dispute(&state, tx, id, actor.user_id, form.buyer_refund_percent,form.basis.trim()).await?;
    if is_hx(&headers) {
        return Ok(with_toast(
            Html("<span class=\"badge bg-success-subtle text-success border border-success-subtle\">Спор закрыт арбитром</span>").into_response(),
            "Решение арбитража применено",
            "success",
        ));
    }
    Ok(Redirect::to("/admin/exchange").into_response())
}

pub async fn ws_exchange_feed(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    if !exchange::load_settings_cached(&state).await?.enabled { return Err(AppError::NotFound); }
    require_same_origin(&state, &headers)?;
    let permit = state.chat_hub.acquire_slot().ok_or(AppError::Classified(
        StatusCode::SERVICE_UNAVAILABLE,
        "Сервер перегружен, лента Биржи временно работает без live-обновлений.",
        "exchange_feed_ws_capacity",
    ))?;
    Ok(ws.max_message_size(1024).on_upgrade(move |socket| {
        serve_exchange_feed_ws(socket, state, permit)
    }))
}

async fn serve_exchange_feed_ws(
    mut socket: WebSocket,
    state: AppState,
    _permit: OwnedSemaphorePermit,
) {
    let mut sub = state.chat_hub.subscribe_exchange_feed();
    let mut ping_ticker = tokio::time::interval(WS_PING_INTERVAL);
    ping_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ping_ticker.tick().await;
    let mut last_seen = tokio::time::Instant::now();

    loop {
        tokio::select! {
            ev = sub.recv() => {
                let text = match ev {
                    Ok(ref feed_ev) => serde_json::to_string(feed_ev).ok(),
                    Err(broadcast::error::RecvError::Lagged(_)) => Some(json!({ "type": "sync" }).to_string()),
                    Err(broadcast::error::RecvError::Closed) => break,
                };
                if let Some(payload) = text
                    && socket.send(WsMessage::Text(payload.into())).await.is_err()
                {
                    break;
                }
            }
            _ = ping_ticker.tick() => {
                if last_seen.elapsed() > WS_PONG_TIMEOUT {
                    break;
                }
                if socket.send(WsMessage::Ping(Bytes::from_static(b"miro"))).await.is_err() {
                    break;
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(WsMessage::Pong(_))) => last_seen = tokio::time::Instant::now(),
                    Some(Ok(WsMessage::Ping(data))) => {
                        last_seen = tokio::time::Instant::now();
                        if socket.send(WsMessage::Pong(data)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(WsMessage::Text(_))) => last_seen = tokio::time::Instant::now(),
                    Some(Ok(WsMessage::Close(_))) | None | Some(Err(_)) => break,
                    Some(Ok(WsMessage::Binary(_))) => {}
                }
            }
        }
    }
    let _ = socket.send(WsMessage::Close(None)).await;
}

pub async fn ws_exchange_task(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    Path(slug): Path<String>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    if !exchange::load_settings_cached(&state).await?.enabled { return Err(AppError::NotFound); }
    let (viewer, task_opt) = tokio::try_join!(
        customer::current(&state, &headers),
        exchange::load_task_for_route(&state, &slug),
    )?;
    let Some(task) = task_opt else {
        return Err(AppError::NotFound);
    };
    if task.is_private_nda && viewer.as_ref().is_none_or(|v| v.id != task.buyer_id) {
        let is_pro = if let Some(v) = viewer.as_ref() {
            exchange::is_pro_executor_cached(&state, v.id).await?
        } else {
            false
        };
        if !is_pro {
            return Err(AppError::Classified(
                StatusCode::FORBIDDEN,
                "Закрытый NDA-тендер доступен только PRO-исполнителям",
                "forbidden",
            ));
        }
    }
    let permit = state.chat_hub.acquire_slot().ok_or(AppError::Classified(
        StatusCode::SERVICE_UNAVAILABLE,
        "Сервер перегружен, обновления тендера временно недоступны.",
        "exchange_task_ws_capacity",
    ))?;
    Ok(ws.max_message_size(1024).on_upgrade(move |socket| {
        serve_exchange_task_ws(socket, state, task.id, permit)
    }))
}

async fn serve_exchange_task_ws(
    mut socket: WebSocket,
    state: AppState,
    task_id: Uuid,
    _permit: OwnedSemaphorePermit,
) {
    let mut sub = state.chat_hub.subscribe_exchange_task(task_id);
    let mut ping_ticker = tokio::time::interval(WS_PING_INTERVAL);
    ping_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ping_ticker.tick().await;
    let mut last_seen = tokio::time::Instant::now();

    loop {
        tokio::select! {
            ev = sub.recv() => {
                let text = match ev {
                    Ok(ref task_ev) => serde_json::to_string(task_ev).ok(),
                    Err(broadcast::error::RecvError::Lagged(_)) => Some(json!({ "type": "sync" }).to_string()),
                    Err(broadcast::error::RecvError::Closed) => break,
                };
                if let Some(payload) = text
                    && socket.send(WsMessage::Text(payload.into())).await.is_err()
                {
                    break;
                }
            }
            _ = ping_ticker.tick() => {
                if last_seen.elapsed() > WS_PONG_TIMEOUT {
                    break;
                }
                if socket.send(WsMessage::Ping(Bytes::from_static(b"miro"))).await.is_err() {
                    break;
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(WsMessage::Pong(_))) => last_seen = tokio::time::Instant::now(),
                    Some(Ok(WsMessage::Ping(data))) => {
                        last_seen = tokio::time::Instant::now();
                        if socket.send(WsMessage::Pong(data)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(WsMessage::Text(_))) => last_seen = tokio::time::Instant::now(),
                    Some(Ok(WsMessage::Close(_))) | None | Some(Err(_)) => break,
                    Some(Ok(WsMessage::Binary(_))) => {}
                }
            }
        }
    }
    let _ = socket.send(WsMessage::Close(None)).await;
}

pub async fn ws_exchange_deal(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    Path(deal_id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let user = customer::current(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    let participants: Option<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT buyer_id, executor_id FROM exchange_deals WHERE id = $1",
    )
    .bind(deal_id)
    .fetch_optional(&state.db)
    .await?;
    let Some((buyer_id, executor_id)) = participants else {
        return Err(AppError::NotFound);
    };
    if user.id != buyer_id && user.id != executor_id {
        return Err(AppError::Classified(
            StatusCode::FORBIDDEN,
            "Доступ к комнате сделки разрешён только её участникам",
            "forbidden",
        ));
    }
    let permit = state.chat_hub.acquire_slot().ok_or(AppError::Classified(
        StatusCode::SERVICE_UNAVAILABLE,
        "Сервер перегружен, обновления сделки временно недоступны.",
        "exchange_deal_ws_capacity",
    ))?;
    Ok(ws.max_message_size(2048).on_upgrade(move |socket| {
        serve_exchange_deal_ws(socket, state, deal_id, permit)
    }))
}

async fn serve_exchange_deal_ws(
    mut socket: WebSocket,
    state: AppState,
    deal_id: Uuid,
    _permit: OwnedSemaphorePermit,
) {
    let mut sub = state.chat_hub.subscribe_exchange_deal(deal_id);
    let mut ping_ticker = tokio::time::interval(WS_PING_INTERVAL);
    ping_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ping_ticker.tick().await;
    let mut last_seen = tokio::time::Instant::now();

    loop {
        tokio::select! {
            ev = sub.recv() => {
                let text = match ev {
                    Ok(ref deal_ev) => serde_json::to_string(deal_ev).ok(),
                    Err(broadcast::error::RecvError::Lagged(_)) => Some(json!({ "type": "sync" }).to_string()),
                    Err(broadcast::error::RecvError::Closed) => break,
                };
                if let Some(payload) = text
                    && socket.send(WsMessage::Text(payload.into())).await.is_err()
                {
                    break;
                }
            }
            _ = ping_ticker.tick() => {
                if last_seen.elapsed() > WS_PONG_TIMEOUT {
                    break;
                }
                if socket.send(WsMessage::Ping(Bytes::from_static(b"miro"))).await.is_err() {
                    break;
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(WsMessage::Pong(_))) => last_seen = tokio::time::Instant::now(),
                    Some(Ok(WsMessage::Ping(data))) => {
                        last_seen = tokio::time::Instant::now();
                        if socket.send(WsMessage::Pong(data)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(WsMessage::Text(_))) => last_seen = tokio::time::Instant::now(),
                    Some(Ok(WsMessage::Close(_))) | None | Some(Err(_)) => break,
                    Some(Ok(WsMessage::Binary(_))) => {}
                }
            }
        }
    }
    let _ = socket.send(WsMessage::Close(None)).await;
}
