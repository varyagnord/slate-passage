use askama::Template;

use crate::{AdminSearchSettings, filters};

pub struct ConnectionCard {
    pub waiting_for_code: bool,
    pub kind: String,
    pub label: String,
    pub client: String,
    pub resource: String,
    pub connected: bool,
    pub write: bool,
    pub status: String,
    pub options: Vec<(String, String)>,
    pub last_ok: String,
}
pub struct Report {
    pub provider: String,
    pub report: String,
    pub resource: String,
    pub headings: Vec<String>,
    pub rows: Vec<Vec<String>>,
    pub at: String,
}
pub struct Campaign {
    pub id: i64,
    pub name: String,
    pub state: String,
    pub enabled: bool,
    pub limit: String,
    pub period: String,
    pub path: String,
    pub purchase: bool,
    pub outcome: String,
    pub before: String,
    pub current_goal: String,
    pub goal_signals: Option<GoalSignals>,
}

#[derive(Clone)]
pub struct GoalSignals {
    pub paid: i64,
    pub free: i64,
    pub cpa: Option<String>,
    pub recommendation: &'static str,
}

pub struct OrderValue {
    pub id: String,
    pub date: String,
    pub gross: String,
    pub refunded: String,
    pub acquiring: String,
    pub contribution: String,
    pub attribution: &'static str,
    pub delivery: &'static str,
}

pub struct ValueSummary {
    pub clicks: i64,
    pub attributed_orders: i64,
    pub pending_value: i64,
    pub confirmed_value: String,
    pub orders: Vec<OrderValue>,
    pub crm_enabled: bool,
    pub evidence: String,
    pub crm_goal: String,
}

#[derive(Template)]
#[template(path = "admin_promotion.html")]
pub struct PromotionPage {
    pub tab: String,
    pub owner: bool,
    pub host_filter: String,
    pub campaign_filter: String,
    pub connections: Vec<ConnectionCard>,
    pub reports: Vec<Report>,
    pub campaigns: Vec<Campaign>,
    pub orders: i64,
    pub gross: String,
    pub returns: String,
    pub income: String,
    pub free_files: i64,
    pub search: Option<AdminSearchSettings>,
    pub index: Vec<(bool, i64, String, String)>,
    pub groups: Vec<(String, String, bool)>,
    pub live: bool,
    pub goals: bool,
    pub weekly: bool,
    pub events: Vec<(String, String, i64)>,
    pub history: Vec<(String, String, String, String)>,
    pub summary: String,
    pub paid_goal: Option<(i64, i64)>,
    pub value: Option<ValueSummary>,
}
