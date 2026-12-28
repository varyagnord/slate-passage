use crate::filters;
use askama::Template;

#[derive(Debug, Clone)]
pub struct ExchangeTaskView {
    pub slug: String,
    pub title: String,
    pub summary: String,
    pub buyer_photo:String,
    pub buyer_name: String,
    pub buyer_initials: String,
    pub category: String,
    pub oc_version: String,
    pub php_version: String,
    pub theme_name: String,
    pub budget_min: String,
    pub budget_max: String,
    pub deadline_days: i32,
    pub settlement_mode: String,
    pub is_urgent: bool,
    pub is_friendly_repeat: bool,
    pub bids_count: i32,
    pub created_at: String,
    pub pro_head_start_active: bool,
}

#[derive(Debug, Clone)]
pub struct ExchangeFixedServiceView {
    pub slug: String,
    pub module_slug: String,
    pub module_title: String,
    pub author_photo:String,
    pub author_name: String,
    pub author_initials: String,
    pub title: String,
    pub description: String,
    pub oc_versions: String,
    pub module_price: String,
    pub setup_price: String,
    pub turnaround_days: i32,
    pub orders_count: i32,
}

#[derive(Template)]
#[template(path = "exchange.html")]
pub struct ExchangeIndexTemplate {
    pub lang: String,
    pub enabled: bool,
    pub suggest: bool,
    pub b2b: bool,
    pub active_category: String,
    pub active_query: String,
    pub active_sort: String,
    pub total_tasks_count: usize,
    pub from_forum_slug: String,
    pub prefill_module_slug: String,
    pub prefill_module_title: String,
    pub prefill_title: String,
    pub prefill_summary: String,
    pub prefill_oc_version: String,
    pub signed_in: bool,
    pub viewer_is_pro: bool,
    pub fee_standard_pct: String,
    pub fee_pro_pct: String,
    pub fee_friendly_pct: String,
    pub tasks: Vec<ExchangeTaskView>,
    pub services: Vec<ExchangeFixedServiceView>,
}

#[derive(Template)]
#[template(path = "exchange_new.html")]
pub struct ExchangeNewTemplate {
    pub invoice_enabled:bool, pub card_enabled:bool, pub card_limit_rub:i32,
    pub lang: String,
    pub enabled: bool,
    pub suggest: bool,
    pub b2b: bool,
    pub active_category: String,
    pub active_template: String,
    pub from_forum_slug: String,
    pub prefill_module_slug: String,
    pub prefill_module_title: String,
    pub prefill_title: String,
    pub prefill_summary: String,
    pub prefill_oc_version: String,
    pub prefill_budget_min: String,
    pub prefill_budget_max: String,
    pub prefill_deadline_days: String,
    pub signed_in: bool,
    pub viewer_is_pro: bool,
    pub fee_standard_pct: String,
    pub fee_pro_pct: String,
    pub fee_friendly_pct: String,
}


#[derive(Debug, Clone)]
pub struct ExchangeBidView {
    pub id: String,
    pub executor_photo:String,
    pub executor_name: String,
    pub executor_pro: bool,
    pub price: String,
    pub days: i32,
    pub pitch: String,
    pub is_boosted: bool,
    pub contact_leak_flagged: bool,
    pub status: String,
    pub created_at: String,
}

#[derive(Template)]
#[template(path = "exchange_task.html")]
pub struct ExchangeTaskDetailTemplate {
    pub payable:bool,
    pub brief: String,
    pub pages: Vec<i64>,
    pub lang: String,
    pub task_id: String,
    pub slug: String,
    pub title: String,
    pub summary: String,
    pub buyer_photo:String,
    pub buyer_name: String,
    pub buyer_initials: String,
    pub category: String,
    pub oc_version: String,
    pub php_version: String,
    pub theme_name: String,
    pub budget_min: String,
    pub budget_max: String,
    pub deadline_days: i32,
    pub settlement_mode: String,
    pub is_urgent: bool,
    pub is_private_nda: bool,
    pub is_friendly_repeat: bool,
    pub status: String,
    pub created_at: String,
    pub signed_in: bool,
    pub is_buyer: bool,
    pub bids: Vec<ExchangeBidView>,
}

#[derive(Debug, Clone)]
pub struct ExchangeMilestoneView {
    pub id: String,
    pub position: i32,
    pub title: String,
    pub amount: String,
    pub status: String,
    pub deliverable_archive_name: String,
    pub ocmod_scan_status: String,
    pub ocmod_scan_summary: String,
    pub act_pep_signed: bool,
    pub auto_accept_label: String,
}

#[derive(Debug, Clone)]
pub struct ExchangeDealMessageView {
    pub id: String,
    pub sender_photo:String,
    pub sender_name: String,
    pub is_own: bool,
    pub origin_channel: String,
    pub contact_leak_flagged: bool,
    pub body: String,
    pub created_at: String,
}

#[derive(Template)]
#[template(path = "exchange_deal.html")]
pub struct ExchangeDealTemplate {
    pub card:Option<(String,String,bool)>,
    pub invoice:Option<(String,String,String,String,String)>,
    pub lang: String,
    pub deal_id: String,
    pub deal_number: String,
    pub title: String,
    pub buyer_photo:String,
    pub buyer_name: String,
    pub buyer_initials: String,
    pub executor_photo:String,
    pub executor_name: String,
    pub is_buyer: bool,
    pub is_executor: bool,
    pub settlement_channel: String,
    pub fee_tier: String,
    pub gross: String,
    pub total_fee_pct: i32,
    pub platform_fee: String,
    pub executor_net: String,
    pub payment_hold_status: String,
    pub payout_bank: String,
    pub npd_check_status: String,
    pub status: String,
    pub milestones: Vec<ExchangeMilestoneView>,
    pub messages: Vec<ExchangeDealMessageView>,
}

