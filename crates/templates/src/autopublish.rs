use askama::Template;
use crate::filters;

pub struct AutopublishSettingsView {
    pub enabled: bool,
    pub quiet_hours_enabled: bool,
    pub quiet_start_hour: i16,
    pub quiet_end_hour: i16,
    pub min_interval_minutes: i32,
    pub default_utm_campaign: String,
    pub dzen_feed_enabled: bool,
    pub dzen_feed_title: String,
    pub dzen_feed_description: String,
    pub dzen_has_token: bool,
    pub dzen_last_fetched_at: String,
    pub dzen_last_user_agent: String,
    pub dzen_feed_url: String,
    pub dzen_items_count: usize,
}

pub struct AutopublishChannelView {
    pub id: String,
    pub provider: String,
    pub provider_label: &'static str,
    pub label: String,
    pub target_ref: String,
    pub has_token: bool,
    pub template_body: String,
    pub utm_source: String,
    pub attach_cover: bool,
    pub include_link_button: bool,
    pub button_label: String,
    pub enabled: bool,
    pub generation: String,
    pub last_published_at: String,
    pub last_error: String,
    pub sent_count: i64,
    pub fail_count: i64,
}

pub struct AutopublishRouteView {
    pub id: String,
    pub source_kind: String,
    pub source_label: &'static str,
    pub category_slug: String,
    pub channel_id: String,
    pub channel_label: String,
    pub priority: i32,
    pub auto_publish: bool,
    pub delay_minutes: i32,
}

pub struct AutopublishOutboxView {
    pub preview: String,
    pub id: String,
    pub channel_label: String,
    pub provider: String,
    pub source_kind: String,
    pub status: String,
    pub status_label: &'static str,
    pub attempts: i32,
    pub external_url: String,
    pub last_error: String,
    pub next_run_at: String,
    pub published_at: String,
}

#[derive(Template)]
#[template(path = "admin_autopublish.html")]
pub struct AdminAutopublishTemplate {
    pub lang: String,
    pub notice: String,
    pub settings: AutopublishSettingsView,
    pub channels: Vec<AutopublishChannelView>,
    pub routes: Vec<AutopublishRouteView>,
    pub outbox: Vec<AutopublishOutboxView>,
    pub categories: Vec<(String, String)>,
}

#[derive(Template)]
#[template(path = "admin_autopublish.html", block = "outbox_rows")]
pub struct AdminAutopublishOutboxPartial {
    pub outbox: Vec<AutopublishOutboxView>,
}

pub struct PlanItem {
    pub key: &'static str,
    pub name: &'static str,
    pub goal: &'static str,
    pub phase: String,
    pub revision: i64,
    pub updated: String,
}

#[derive(Template)]
#[template(path = "admin_distribution.html")]
pub struct DistributionPlan {
    pub lang: String,
    pub group: String,
    pub groups: &'static [(&'static str, &'static str)],
    pub phases: &'static [(&'static str, &'static str)],
    pub items: Vec<PlanItem>,
    pub verified: usize,
    pub total: usize,
    pub enabled: bool,
    pub channels: usize,
    pub routes: usize,
    pub feed: Option<usize>,
    pub max_bot: bool,
    pub owner: bool,
    pub notice: &'static str,
}
