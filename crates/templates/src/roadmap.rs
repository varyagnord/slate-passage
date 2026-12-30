use crate::filters;
use askama::Template;

#[derive(Clone, Debug)]
pub struct GrowthCohortRow {
    pub cohort_month: String,
    pub buyers: i64,
    pub repeat_buyers: i64,
    pub repeat_rate_pct: String,
    pub orders: i64,
    pub gross_rub: String,
    pub platform_fee_rub: String,
    pub est_acquiring_rub: String,
    pub net_margin_rub: String,
}

#[derive(Clone, Debug)]
pub struct GrowthModuleConversionRow {
    pub module_id: String,
    pub title: String,
    pub slug: String,
    pub visits_30d: i64,
    pub paid_orders_30d: i64,
    pub conversion_pct: String,
    pub revenue_rub: String,
}

#[derive(Clone, Debug)]
pub struct GrowthFunnelRow {
    pub stage_label: String,
    pub events: i64,
    pub sellers: i64,
    pub avg_minutes: String,
}

#[derive(Clone, Debug)]
pub struct Program50SlotRow {
    pub automatic: bool,
    pub id: String,
    pub slot_number: i16,
    pub seller_id: String,
    pub seller_name: String,
    pub status: String,
    pub stage_label: String,
    pub current_fee_pct: String,
    pub referral_cap_pct: String,
    pub promo_zero_summary: String,
    pub direct_traffic_pct: String,
    pub promo_zero_scope: String,
    pub promo_zero_sales_limit: i32,
    pub promo_zero_gmv_cap_rub: i64,
    pub promo_zero_days: i32,
    pub stage1_fee_input: String,
    pub stage1_days: i32,
    pub stage2_fee_input: String,
    pub stage2_days: i32,
    pub direct_override_pct: String,
    pub referral_cap_input: String,
    pub stage1_ends: String,
    pub stage2_ends: String,
    pub paid_orders: i64,
    pub gross_rub: String,
}

#[derive(Clone, Debug)]
pub struct TestChannelRunRow {
    pub created_at: String,
    pub provider: String,
    pub channel_label: String,
    pub cover_source: String,
    pub status: String,
    pub latency_ms: i32,
    pub detail: String,
}

#[derive(Template)]
#[template(path = "admin_program50.html")]
pub struct AdminProgram50Template {
    pub sales: String,
    pub saved: String,
    pub pending: i64,
    pub direct_default_pct: String,
    pub used_slots: i64,
    pub remaining_slots: i64,
    pub slots: Vec<Program50SlotRow>,
    pub test_runs: Vec<TestChannelRunRow>,
    pub test_channel_count: i64,
    pub notice: String,
}

#[derive(Clone, Debug)]
pub struct StoreCompatibilityRow {
    pub module_title: String,
    pub module_slug: String,
    pub status: String,
    pub status_label: String,
    pub evidence_label: String,
}

#[derive(Clone, Debug)]
pub struct StoreCardView {
    pub id: String,
    pub title: String,
    pub domain: String,
    pub cms_family: String,
    pub cms_version: String,
    pub php_version: String,
    pub theme_name: String,
    pub active_tokens: i64,
    pub compat_rows: Vec<StoreCompatibilityRow>,
}

#[derive(Clone, Debug)]
pub struct ConnectorTokenView {
    pub id: String,
    pub store_title: String,
    pub plugin_version: String,
    pub last_seen: String,
    pub created_at: String,
}

#[derive(Clone, Debug)]
pub struct StudioOrgView {
    pub id: String,
    pub title: String,
    pub role: String,
    pub stores_count: i64,
    pub members_count: i64,
}

#[derive(Template)]
#[template(path = "customer_stores.html")]
pub struct CustomerStoresTemplate {
    pub lang: String,
    pub stores: Vec<StoreCardView>,
    pub tokens: Vec<ConnectorTokenView>,
    pub studios: Vec<StudioOrgView>,
    pub issued_token_once: String,
    pub notice: String,
}

#[derive(Clone, Debug)]
pub struct DemandTopicRow {
    pub topic: String,
    pub unique_sessions: i64,
    pub watchers: i64,
    pub notified: i64,
    pub oc_version_hint: String,
}

#[derive(Template)]
#[template(path = "seller_demand.html")]
pub struct SellerDemandTemplate {
    pub lang: String,
    pub topics: Vec<DemandTopicRow>,
    pub kb_pending_count: i64,
}
