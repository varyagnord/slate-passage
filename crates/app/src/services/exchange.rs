use crate::{
    error::AppError,
    services::{
        author_notifications::{self, AuthorEventKind},
        chat_hub::{ExchangeDealEvent, ExchangeFeedEvent, ExchangeTaskEvent, UserLiveEvent},
        dm_bridge,
        exchange_domain::{
            ExchangeEconomics, ExchangeFeePolicy, FeeTier, MilestoneStatus, OcmodGateStatus,
            SettlementChannel, calculate_dispute_split, calculate_exchange_economics,
            can_accept_milestone, can_submit_bid, detect_contact_leak,
        },
        release_scanner,
    },
    state::AppState,
};
use std::sync::Arc;
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use sqlx::{PgExecutor, PgPool};
use uuid::Uuid;

#[derive(Debug, Clone, sqlx::FromRow, Serialize, Deserialize)]
pub struct ExchangeSettingsRow {
    pub invoice_enabled: bool,
    pub npd_enabled: bool,
    pub card_enabled: bool,
    pub card_limit_rub: i32,
    pub card_mandate:String, pub card_agreement:String,

    pub revision: i64,
    pub enabled: bool,
    pub fee_standard_bps: i32,
    pub fee_pro_bps: i32,
    pub fee_friendly_bps: i32,
    pub b2b_surcharge_bps: i32,
    pub pro_monthly_kopecks: i64,
    pub urgent_boost_kopecks: i64,
    pub bid_boost_kopecks: i64,
    pub nda_private_kopecks: i64,
    pub pro_head_start_minutes: i32,
    pub auto_accept_days: i32,
    pub require_ocmod_scan: bool,
    pub require_npd_check_before_payout: bool,
    pub allow_b2b_nominal_escrow: bool,
    pub notify_tg_max_on_new_task: bool,
    pub notify_email_bridge: bool,
    pub anti_bypass_guard_enabled: bool,
    pub ai_brief_enabled: bool,
}

impl Default for ExchangeSettingsRow {
    fn default() -> Self {
        Self {
            invoice_enabled:true, npd_enabled:true, card_enabled:false, card_limit_rub:50000, card_mandate:String::new(),card_agreement:String::new(),
            revision: 1,
            enabled: false,
            fee_standard_bps: 1200,
            fee_pro_bps: 800,
            fee_friendly_bps: 400,
            b2b_surcharge_bps: 200,
            pro_monthly_kopecks: 99_000,
            urgent_boost_kopecks: 49_000,
            bid_boost_kopecks: 19_000,
            nda_private_kopecks: 79_000,
            pro_head_start_minutes: 30,
            auto_accept_days: 5,
            require_ocmod_scan: true,
            require_npd_check_before_payout: true,
            allow_b2b_nominal_escrow: true,
            notify_tg_max_on_new_task: true,
            notify_email_bridge: true,
            anti_bypass_guard_enabled: true,
            ai_brief_enabled: true,
        }
    }
}

impl ExchangeSettingsRow {
    pub fn fee_policy(&self) -> ExchangeFeePolicy {
        ExchangeFeePolicy {
            fee_standard_bps: i64::from(self.fee_standard_bps),
            fee_pro_bps: i64::from(self.fee_pro_bps),
            fee_friendly_bps: i64::from(self.fee_friendly_bps),
            b2b_surcharge_bps: i64::from(self.b2b_surcharge_bps),
        }
    }
}

#[derive(Debug, Clone, sqlx::FromRow, Serialize)]
pub struct ExchangeTaskSummaryRow {
    pub id: Uuid,
    pub slug: String,
    pub buyer_id: Uuid,
    pub buyer_photo:String,
    pub buyer_name: String,
    pub title: String,
    pub summary: String,
    pub category: String,
    pub oc_version: String,
    pub php_version: String,
    pub theme_name: String,
    pub budget_min_kopecks: i64,
    pub budget_max_kopecks: i64,
    pub deadline_days: i32,
    pub settlement_mode: String,
    pub is_urgent: bool,
    pub is_private_nda: bool,
    pub is_friendly_repeat: bool,
    pub ai_complexity: String,
    pub bids_count: i32,
    pub status: String,
    pub created_at_label: String,
    pub pro_head_start_active: bool,
}

#[derive(Debug, Clone, sqlx::FromRow, Serialize)]
pub struct ExchangeFixedServiceRow {
    pub id: Uuid,
    pub slug: String,
    pub module_slug: String,
    pub module_title: String,
    pub author_photo:String,
    pub author_name: String,
    pub title: String,
    pub description: String,
    pub oc_versions: String,
    pub module_price_kopecks: i64,
    pub setup_price_kopecks: i64,
    pub turnaround_days: i32,
    pub fee_bps: i32,
    pub orders_count: i32,
}

#[derive(Debug, Clone, sqlx::FromRow, Serialize, Deserialize)]
pub struct MatchedModuleSolution {
    pub id: Uuid,
    pub slug: String,
    pub title: String,
    pub summary: String,
    pub price_kopecks: i64,
}

#[derive(Debug, Clone, sqlx::FromRow, Serialize, Deserialize)]
pub struct SynergyGraphNode {
    pub node_kind: String,
    pub entity_id: Uuid,
    pub slug: String,
    pub title: String,
    pub subtitle: String,
    pub price_kopecks: i64,
    pub relevance: f32,
}