#[derive(Template)]
#[template(path = "exchange_task_bids_block.html")]
pub struct ExchangeTaskBidsBlockTemplate {
    pub payable:bool,
    pub slug: String,
    pub settlement_mode: String,
    pub status: String,
    pub is_buyer: bool,
    pub bids: Vec<ExchangeBidView>,
}

#[derive(Template)]
#[template(path = "exchange_deal_milestones_block.html")]
pub struct ExchangeDealMilestonesBlockTemplate {
    pub deal_id: String,
    pub is_buyer: bool,
    pub is_executor: bool,
    pub milestones: Vec<ExchangeMilestoneView>,
}

#[derive(Template)]
#[template(path = "exchange_deal_chat_block.html")]
pub struct ExchangeDealChatBlockTemplate {
    pub deal_id: String,
    pub messages: Vec<ExchangeDealMessageView>,
}

#[derive(Debug, Clone)]
pub struct MatchedModuleView {
    pub slug: String,
    pub title: String,
    pub summary: String,
    pub price: String,
}

#[derive(Debug, Clone)]
pub struct SynergyNodeView {
    pub node_kind: String,
    pub slug: String,
    pub title: String,
    pub subtitle: String,
    pub price: String,
}

#[derive(Template)]
#[template(path = "exchange_ai_brief_panel.html")]
pub struct ExchangeAiBriefPanelTemplate {
    pub category: String,
    pub complexity: String,
    pub suggested_budget_min: i64,
    pub suggested_budget_max: i64,
    pub suggested_days: i32,
    pub checklist: Vec<String>,
    pub matched_modules: Vec<MatchedModuleView>,
    pub synergy_nodes: Vec<SynergyNodeView>,
}

#[derive(Debug, Clone)]
pub struct AdminDisputeView {
    pub id: String,
    pub deal_id: String,
    pub deal_number: String,
    pub deal_title: String,
    pub gross: String,
    pub total_fee_pct: i32,
    pub reason: String,
    pub ai_summary: String,
    pub status: String,
}

#[derive(Template)]
#[template(path = "admin_exchange.html")]
pub struct AdminExchangeTemplate {
    pub mandates:Vec<(String,String,String,String)>,
    pub cards_ready:bool, pub cards:Vec<(String,String,String,String,i64,i64,bool,bool,i64,i64,String,String)>,
    pub metrics: (i64,i64,i64,i64),
    pub lang: String,
    pub settings: AdminExchangeSettingsView,
    pub disputes: Vec<AdminDisputeView>,
}

/// Decoupled Askama view model for Admin Exchange settings so templates stay crate-independent.
#[derive(Debug, Clone)]
pub struct AdminExchangeSettingsView {
    pub npd_enabled:bool,
    pub invoice_enabled: bool,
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

#[derive(Template)]
#[template(path="agent_transfers.html")]
pub struct AgentTransfers {
    pub lang:String,
    pub deals:Vec<(String,String,String,crate::Kopecks,String,String,String,crate::Kopecks,crate::Kopecks,crate::Kopecks)>,
    pub candidates:Vec<(String,String,String,String,bool)>,
    pub fixed:Vec<(String,String,String,String)>,
    pub alerts:Vec<String>,
    pub banks: Vec<(&'static str,bool,bool,String)>,
    pub legs: Vec<(String,String,String,crate::Kopecks,bool,String,bool)>,
}

#[derive(Template)]
#[template(path="settlement.html")]
pub struct SettlementPage {
    pub lang:String,
    pub banks: Vec<(&'static str,&'static str,String,String,bool)>,
    pub rows: Vec<(&'static str,&'static str,String)>,
    pub revision:i64,
    pub proposal:String,
    pub scope:String,
}

impl AgentTransfers {
    pub fn bound_account(&self,id:&str)->Option<&(String,String,String,String)> {
        self.fixed.iter().find(|row|row.0==id)
    }
}
pub struct PayPanel{
pub cadence:String,pub key:String,pub busy:bool,pub enabled:bool,
pub options:Vec<(String,String,String,String,bool,String)>,
pub history:Vec<(String,String,String,&'static str,bool)>
}
#[derive(Template)]
#[template(path="treasury.html")]
pub struct Treasury{
pub projects:Vec<(String,String)>,
pub mail_status:(String,String,i64,i64,bool,bool,String),
pub forecasts:Vec<(String,String,i64,String,String,String,String,String,String)>,
pub others:Vec<(String,String,String,String)>,
pub health:&'static str,pub warning:bool,pub destination:String,pub choices:Vec<(String,String)>,pub revision:i64,pub automatic:bool,
pub refresh:String,
pub lang:String,pub simulation:Option<(String,String)>,pub liability:String,pub exchange:String,pub unmatched:i64,pub alarms:i64,
pub statements:Vec<(String,String,String,bool)>,
pub pending:Vec<(String,String,String,String,&'static str,&'static str,String)>,
pub credits:Vec<(String,String,String,String,String)>,
pub batches:Vec<(String,String,i64,String,String,String,String,String,bool,String)>
}
