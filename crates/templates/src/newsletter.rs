use askama::Template;

use crate::filters;

#[derive(Debug, Clone, Default)]
pub struct NewsletterAccountView {
    pub has_email: bool,
    pub email: String,
    pub status: String, // "none" | "pending" | "active" | "paused" | "unsubscribed" | "bounced"
    pub topic_digest_blog: bool,
    pub topic_site_news: bool,
    pub topic_exchange_demand: bool,
    pub cadence: String,
    pub confirmed_at: String,
}

#[derive(Debug, Clone)]
pub struct AdminNewsletterSettingsView {
    pub enabled: bool,
    pub auto_weekly_digest: bool,
    pub digest_weekday: i16,
    pub digest_hour_msk: i16,
    pub batch_size: i32,
    pub max_per_minute: i32,
    pub inactive_pause_days: i32,
    pub include_graph_modules: bool,
    pub sender_name: String,
    pub reply_to_email: String,
    pub telegram_channel_url: String,
    pub max_channel_url: String,
}

#[derive(Debug, Clone, Default)]
pub struct AdminNewsletterStatsView {
    pub active_total: i64,
    pub active_digest: i64,
    pub active_news: i64,
    pub active_demand: i64,
    pub pending_confirm: i64,
    pub paused_total: i64,
    pub unsubscribed_total: i64,
    pub bounced_total: i64,
    pub new_7d: i64,
    pub sent_30d: i64,
    pub utm_visits_30d: i64,
    pub active_sending_issues: i64,
}

#[derive(Debug, Clone)]
pub struct AdminNewsletterIssueRow {
    pub id: String,
    pub kind: String,
    pub kind_label: String,
    pub status: String,
    pub status_label: String,
    pub subject: String,
    pub preheader: String,
    pub intro_md: String,
    pub items_count: usize,
    pub target_count: i32,
    pub sent_count: i32,
    pub failed_count: i32,
    pub skipped_count: i32,
    pub progress_pct: i32,
    pub created_at: String,
    pub completed_at: String,
    pub preview_items: Vec<AdminNewsletterPreviewItem>,
}

#[derive(Debug, Clone)]
pub struct AdminNewsletterPreviewItem {
    pub kind_label: String,
    pub title: String,
    pub excerpt: String,
    pub path: String,
    pub date: String,
}

#[derive(Debug, Clone)]
pub struct AdminNewsletterSubscriberRow {
    pub id: String,
    pub email: String,
    pub status: String,
    pub status_label: String,
    pub topics_label: String,
    pub cadence_label: String,
    pub source_surface: String,
    pub has_account: bool,
    pub created_at: String,
    pub last_sent_at: String,
}

#[derive(Debug, Clone)]
pub struct AdminNewsletterSurfaceRow {
    pub surface: String,
    pub label: String,
    pub total: i64,
    pub active: i64,
}

#[derive(Template)]
#[template(path = "admin_newsletter.html")]
pub struct AdminNewsletterTemplate {
    pub lang: String,
    pub settings: AdminNewsletterSettingsView,
    pub stats: AdminNewsletterStatsView,
    pub issues: Vec<AdminNewsletterIssueRow>,
    pub subscribers: Vec<AdminNewsletterSubscriberRow>,
    pub surfaces: Vec<AdminNewsletterSurfaceRow>,
    pub flash: String,
}

#[derive(Template)]
#[template(path = "admin_newsletter_live.html")]
pub struct AdminNewsletterLivePartialTemplate {
    pub stats: AdminNewsletterStatsView,
    pub issues: Vec<AdminNewsletterIssueRow>,
    pub subscribers: Vec<AdminNewsletterSubscriberRow>,
    pub surfaces: Vec<AdminNewsletterSurfaceRow>,
    pub flash: String,
}

#[derive(Template)]
#[template(path = "newsletter_preferences.html")]
pub struct NewsletterPreferencesTemplate {
    pub lang: String,
    pub token: String,
    pub email_masked: String,
    pub status: String,
    pub mode: String, // "confirmed" | "unsubscribed" | "saved" | "manage" | "expired"
    pub topic_digest_blog: bool,
    pub topic_site_news: bool,
    pub topic_exchange_demand: bool,
    pub cadence: String,
    pub is_authenticated: bool,
}

#[derive(Template)]
#[template(path = "newsletter_subscribe_result.html")]
pub struct NewsletterSubscribeResultTemplate {
    pub ok: bool,
    pub tone: String, // "success" | "pending" | "error"
    pub heading: String,
    pub message: String,
    pub surface: String,
}
