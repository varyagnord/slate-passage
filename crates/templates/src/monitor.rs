use crate::filters;
use askama::Template;

pub struct CacheStats {
    pub total_hit_rate: String,
    pub page_hit_rate: String,
    pub data_hit_rate: String,
    pub page_hits: u64,
    pub page_stale_hits: u64,
    pub page_misses: u64,
    pub page_evictions: u64,
    pub page_entries: u64,
    pub page_used_mb: String,
    pub page_budget_mb: u64,
    pub data_hits: u64,
    pub data_misses: u64,
    pub data_evictions: u64,
    pub data_entries: u64,
    pub data_used_mb: String,
    pub data_budget_mb: u64,
    pub search_hits: u64,
    pub search_misses: u64,
    pub search_entries: u64,
    pub revalidating_inflight: usize,
    pub catalog_epoch: u64,
    pub reviews_epoch: u64,
    pub layout_epoch: u64,
    pub locale_epoch: u64,
    pub content_epoch: u64,
    pub forum_epoch: u64,
    pub exchange_epoch: u64,
    pub autopublish_epoch: u64,
    pub video_gateway_epoch: u64,
    pub soft_ttl_secs: u64,
    pub hard_ttl_secs: u64,
}

pub struct Row {
    pub title: String,
    pub reason: String,
    pub source: String,
    pub site: String,
    pub status: i32,
    pub count: i64,
    pub denominator: i64,
    pub first: String,
    pub last: String,
    pub url: String,
}
pub struct Detail {
    pub code: String,
    pub at: String,
    pub title: String,
    pub cause: String,
    pub hint: String,
    pub status: i32,
    pub page: String,
    pub referring: String,
    pub duration: i64,
    pub release: String,
}
#[derive(Template)]
#[template(path = "admin_health.html")]
pub struct Journal {
    pub lang: String,
    pub summary: String,
    pub incidents: Vec<String>,
    pub dropped: i64,
    pub settings: bool,
    pub cache: CacheStats,
    pub cache_purged: bool,
    pub filters: Vec<(String, String, Vec<(String, String)>, String)>,
    pub code: String,
    pub groups: Vec<Row>,
    pub details: Vec<Detail>,
    pub detailed: bool,
    pub next: String,
}
#[derive(Template)]
#[template(path = "admin_health_settings.html")]
pub struct Settings {
    pub lang: String,
    pub enabled: bool,
    pub addresses: String,
    pub results: Vec<(String, String, String, String)>,
    pub notice: String,
}