#[derive(Debug, Clone, sqlx::FromRow, Serialize, Deserialize)]
pub struct TopExecutorGraphRow {
    pub user_id: Uuid,
    pub username: String,
    pub display_name: String,
    pub completed_deals: i64,
    pub solved_topics: i64,
    pub modules_count: i64,
    pub is_pro: bool,
    pub verified_seller: bool,
    pub score: f32,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ExchangeTaskDetailRecord {
    pub brief: String,
    pub page_count: i64,
    pub id: Uuid,
    pub buyer_id: Uuid,
    pub buyer_photo:String,
    pub buyer_name: String,
    pub title: String,
    pub summary: String,
    pub category: String,
    pub oc_version: String,
    pub php_version: String,
    pub theme_name: String,
    pub budget_min_kopecks: i64,
    pub budget_max_kopecks: i64,
    pub deadline_days: i32,
    pub settlement_mode: String,
    pub is_urgent: bool,
    pub is_private_nda: bool,
    pub is_friendly_repeat: bool,
    pub status: String,
    pub created_at_label: String,
}

#[derive(Debug, Clone, sqlx::FromRow, Serialize)]
pub struct ExchangeBidRow {
    pub id: Uuid,
    pub executor_id: Uuid,
    pub executor_photo:String,
    pub executor_name: String,
    pub executor_pro: bool,
    pub price_kopecks: i64,
    pub days: i32,
    pub pitch: String,
    pub is_boosted: bool,
    pub contact_leak_flagged: bool,
    pub status: String,
    pub created_at_label: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ExchangeDealDetailRow {
    pub id: Uuid,
    pub deal_number: String,
    pub buyer_id: Uuid,
    pub buyer_photo:String,
    pub buyer_name: String,
    pub executor_id: Uuid,
    pub executor_photo:String,
    pub executor_name: String,
    pub title: String,
    pub settlement_channel: String,
    pub fee_tier: String,
    pub gross_kopecks: i64,
    pub applied_fee_bps: i32,
    pub b2b_surcharge_bps: i32,
    pub platform_fee_kopecks: i64,
    pub executor_net_kopecks: i64,
    pub payment_hold_status: String,
    pub payout_bank: String,
    pub npd_check_status: String,
    pub status: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ExchangeMilestoneRow {
    pub id: Uuid,
    pub position: i32,
    pub title: String,
    pub amount_kopecks: i64,
    pub status: String,
    pub deliverable_archive_name: String,
    pub ocmod_scan_status: String,
    pub ocmod_scan_summary: String,
    pub act_pep_signed: bool,
    pub auto_accept_label: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ExchangeDealMessageRow {
    pub id: Uuid,
    pub sender_id: Uuid,
    pub sender_photo:String,
    pub sender_name: String,
    pub body: String,
    pub origin_channel: String,
    pub contact_leak_flagged: bool,
    pub created_at_label: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct AdminDisputeRow {
    pub id: Uuid,
    pub deal_id: Uuid,
    pub deal_number: String,
    pub deal_title: String,
    pub gross_kopecks: i64,
    pub total_fee_bps: i32,
    pub reason: String,
    pub ai_arbitration_summary: String,
    pub status: String,
}

pub async fn load_settings<'e>(db: impl PgExecutor<'e>) -> Result<ExchangeSettingsRow, AppError> {
    let row = sqlx::query_as::<_, ExchangeSettingsRow>(
        "SELECT revision,enabled,invoice_enabled,card_enabled,npd_enabled,card_limit_rub,card_agreement,card_mandate, fee_standard_bps, fee_pro_bps, fee_friendly_bps, b2b_surcharge_bps,
                pro_monthly_kopecks, urgent_boost_kopecks, bid_boost_kopecks, nda_private_kopecks,
                pro_head_start_minutes, auto_accept_days, require_ocmod_scan,
                require_npd_check_before_payout, allow_b2b_nominal_escrow,
                notify_tg_max_on_new_task, notify_email_bridge, anti_bypass_guard_enabled,
                ai_brief_enabled
         FROM exchange_settings WHERE id = 1",
    )
    .fetch_optional(db)
    .await?;
    row.ok_or(AppError::NotFound)
}

pub async fn load_settings_cached(state: &AppState) -> Result<ExchangeSettingsRow, AppError> {
    let key = format!("exchange:settings:{}", state.cache.exchange_epoch());
    let db = state.db.clone();
    let cached = state
        .cache
        .get_or_load(key, |_| 256, move || async move { load_settings(&db).await })
        .await?;
    Ok((*cached).clone())
}

pub async fn is_pro_executor_cached(state: &AppState, user_id: Uuid) -> Result<bool, AppError> {
    let key = format!("exchange:pro:{}:{}", state.cache.exchange_epoch(), user_id);
    let db = state.db.clone();
    let cached = state
        .cache
        .get_or_load(key, |_| 64, move || async move {
            let active: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM exchange_pro_subscriptions WHERE seller_id = $1 AND status = 'active' AND expires_at > now())",
            )
            .bind(user_id)
            .fetch_one(&db)
            .await?;
            Ok(active)
        })
        .await?;
    Ok(*cached)
}

pub async fn load_task_for_route(
    state: &AppState,
    slug: &str,
) -> Result<Option<ExchangeTaskDetailRecord>, AppError> {
    let key = format!("exchange:task:pub:{}:{}", state.cache.exchange_epoch(), slug);
    let db = state.db.clone();
    let slug_owned = slug.to_owned();
    let cached = state
        .cache
        .get_or_load::<Option<ExchangeTaskDetailRecord>, _, _>(
            key,
            |opt| opt.as_ref().map_or(64, |r| (r.summary.len() + r.brief.len() + r.title.len() + 384) as u32),
            move || async move {
                let row = sqlx::query_as::<_, ExchangeTaskDetailRecord>(
                    "SELECT t.id, t.buyer_id, coalesce(u.photo_id::text,'') AS buyer_photo, coalesce(u.display_name, 'Заказчик') AS buyer_name,
                            t.title, t.summary, coalesce(nullif(t.spec_markdown,t.summary),'') AS brief, (SELECT count(*) FROM exchange_brief_pages bp WHERE bp.task_id=t.id) AS page_count, t.category, t.oc_version, t.php_version, t.theme_name,
                            t.budget_min_kopecks, t.budget_max_kopecks, t.deadline_days, t.settlement_mode,
                            t.is_urgent, t.is_private_nda, t.is_friendly_repeat, t.status,
                            to_char(t.created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI') AS created_at_label
                     FROM exchange_tasks t
                     JOIN users u ON u.id = t.buyer_id
                     WHERE t.slug = $1 AND t.is_private_nda = false",
                )
                .bind(&slug_owned)
                .fetch_optional(&db)
                .await?;
                Ok(row)
            },
        )
        .await?;
    if let Some(public_task) = &*cached {
        return Ok(Some(public_task.clone()));
    }
    // Private NDA specs bypass shared L1 cache so closed tenders never sit in global memory.
    let nda_task = sqlx::query_as::<_, ExchangeTaskDetailRecord>(
        "SELECT t.id, t.buyer_id, coalesce(u.photo_id::text,'') AS buyer_photo, coalesce(u.display_name, 'Заказчик') AS buyer_name,
                t.title, t.summary, coalesce(nullif(t.spec_markdown,t.summary),'') AS brief, (SELECT count(*) FROM exchange_brief_pages bp WHERE bp.task_id=t.id) AS page_count, t.category, t.oc_version, t.php_version, t.theme_name,
                t.budget_min_kopecks, t.budget_max_kopecks, t.deadline_days, t.settlement_mode,
                t.is_urgent, t.is_private_nda, t.is_friendly_repeat, t.status,
                to_char(t.created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI') AS created_at_label
         FROM exchange_tasks t
         JOIN users u ON u.id = t.buyer_id
         WHERE t.slug = $1 AND t.is_private_nda = true",
    )
    .bind(slug)
    .fetch_optional(&state.db)
    .await?;
    Ok(nda_task)
}

pub async fn match_catalog_solutions(
    db: &PgPool,
    goal_query: &str,
) -> Result<Vec<MatchedModuleSolution>, AppError> {
    let clean = goal_query.trim();
    if clean.chars().count() < 3 {
        return Ok(Vec::new());
    }
    let like = format!("%{}%", clean.replace('%', "").replace('_', ""));
    let rows = sqlx::query_as::<_, MatchedModuleSolution>(
        "SELECT id, slug, title, coalesce(short_summary, '') AS summary, price_kopecks
         FROM modules
         WHERE status = 'published'
           AND NOT is_demo
           AND (
             to_tsvector('russian', coalesce(title, '') || ' ' || coalesce(short_summary, '')) @@ websearch_to_tsquery('russian', $1)
             OR title ILIKE $2
             OR coalesce(short_summary, '') ILIKE $2
           )
         ORDER BY sales_count DESC, rating_avg DESC
         LIMIT 3",
    )
    .bind(clean)
    .bind(&like)
    .fetch_all(db)
    .await?;
    Ok(rows)
}

pub async fn match_catalog_solutions_cached(
    state: &AppState,
    goal_query: &str,
) -> Result<Arc<Vec<MatchedModuleSolution>>, AppError> {
    let clean: String = goal_query.trim().chars().take(160).collect();
    if clean.chars().count() < 3 {
        return Ok(Arc::new(Vec::new()));
    }
    let key = format!(
        "exchange:ai-match:{}:{}",
        state.cache.catalog_epoch(),
        clean.to_ascii_lowercase()
    );
    let db = state.db.clone();
    state
        .cache
        .get_or_load(
            key,
            |v: &Vec<MatchedModuleSolution>| (v.len() * 192 + 64) as u32,
            move || async move { match_catalog_solutions(&db, &clean).await },
        )
        .await
}

pub async fn synergy_graph_cached(
    state: &AppState,
    category: &str,
    oc_version: &str,
    goal_query: &str,
) -> Result<Arc<Vec<SynergyGraphNode>>, AppError> {
    let clean: String = goal_query.trim().chars().take(160).collect();
    if clean.chars().count() < 3 {
        return Ok(Arc::new(Vec::new()));
    }
    let cat = category.trim().to_owned();
    let oc = oc_version.trim().to_owned();
    let key = format!(
        "exchange:synergy:{}:{}:{}:{cat}:{oc}:{}",
        state.cache.catalog_epoch(),
        state.cache.forum_epoch(),
        state.cache.exchange_epoch(),
        clean.to_ascii_lowercase()
    );
    let db = state.db.clone();
    state
        .cache
        .get_or_load(
            key,
            |v: &Vec<SynergyGraphNode>| (v.len() * 192 + 64) as u32,
            move || async move {
                let rows = sqlx::query_as::<_, SynergyGraphNode>(
                    "SELECT node_kind, entity_id, slug, title, subtitle, price_kopecks, relevance
                     FROM exchange_task_synergy_graph($1, $2, $3)",
                )
                .bind(&cat)
                .bind(&oc)
                .bind(&clean)
                .fetch_all(&db)
                .await?;
                Ok(rows)
            },
        )
        .await
}

#[allow(dead_code)]
pub async fn list_top_executors_graph(
    state: &AppState,
    category: Option<&str>,
) -> Result<Vec<TopExecutorGraphRow>, AppError> {
    let cat = category.map(str::trim).unwrap_or("").to_owned();
    let key = format!(
        "exchange:exec-graph:{}:{}:{}:{cat}",
        state.cache.exchange_epoch(),
        state.cache.forum_epoch(),
        state.cache.catalog_epoch()
    );
    let db = state.db.clone();
    let cached = state
        .cache
        .get_or_load(
            key,
            |v: &Vec<TopExecutorGraphRow>| (v.len() * 192 + 64) as u32,
            move || async move {
                let rows = sqlx::query_as::<_, TopExecutorGraphRow>(
                    "SELECT user_id, username, display_name, completed_deals, solved_topics,
                            modules_count, is_pro, verified_seller, score
                     FROM exchange_top_executors_graph($1, 6)",
                )
                .bind(&cat)
                .fetch_all(&db)
                .await?;
                Ok(rows)
            },
        )
        .await?;
    Ok((*cached).clone())
}

pub async fn list_public_tasks(
    state: &AppState,
    category: Option<&str>,
    viewer_is_pro: bool,
) -> Result<Vec<ExchangeTaskSummaryRow>, AppError> {
    let cat_norm = category.map(str::trim).filter(|c| !c.is_empty()).unwrap_or("all");
    let epoch = state.cache.exchange_epoch();
    let cache_key = format!("exchange:feed:{epoch}:{cat_norm}:pro={viewer_is_pro}");
    let pool = state.db.clone();
    let cat_owned = cat_norm.to_owned();

    let arc = state
        .cache
        .get_or_load(
            cache_key,
            |v: &Vec<ExchangeTaskSummaryRow>| (v.len() as u32 * 256).max(64),
            move || async move {
                let rows = sqlx::query_as::<_, ExchangeTaskSummaryRow>(
                    "SELECT t.id, t.slug, t.buyer_id,
                            coalesce(u.photo_id::text,'') AS buyer_photo, coalesce(u.display_name, 'Заказчик') AS buyer_name,
                            t.title, t.summary, t.category, t.oc_version, t.php_version, t.theme_name,
                            t.budget_min_kopecks, t.budget_max_kopecks, t.deadline_days,
                            t.settlement_mode, t.is_urgent, t.is_private_nda, t.is_friendly_repeat,
                            t.ai_complexity, t.bids_count, t.status,
                            to_char(t.created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI') AS created_at_label,
                            (t.visible_to_all_at > now()) AS pro_head_start_active
                     FROM exchange_tasks t
                     JOIN users u ON u.id = t.buyer_id
                     WHERE t.status = 'open'
                       AND t.is_private_nda = false
                       AND ($1 = 'all' OR t.category = $1)
                       AND ($2 = true OR t.visible_to_all_at <= now())
                     ORDER BY t.is_urgent DESC, t.created_at DESC
                     LIMIT 40",
                )
                .bind(cat_owned)
                .bind(viewer_is_pro)
                .fetch_all(&pool)
                .await?;
                Ok(rows)
            },
        )
        .await?;
    Ok((*arc).clone())
}

pub async fn list_fixed_services(state: &AppState) -> Result<Vec<ExchangeFixedServiceRow>, AppError> {
    let epoch = state.cache.exchange_epoch();
    let cache_key = format!("exchange:services:{epoch}");
    let pool = state.db.clone();
    let arc = state
        .cache
        .get_or_load(
            cache_key,
            |v: &Vec<ExchangeFixedServiceRow>| (v.len() as u32 * 256).max(64),
            move || async move {
                let rows = sqlx::query_as::<_, ExchangeFixedServiceRow>(
                    "SELECT s.id, s.slug,
                            coalesce(m.slug, '') AS module_slug,
                            coalesce(m.title, 'Готовый модуль маркетплейса') AS module_title,
                            coalesce(u.photo_id::text,'') AS author_photo, coalesce(u.display_name, 'Автор OpenCart') AS author_name,
                            s.title, s.description, s.oc_versions,
                            coalesce(m.price_kopecks, 0) AS module_price_kopecks,
                            s.price_kopecks AS setup_price_kopecks,
                            s.turnaround_days, s.fee_bps, s.orders_count
                     FROM exchange_fixed_services s
                     JOIN users u ON u.id = s.author_id
                     LEFT JOIN modules m ON m.id = s.module_id
                     WHERE s.active = true
                     ORDER BY s.orders_count DESC, s.created_at DESC
                     LIMIT 30",
                )
                .fetch_all(&pool)
                .await?;
                Ok(rows)
            },
        )
        .await?;
    Ok((*arc).clone())
}

pub async fn lock_intake(tx: &mut sqlx::Transaction<'_, sqlx::Postgres>) -> Result<ExchangeSettingsRow, AppError> {
    let enabled: bool = sqlx::query_scalar("SELECT enabled FROM exchange_settings WHERE id=1 FOR SHARE")
        .fetch_one(&mut **tx).await?;
    if !enabled {
        return Err(AppError::BadRequest("Приём новых задач и откликов приостановлен.".into()));
    }
    load_settings(&mut **tx).await
}

async fn check_executor(tx: &mut sqlx::Transaction<'_, sqlx::Postgres>, seller: Uuid, amount: i64) -> Result<(), AppError> {
    sqlx::query("SELECT user_id FROM seller_profiles WHERE user_id=$1 FOR UPDATE")
        .bind(seller).execute(&mut **tx).await?;
    let allowed: bool = sqlx::query_scalar("SELECT commerce_allowed($1,$2)")
        .bind(seller).bind(amount).fetch_one(&mut **tx).await?;
    if !allowed {
        return Err(AppError::BadRequest("Нужна актуальная проверка профиля исполнителя и доступного лимита дохода.".into()));
    }
    Ok(())
}

pub async fn submit_bid(
    state: &AppState,
    task_id: Uuid,
    executor_id: Uuid,
    price_kopecks: i64,
    days: i32,
    pitch: &str,
    lang:&str,
    boost: bool,
) -> Result<Uuid, AppError> {
    if boost { return Err(AppError::BadRequest("Платное продвижение пока недоступно.".into())); }
    let mut tx = state.db.begin().await?;
    let settings = lock_intake(&mut tx).await?;
    let pitch_clean = pitch.trim();
    if pitch_clean.chars().count() < 15 || pitch_clean.chars().count() > 2500 {
        return Err(AppError::BadRequest("Опишите план работ от 15 до 2500 символов".into()));
    }

    let leaks = detect_contact_leak(pitch_clean);
    if settings.anti_bypass_guard_enabled && !leaks.is_empty() {
        return Err(AppError::BadRequest(format!(
            "Анти-обход эскроу: уберите контакты ({}) из отклика до заключения сделки",
            leaks.join(", ")
        )));
    }


    let (buyer_id, task_title, task_slug, status, is_private_nda, prev_bids, mode): (
        Uuid,
        String,
        String,
        String,
        bool,
        i32, String,
    ) = sqlx::query_as(
        "SELECT buyer_id, title, slug, status, is_private_nda, bids_count, settlement_mode
         FROM exchange_tasks WHERE id = $1 FOR UPDATE",
    )
    .bind(task_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;

    if status != "open" {
        return Err(AppError::BadRequest("Приём откликов по этой задаче уже закрыт".into()));
    }
    crate::routes::exchange_cards::check_route(state,&settings,&mode,price_kopecks)?;
    // Bids are non-binding. Mandate and fiscal details are required at selection.
    if mode=="b2c_cloudpayments" && !sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM seller_profiles WHERE user_id=$1 AND ((tax_regime='usn_no_vat' AND legal_type IN ('ip','ooo')) OR ($2 AND tax_regime='npd' AND legal_type IN ('ip','self_employed_npd'))))").bind(executor_id).bind(settings.npd_enabled).fetch_one(&mut *tx).await? {
        return Err(AppError::BadRequest("Для этого способа оплаты требуется проверенный налоговый профиль.".into()));
    }
    if !can_submit_bid(buyer_id, executor_id, price_kopecks, days) {
        return Err(AppError::BadRequest(
            "Нельзя откликаться на собственную задачу или задавать некорректную сумму/срок".into(),
        ));
    }

    let boost_paid = if boost { settings.bid_boost_kopecks } else { 0 };
    let bid_id: Uuid = sqlx::query_scalar(
        "INSERT INTO exchange_bids
            (task_id, executor_id, price_kopecks, days, pitch, is_boosted, boost_paid_kopecks, contact_leak_flagged,source_lang)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8,$9)
         RETURNING id",
    )
    .bind(task_id)
    .bind(executor_id)
    .bind(price_kopecks)
    .bind(days)
    .bind(pitch_clean)
    .bind(boost)
    .bind(boost_paid)
    .bind(!leaks.is_empty()).bind(lang)
    .fetch_one(&mut *tx)
    .await?;

    sqlx::query("UPDATE exchange_tasks SET bids_count = bids_count + 1, updated_at = now() WHERE id = $1")
        .bind(task_id)
        .execute(&mut *tx)
        .await?;

    let (executor_name, executor_pro): (String, bool) = sqlx::query_as(
        "SELECT coalesce(u.display_name, 'Исполнитель'),
                EXISTS(SELECT 1 FROM exchange_pro_subscriptions s WHERE s.seller_id = u.id AND s.status = 'active' AND s.expires_at > now())
         FROM users u WHERE u.id = $1",
    )
    .bind(executor_id)
    .fetch_one(&mut *tx)
    .await?;

    let created_at_label: String = sqlx::query_scalar(
        "SELECT to_char(created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI')
         FROM exchange_bids WHERE id = $1",
    )
    .bind(bid_id)
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;
    state.cache.bump_exchange();

    let next_bids_count = prev_bids + 1;
    if !is_private_nda {
        state.chat_hub.publish_exchange_feed(ExchangeFeedEvent::BidCountUpdated {
            slug: task_slug.clone(),
            bids_count: next_bids_count,
        });
    }
    state.chat_hub.publish_exchange_task(
        task_id,
        ExchangeTaskEvent::BidAdded {
            id: bid_id.to_string(),
            executor_name: executor_name.clone(),
            executor_pro,
            price: format!("{} ₽", price_kopecks / 100),
            days,
            pitch: pitch_clean.to_owned(),
            is_boosted: boost,
            created_at: created_at_label,
            bids_count: next_bids_count,
        },
    );
    state.chat_hub.publish_user_live(
        buyer_id,
        UserLiveEvent::ToastNotice {
            kind: "exchange".into(),
            title: format!("Новый отклик от {executor_name} на «{task_title}»"),
            href: format!("/exchange/tasks/{task_slug}"),
        },
    );

    if settings.notify_tg_max_on_new_task {
        let _ = author_notifications::enqueue_event(
            &state.db,
            buyer_id,
            AuthorEventKind::Dm,
            Some(&format!("ex_bid:{bid_id}")),
            "Новый отклик на Бирже Мир OpenCart",
            &format!("Задача: {task_title}\nПредложение: {} ₽ за {days} дн.", price_kopecks / 100),
            &format!("/exchange/tasks/{task_slug}"),
        )
        .await;
    }

    Ok(bid_id)
}

pub async fn accept_bid_start_escrow(
    state: &AppState,
    task_id: Uuid,
    bid_id: Uuid,
    buyer_id: Uuid,
    settlement_mode: &str,
) -> Result<Uuid, AppError> {
    let mut tx = state.db.begin().await?;
    let settings = lock_intake(&mut tx).await?;

    let (task_buyer_id, task_title, task_slug, is_private_nda, is_friendly, status,requested_channel): (
        Uuid,
        String,
        String,
        bool,
        bool,
        String, String,
    ) = sqlx::query_as(
        "SELECT buyer_id, title, slug, is_private_nda, is_friendly_repeat, status,settlement_mode
         FROM exchange_tasks WHERE id = $1 FOR UPDATE",
    )
    .bind(task_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;

    if task_buyer_id != buyer_id {
        return Err(AppError::Classified(
            StatusCode::FORBIDDEN,
            "Вы не являетесь заказчиком этой задачи",
            "forbidden",
        ));
    }
    if status != "open" {
        return Err(AppError::BadRequest("По этой задаче уже создана сделка".into()));
    }

    let (executor_id, price_kopecks, _days): (Uuid, i64, i32) = sqlx::query_as(
        "SELECT executor_id, price_kopecks, days FROM exchange_bids WHERE id = $1 AND task_id = $2 AND status='pending' FOR UPDATE",
    )
    .bind(bid_id)
    .bind(task_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;

    crate::routes::exchange_cards::check_route(state,&settings,&requested_channel,price_kopecks)?;
    check_executor(&mut tx,executor_id,price_kopecks).await?;
    let has_pro: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM exchange_pro_subscriptions WHERE seller_id = $1 AND status = 'active' AND expires_at > now())",
    )
    .bind(executor_id)
    .fetch_one(&mut *tx)
    .await?;

    let fee_tier = if is_friendly {
        FeeTier::FriendlyRepeat
    } else if has_pro {
        FeeTier::Pro
    } else {
        FeeTier::Standard
    };

    if settlement_mode!=requested_channel { return Err(AppError::BadRequest("Способ оплаты не совпадает с заявкой.".into())); }
    if settlement_mode=="b2b_elba_nominal" && !settings.allow_b2b_nominal_escrow {
        return Err(AppError::BadRequest("Оплата по счёту отключена. Согласуйте способ оплаты с исполнителем.".into()));
    }
    let channel = if settlement_mode=="agent_transfer" { SettlementChannel::AgentTransfer } else if settlement_mode == "b2b_elba_nominal" && settings.allow_b2b_nominal_escrow {
        SettlementChannel::B2bElbaNominalEdo
    } else {
        SettlementChannel::B2cCloudpayments54Fz
    };

    let econ: ExchangeEconomics =
        calculate_exchange_economics(price_kopecks, fee_tier, channel, settings.fee_policy())
            .ok_or_else(|| AppError::BadRequest("Некорректная сумма сделки".into()))?;

    let deal_number = format!(
        "EX-{}",
        Uuid::new_v4().simple().to_string()[..8].to_ascii_uppercase()
    );
    // Selection of a bid is never evidence of bank settlement.
    let initial_hold_status = "pending_hold";

    let deal_id: Uuid = sqlx::query_scalar(
        "INSERT INTO exchange_deals
            (deal_number, task_id, buyer_id, executor_id, title, settlement_channel, fee_tier,
             gross_kopecks, applied_fee_bps, b2b_surcharge_bps, platform_fee_kopecks,
             executor_net_kopecks, payment_hold_status, status)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, 'awaiting_funding')
         RETURNING id",
    )
    .bind(&deal_number)
    .bind(task_id)
    .bind(buyer_id)
    .bind(executor_id)
    .bind(&task_title)
    .bind(channel.as_str())
    .bind(fee_tier.as_str())
    .bind(econ.gross_kopecks)
    .bind(econ.base_fee_bps as i32)
    .bind(econ.b2b_surcharge_bps as i32)
    .bind(econ.platform_fee_kopecks)
    .bind(econ.executor_net_kopecks)
    .bind(initial_hold_status)
    .fetch_one(&mut *tx)
    .await?;

    if requested_channel=="b2c_cloudpayments" {
        crate::routes::exchange_cards::reserve(state,&mut tx,&settings,deal_id,buyer_id,executor_id,price_kopecks,&task_title).await?;
    }
    sqlx::query(
        "INSERT INTO exchange_milestones (deal_id, position, title, amount_kopecks, status)
         VALUES ($1, 1, 'Выполнение работы по ТЗ и проверка OCMOD-архива', $2, 'pending')",
    )
    .bind(deal_id)
    .bind(econ.gross_kopecks)
    .execute(&mut *tx)
    .await?;

    sqlx::query("UPDATE exchange_tasks SET status = 'in_deal', updated_at = now() WHERE id = $1")
        .bind(task_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE exchange_bids SET status = CASE WHEN id = $2 THEN 'accepted' ELSE 'rejected' END WHERE task_id = $1")
        .bind(task_id)
        .bind(bid_id)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;
    state.cache.bump_exchange();

    if !is_private_nda {
        state.chat_hub.publish_exchange_feed(ExchangeFeedEvent::TaskClosed {
            slug: task_slug,
            status: "in_deal".into(),
        });
    }
    let deal_url = format!("/exchange/deals/{deal_id}");
    state.chat_hub.publish_exchange_task(
        task_id,
        ExchangeTaskEvent::StatusChanged {
            status: "in_deal".into(),
            deal_url: Some(deal_url.clone()),
        },
    );
    tokio::join!(
        dm_bridge::push_user_unread_counters(state, buyer_id),
        dm_bridge::push_user_unread_counters(state, executor_id),
    );
    state.chat_hub.publish_user_live(
        executor_id,
        UserLiveEvent::ToastNotice {
            kind: "exchange".into(),
            title: format!("Ваш отклик принят — открыта сделка {deal_number}"),
            href: deal_url.clone(),
        },
    );

    if settings.notify_tg_max_on_new_task {
        let _ = author_notifications::enqueue_event(
            &state.db,
            executor_id,
            AuthorEventKind::Sale,
            Some(&format!("ex_deal:{deal_id}")),
            "Ваш отклик выбран — ожидается подтверждение оплаты",
            &format!("Сделка {deal_number}: {task_title}\nОжидается подтверждение оплаты. После выполнения работы вы получите {} ₽", econ.executor_net_kopecks / 100),
            &deal_url,
        )
        .await;
    }

    Ok(deal_id)
}

pub async fn scan_and_submit_milestone(
    state: &AppState,
    deal_id: Uuid,
    milestone_id: Uuid,
    executor_id: Uuid,
    archive_name: &str,
    archive_bytes: &[u8],
) -> Result<(OcmodGateStatus, String), AppError> {
    let settings = load_settings_cached(state).await?;
    let report = release_scanner::scan_zip_bytes(archive_bytes);
    let gate = if report.critical_count > 0 {
        OcmodGateStatus::CriticalBlocked
    } else if report.warning_count > 0 {
        OcmodGateStatus::Warning
    } else {
        OcmodGateStatus::Clean
    };

    let status_str = match gate {
        OcmodGateStatus::Clean => "clean",
        OcmodGateStatus::Warning => "warning",
        OcmodGateStatus::CriticalBlocked => "critical_blocked",
        OcmodGateStatus::NotUploaded => "not_uploaded",
    };

    let summary = if gate == OcmodGateStatus::CriticalBlocked {
        report.primary_block_reason()
    } else {
        format!(
            "Файлов: {}, PHP: {}, XML: {} · critical={}, warning={}",
            report.entry_count,
            report.php_file_count,
            report.xml_file_count,
            report.critical_count,
            report.warning_count
        )
    };

    let mut tx = state.db.begin().await?;
    let (deal_executor, buyer_id, deal_status, payment_hold_status): (Uuid, Uuid, String, String) =
        sqlx::query_as(
            "SELECT executor_id, buyer_id, status, payment_hold_status
             FROM exchange_deals WHERE id = $1 FOR UPDATE",
        )
        .bind(deal_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(AppError::NotFound)?;

    if deal_executor != executor_id {
        return Err(AppError::Classified(
            StatusCode::FORBIDDEN,
            "Только исполнитель сделки может загрузить релиз этапа",
            "forbidden",
        ));
    }
    if deal_status != "in_progress" || !matches!(payment_hold_status.as_str(),"held_in_escrow"|"b2b_funded_nominal"|"agent_received"|"card_received") {
        return Err(AppError::BadRequest(
            "Загрузка архива доступна только для активной сделки в работе".into(),
        ));
    }

    let next_ms_status = if gate == OcmodGateStatus::CriticalBlocked {
        "in_progress"
    } else {
        "submitted"
    };

    let position: Option<i32> = sqlx::query_scalar(
        "UPDATE exchange_milestones
         SET deliverable_archive_name = $3,
             ocmod_scan_status = $4,
             ocmod_scan_summary = $5,
             status = $6,
             auto_accept_at = NULL
         WHERE id = $1 AND deal_id = $2 AND status = 'in_progress'
         RETURNING position",
    )
    .bind(milestone_id)
    .bind(deal_id)
    .bind(archive_name)
    .bind(status_str)
    .bind(&summary)
    .bind(next_ms_status)
    .fetch_optional(&mut *tx)
    .await?;

    let Some(position) = position else {
        return Err(AppError::BadRequest(
            "Этап не найден или уже принят заказчиком".into(),
        ));
    };

    if next_ms_status=="submitted" {
        sqlx::query("INSERT INTO exchange_deliverables(milestone_id,archive) VALUES($1,$2)").bind(milestone_id).bind(archive_bytes).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    state.cache.bump_exchange();

    state.chat_hub.publish_exchange_deal(
        deal_id,
        ExchangeDealEvent::MilestoneUpdated {
            milestone_id: milestone_id.to_string(),
            position,
            status: next_ms_status.to_owned(),
            ocmod_scan_status: status_str.to_owned(),
            ocmod_scan_summary: summary.clone(),
            deliverable_archive_name: archive_name.to_owned(),
            deal_status,
            payment_hold_status,
        },
    );

    if next_ms_status == "submitted" {
        state.chat_hub.publish_user_live(
            buyer_id,
            UserLiveEvent::ToastNotice {
                kind: "exchange".into(),
                title: format!("Исполнитель загрузил архив {archive_name} (этап #{position})"),
                href: format!("/exchange/deals/{deal_id}"),
            },
        );
        if settings.notify_tg_max_on_new_task {
            let _ = author_notifications::enqueue_event(
                &state.db,
                buyer_id,
                AuthorEventKind::Dm,
                Some(&format!("ex_ms_sub:{milestone_id}")),
                "Исполнитель сдал этап на Бирже",
                &format!("Архив {archive_name} проверен: {summary}"),
                &format!("/exchange/deals/{deal_id}"),
            )
            .await;
        }
    }

    Ok((gate, summary))
}

pub async fn accept_milestone(
    state: &AppState,
    deal_id: Uuid,
    milestone_id: Uuid,
    buyer_id: Uuid,
) -> Result<(), AppError> {
    let settings = load_settings_cached(state).await?;
    let mut tx = state.db.begin().await?;

    let (deal_buyer, executor_id, mut deal_status, hold_status): (
        Uuid,
        Uuid,
        String,
        String,
    ) = sqlx::query_as(
        "SELECT buyer_id, executor_id, status, payment_hold_status
         FROM exchange_deals WHERE id = $1 FOR UPDATE",
    )
    .bind(deal_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;

    if deal_buyer != buyer_id {
        return Err(AppError::Classified(
            StatusCode::FORBIDDEN,
            "Только заказчик может принять этап",
            "forbidden",
        ));
    }
    if deal_status != "in_progress" || !matches!(hold_status.as_str(),"held_in_escrow"|"b2b_funded_nominal"|"agent_received"|"card_received") {
        return Err(AppError::BadRequest(
            "Приёмка этапа недоступна: сделка уже завершена или находится в арбитраже".into(),
        ));
    }

    check_executor(&mut tx,executor_id,0).await?;

    let (position, ms_status_str, scan_str, archive_name, scan_summary): (
        i32,
        String,
        String,
        String,
        String,
    ) = sqlx::query_as(
        "SELECT position, status, ocmod_scan_status,
                coalesce(deliverable_archive_name, ''), coalesce(ocmod_scan_summary, '')
         FROM exchange_milestones WHERE id = $1 AND deal_id = $2 FOR UPDATE",
    )
    .bind(milestone_id)
    .bind(deal_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;

    let ms_status = match ms_status_str.as_str() {
        "submitted" => MilestoneStatus::Submitted,
        "in_progress" => MilestoneStatus::InProgress,
        _ => MilestoneStatus::Pending,
    };
    let scan_status = match scan_str.as_str() {
        "clean" => OcmodGateStatus::Clean,
        "warning" => OcmodGateStatus::Warning,
        "critical_blocked" => OcmodGateStatus::CriticalBlocked,
        _ => OcmodGateStatus::NotUploaded,
    };

    if let Err(err) = can_accept_milestone(ms_status, true, scan_status) {
        return Err(AppError::BadRequest(err.into()));
    }

    sqlx::query(
        "UPDATE exchange_milestones
         SET status = 'accepted', accepted_by = $3, accepted_at = now()
         WHERE id = $1 AND deal_id = $2",
    )
    .bind(milestone_id)
    .bind(deal_id)
    .bind(buyer_id)
    .execute(&mut *tx)
    .await?;

    let remaining: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM exchange_milestones WHERE deal_id = $1 AND status <> 'accepted'",
    )
    .bind(deal_id)
    .fetch_one(&mut *tx)
    .await?;

    if remaining == 0 {
        deal_status = "completed".into();
        sqlx::query("INSERT INTO exchange_settlement_queue(deal_id,buyer_refund,executor_net,platform_fee)
            SELECT id,0,executor_net_kopecks,platform_fee_kopecks FROM exchange_deals WHERE id=$1")
            .bind(deal_id).execute(&mut *tx).await?;
        sqlx::query(
            "UPDATE exchange_deals
             SET status = 'completed', updated_at = now()
             WHERE id = $1",
        )
        .bind(deal_id)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    state.cache.bump_exchange();

    state.chat_hub.publish_exchange_deal(
        deal_id,
        ExchangeDealEvent::MilestoneUpdated {
            milestone_id: milestone_id.to_string(),
            position,
            status: "accepted".into(),
            ocmod_scan_status: scan_str,
            ocmod_scan_summary: scan_summary,
            deliverable_archive_name: archive_name,
            deal_status,
            payment_hold_status: hold_status,
        },
    );
    if remaining == 0 {
        tokio::join!(
            dm_bridge::push_user_unread_counters(state, deal_buyer),
            dm_bridge::push_user_unread_counters(state, executor_id),
        );
    }
    state.chat_hub.publish_user_live(
        executor_id,
        UserLiveEvent::ToastNotice {
            kind: "exchange".into(),
            title: format!("Этап #{position} принят"),
            href: format!("/exchange/deals/{deal_id}"),
        },
    );

    if settings.notify_tg_max_on_new_task {
        let _ = author_notifications::enqueue_event(
            &state.db,
            executor_id,
            AuthorEventKind::Payout,
            Some(&format!("ex_ms_acc:{milestone_id}")),
            "Этап на Бирже принят",
            "Заказчик принял этап. Статус расчётов доступен в карточке сделки.",
            &format!("/exchange/deals/{deal_id}"),
        )
        .await;
    }

    Ok(())
}

pub async fn load_deal_messages(
    db: &PgPool,
    deal_id: Uuid,lang:&str,
) -> Result<Vec<ExchangeDealMessageRow>, AppError> {
    let rows = sqlx::query_as::<_, ExchangeDealMessageRow>(
        "SELECT m.id,
                m.sender_id,
                coalesce(u.photo_id::text,'') AS sender_photo, coalesce(u.display_name, 'Участник') AS sender_name,
                coalesce(tr.translated_body,m.body) AS body,
                m.origin_channel,
                m.contact_leak_flagged,
                to_char(m.created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM HH24:MI') AS created_at_label
         FROM exchange_deal_messages m LEFT JOIN exchange_message_translations tr ON tr.message_id=m.id AND tr.lang=$2
         JOIN users u ON u.id = m.sender_id
         WHERE m.deal_id = $1
         ORDER BY m.created_at ASC, m.id ASC
         LIMIT 120",
    )
    .bind(deal_id).bind(lang)
    .fetch_all(db)
    .await?;
    Ok(rows)
}

pub async fn create_deal_message(
    state: &AppState,
    deal_id: Uuid,
    sender_id: Uuid,
    raw_body: &str,
    milestone_id: Option<Uuid>,lang:&str,
) -> Result<Uuid, AppError> {
    let body = raw_body.trim();
    let len = body.chars().count();
    if !(1..=2000).contains(&len) {
        return Err(AppError::BadRequest(
            "Сообщение в сделке должно содержать от 1 до 2000 символов".into(),
        ));
    }

    let settings = load_settings_cached(state).await?;
    let mut tx = state.db.begin().await?;
    let (buyer_id, executor_id, deal_number): (Uuid, Uuid, String) = sqlx::query_as(
        "SELECT buyer_id, executor_id, deal_number FROM exchange_deals WHERE id = $1 FOR KEY SHARE",
    )
    .bind(deal_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;

    if sender_id != buyer_id && sender_id != executor_id {
        return Err(AppError::Classified(
            StatusCode::FORBIDDEN,
            "Доступ к чату сделки разрешён только её участникам",
            "forbidden",
        ));
    }

    let valid_ms = if let Some(ms_id) = milestone_id {
        let belongs: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM exchange_milestones WHERE id = $1 AND deal_id = $2)",
        )
        .bind(ms_id)
        .bind(deal_id)
        .fetch_one(&mut *tx)
        .await?;
        if belongs { Some(ms_id) } else { None }
    } else {
        None
    };

    let leaks = detect_contact_leak(body);
    let flagged = settings.anti_bypass_guard_enabled && !leaks.is_empty();

    let (msg_id, written_at): (Uuid, String) = sqlx::query_as(
        "INSERT INTO exchange_deal_messages
            (deal_id, sender_id, milestone_id, body, contact_leak_flagged, origin_channel,source_lang)
         VALUES ($1, $2, $3, $4, $5, 'web',$6)
         RETURNING id, to_char(created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM HH24:MI')",
    )
    .bind(deal_id)
    .bind(sender_id)
    .bind(valid_ms)
    .bind(body)
    .bind(flagged).bind(lang)
    .fetch_one(&mut *tx)
    .await?;

    sqlx::query("UPDATE exchange_deals SET updated_at = now() WHERE id = $1")
        .bind(deal_id)
        .execute(&mut *tx)
        .await?;

    let sender_name: String = sqlx::query_scalar(
        "SELECT coalesce(display_name, 'Участник') FROM users WHERE id = $1",
    )
    .bind(sender_id)
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;

    state.chat_hub.publish_exchange_deal(
        deal_id,
        ExchangeDealEvent::MessageAdded {
            rendered: miropencart_templates::communication::render(body),
            id: msg_id.to_string(),
            sender_id: sender_id.to_string(),
            sender_name: sender_name.clone(),
            body: body.to_owned(),
            milestone_id: valid_ms.map(|id| id.to_string()),
            origin_channel: "web".into(),
            contact_leak_flagged: flagged,
            written_at,
        },
    );

    let counterparty_id = if sender_id == buyer_id { executor_id } else { buyer_id };
    state.chat_hub.publish_user_live(
        counterparty_id,
        UserLiveEvent::ToastNotice {
            kind: "exchange".into(),
            title: format!("{sender_name} написал по сделке {deal_number}"),
            href: format!("/exchange/deals/{deal_id}#deal-chat"),
        },
    );

    Ok(msg_id)
}

pub async fn resolve_dispute(
    state: &AppState,
    mut tx: sqlx::Transaction<'_,sqlx::Postgres>,
    dispute_id: Uuid,
    admin_id: Uuid,
    buyer_refund_percent: i64,
    basis:&str,
) -> Result<(), AppError> {
    let (deal_id, buyer_id, executor_id, deal_number, gross_kopecks, base_bps, b2b_bps, status): (
        Uuid,
        Uuid,
        Uuid,
        String,
        i64,
        i32,
        i32,
        String,
    ) = sqlx::query_as(
        "SELECT d.id, d.buyer_id, d.executor_id, d.deal_number, d.gross_kopecks,
                d.applied_fee_bps, d.b2b_surcharge_bps, disp.status
         FROM exchange_disputes disp
         JOIN exchange_deals d ON d.id = disp.deal_id
         WHERE disp.id = $1 AND d.status='disputed' AND d.payment_hold_status IN ('held_in_escrow','b2b_funded_nominal','agent_received','card_received') FOR UPDATE",
    )
    .bind(dispute_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;

    if status != "open" {
        return Err(AppError::BadRequest("Спор уже закрыт администратором".into()));
    }

    if !(5..=300).contains(&basis.chars().count()) || !(0..=100).contains(&buyer_refund_percent) || [buyer_id,executor_id].contains(&admin_id) { return Err(AppError::Forbidden); }
    let split = calculate_dispute_split(
        gross_kopecks,
        i64::from(base_bps + b2b_bps),
        buyer_refund_percent,
    )
    .ok_or_else(|| AppError::BadRequest("Процент возврата должен быть от 0 до 100".into()))?;

    if split.executor_net_kopecks>0 { check_executor(&mut tx,executor_id,0).await?; }
    let disp_status = if buyer_refund_percent == 100 {
        "resolved_buyer_refund"
    } else if buyer_refund_percent == 0 {
        "resolved_executor_release"
    } else {
        "resolved_split"
    };

    sqlx::query(
        "UPDATE exchange_disputes
         SET status = $2,
             buyer_refund_kopecks = $3,
             executor_release_kopecks = $4,
             platform_fee_retained_kopecks = $5,
             resolved_by = $6, resolution_basis=$7,
             resolved_at = now()
         WHERE id = $1",
    )
    .bind(dispute_id)
    .bind(disp_status)
    .bind(split.buyer_refund_kopecks)
    .bind(split.executor_net_kopecks)
    .bind(split.platform_fee_kopecks)
    .bind(admin_id).bind(basis)
    .execute(&mut *tx)
    .await?;

    sqlx::query("INSERT INTO exchange_settlement_queue(deal_id,buyer_refund,executor_net,platform_fee)
         VALUES($1,$2,$3,$4)")
        .bind(deal_id).bind(split.buyer_refund_kopecks).bind(split.executor_net_kopecks)
        .bind(split.platform_fee_kopecks).execute(&mut *tx).await?;
    sqlx::query(
        "UPDATE exchange_deals
         SET status = 'completed', updated_at = now()
         WHERE id = $1",
    )
    .bind(deal_id)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    state.cache.bump_exchange();

    tokio::join!(
        dm_bridge::push_user_unread_counters(state, buyer_id),
        dm_bridge::push_user_unread_counters(state, executor_id),
    );
    for uid in [buyer_id, executor_id] {
        state.chat_hub.publish_user_live(
            uid,
            UserLiveEvent::ToastNotice {
                kind: "exchange".into(),
                title: format!("Арбитраж завершён по сделке {deal_number}"),
                href: format!("/exchange/deals/{deal_id}"),
            },
        );
    }
    Ok(())
}
