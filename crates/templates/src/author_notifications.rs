use crate::filters;
use askama::Template;

#[derive(Debug, Clone)]
pub struct AdminNotifyChannelRow {
    pub provider: String,
    pub label: String,
    pub enabled: bool,
    pub bot_username: String,
    pub has_token: bool,
    pub generation: String,
    pub linked_authors: i64,
    pub sent_24h: i64,
    pub queued_count: i64,
    pub failed_count: i64,
    pub last_error: String,
}

#[derive(Debug, Clone)]
pub struct AdminNotifyOutboxRow {
    pub id: String,
    pub provider: String,
    pub seller_name: String,
    pub event_kind: String,
    pub title: String,
    pub state: String,
    pub attempts: i32,
    pub created_at: String,
    pub last_error: String,
}

#[derive(Debug, Clone)]
pub struct AdminEmailBridgeView {
    pub notify_enabled: bool,
    pub reply_enabled: bool,
    pub reply_address: String,
    pub require_from_match: bool,
    pub webhook_secret_configured: bool,
    pub sent_24h: i64,
    pub replies_24h: i64,
    pub failed_count: i64,
}

#[derive(Template)]
#[template(path = "admin_notifications.html")]
pub struct AdminNotificationsTemplate {
    pub lang: String,
    pub channels: Vec<AdminNotifyChannelRow>,
    pub email_bridge: AdminEmailBridgeView,
    pub outbox: Vec<AdminNotifyOutboxRow>,
    pub notice: String,
    pub is_owner: bool,
}

#[derive(Debug, Clone)]
pub struct SellerNotifyChannelCard {
    pub provider: String,
    pub label: String,
    pub admin_enabled: bool,
    pub bot_ready: bool,
    pub bot_username: String,
    pub author_enabled: bool,
    pub linked: bool,
    pub handle: String,
    pub linked_at: String,
}

#[derive(Debug, Clone)]
pub struct SellerNotifyHistoryRow {
    pub provider: String,
    pub event_kind: String,
    pub title: String,
    pub state: String,
    pub created_at: String,
}

#[derive(Template)]
#[template(path = "seller_notifications.html")]
pub struct SellerNotificationsTemplate {
    pub lang: String,
    pub channels: Vec<SellerNotifyChannelCard>,
    pub telegram_enabled: bool,
    pub max_enabled: bool,
    pub notify_dm_email: bool,
    pub allow_tg_max_reply: bool,
    pub email_bridge_enabled: bool,
    pub email_reply_enabled: bool,
    pub notify_sales: bool,
    pub notify_dm: bool,
    pub notify_reviews: bool,
    pub notify_forum: bool,
    pub notify_payouts: bool,
    pub notify_moderation: bool,
    pub quiet_hours_enabled: bool,
    pub quiet_start_hour: i16,
    pub quiet_end_hour: i16,
    pub pending_link_id: String,
    pub pending_link_provider: String,
    pub pending_link_url: String,
    pub pending_link_code: String,
    pub notice: String,
    pub recent: Vec<SellerNotifyHistoryRow>,
}
