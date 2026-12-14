use askama::Template;
use crate::filters;

pub struct AiGrowthToolView {
    pub tool_key: String,
    pub display_name: String,
    pub enabled: bool,
    pub auto_apply: bool,
    pub cadence_hours: i32,
    pub max_items_per_run: i32,
    pub daily_budget_tokens: i32,
    pub min_confidence: i16,
    pub tokens_used_today: i64,
    pub pending_count: i64,
    pub applied_count: i64,
    pub last_run_at: String,
    pub next_run_at: String,
    pub last_status: String,
    pub last_summary: String,
}

pub struct AiGrowthProposalView {
    pub id: String,
    pub tool_key: String,
    pub tool_label: String,
    pub target_type: String,
    pub target_path: String,
    pub title: String,
    pub summary: String,
    pub confidence: i16,
    pub impact_score: i16,
    pub status: String,
    pub preview_before: String,
    pub preview_after: String,
    pub review_note: String,
    pub created_at: String,
}

pub struct AiGrowthExperimentView {
    pub id: String,
    pub module_slug: String,
    pub module_title: String,
    pub lang: String,
    pub baseline_title: String,
    pub variant_title: String,
    pub variant_description: String,
    pub baseline_impressions: i32,
    pub baseline_ctr: String,
    pub variant_impressions: i32,
    pub variant_ctr: String,
    pub status: String,
    pub started_at: String,
    pub ends_at: String,
}

pub struct AiGrowthWatchlistView {
    pub id: String,
    pub niche_slug: String,
    pub niche_title: String,
    pub competitor_ref: String,
    pub builds_label: String,
    pub last_competitor_update: String,
    pub estimated_monthly_demand: i32,
    pub opportunity_score: i16,
    pub status: String,
    pub notes: String,
}

pub struct AiGrowthRunView {
    pub tool_label: String,
    pub trigger_source: String,
    pub status: String,
    pub items_scanned: i32,
    pub proposals_created: i32,
    pub auto_applied: i32,
    pub tokens_used: i32,
    pub duration_ms: i32,
    pub summary: String,
    pub started_at: String,
}

#[derive(Template)]
#[template(path = "admin_ai_growth.html")]
pub struct AdminAiGrowthTemplate {
    pub lang: String,
    pub tab: String,
    pub status_filter: String,
    pub tool_filter: String,
    pub notice: String,
    pub ai_ready: bool,
    pub enabled_tools_count: usize,
    pub pending_total: i64,
    pub applied_total: i64,
    pub running_experiments_count: usize,
    pub tokens_today_total: i64,
    pub cache_epoch: u64,
    pub cache_hit_rate: String,
    pub tools: Vec<AiGrowthToolView>,
    pub proposals: Vec<AiGrowthProposalView>,
    pub experiments: Vec<AiGrowthExperimentView>,
    pub watchlist: Vec<AiGrowthWatchlistView>,
    pub runs: Vec<AiGrowthRunView>,
}
