use crate::filters;
use askama::Template;

#[derive(Debug, Clone)]
pub struct NotifyInboxItemRow {
    pub id: String,
    pub category_label: String,
    pub severity: String,
    pub title: String,
    pub body: String,
    pub href: String,
    pub created_at: String,
    pub is_unread: bool,
}

#[derive(Debug, Clone)]
pub struct PushDeviceRow {
    pub id: String,
    pub platform: String,
    pub device_label: String,
    pub last_success: String,
    pub created_at: String,
    pub fail_count: i32,
}

#[derive(Debug, Clone)]
pub struct NotifyPrefsView {
    pub notify_orders_billing: bool,
    pub notify_module_updates: bool,
    pub notify_messages: bool,
    pub notify_announcements: bool,
    pub notify_sales: bool,
    pub quiet_hours_enabled: bool,
    pub quiet_start_hour: i16,
    pub quiet_end_hour: i16,
    pub timezone_offset_min: i16,
}

#[derive(Template)]
#[template(path = "offline.html")]
pub struct OfflineTemplate {
    pub lang: String,
}

#[derive(Template)]
#[template(path = "notifications_bell_panel.html")]
pub struct BellPanelTemplate {
    pub items: Vec<NotifyInboxItemRow>,
    pub unread_count: i64,
    pub has_push_device: bool,
    pub push_enabled_globally: bool,
}

#[derive(Template)]
#[template(path = "customer_notifications.html")]
pub struct CustomerNotificationsTemplate {
    pub hidden_types: Vec<String>,
    pub lang: String,
    pub is_seller: bool,
    pub notice: String,
    pub push_enabled_globally: bool,
    pub push_keys_ready: bool,
    pub vapid_public_key: String,
    pub pwa_install_enabled: bool,
    pub prefs: NotifyPrefsView,
    pub devices: Vec<PushDeviceRow>,
    pub items: Vec<NotifyInboxItemRow>,
    pub unread_count: i64,
    pub newsletter: crate::newsletter::NewsletterAccountView,
}

#[derive(Debug, Clone)]
pub struct AdminAnnouncementRow {
    pub id: String,
    pub code: String,
    pub title: String,
    pub body: String,
    pub cta_label: String,
    pub cta_href: String,
    pub severity: String,
    pub audience: String,
    pub audience_label: String,
    pub channels_label: String,
    pub active: bool,
    pub starts_at: String,
    pub ends_at: String,
    pub impressions_count: i64,
    pub dismissals_count: i64,
    pub clicks_count: i64,
    pub inbox_sent_at: String,
    pub push_sent_at: String,
}

#[derive(Debug, Clone)]
pub struct AdminPushStats {
    pub active_devices: i64,
    pub ios_pwa_devices: i64,
    pub android_devices: i64,
    pub desktop_devices: i64,
    pub sent_24h: i64,
    pub failed_24h: i64,
    pub queued_now: i64,
}

#[derive(Template)]
#[template(path = "admin_announcements.html")]
pub struct AdminAnnouncementsTemplate {
    pub disabled_types: Vec<String>,
    pub lang: String,
    pub route: String,
    pub is_owner: bool,
    pub notice: String,
    pub error: String,
    pub pwa_install_prompt: bool,
    pub web_push_enabled: bool,
    pub vapid_subject: String,
    pub vapid_public_key: String,
    pub vapid_ready: bool,
    pub env_override_active: bool,
    pub daily_broadcast_limit: i16,
    pub default_quiet_start: i16,
    pub default_quiet_end: i16,
    pub stats: AdminPushStats,
    pub announcements: Vec<AdminAnnouncementRow>,
}

impl AdminAnnouncementsTemplate {
 pub fn disabled(&self, name:&str)->bool { self.disabled_types.iter().any(|x|x==name) }
}
impl CustomerNotificationsTemplate {
 pub fn available(&self,name:&str)->bool { !self.hidden_types.iter().any(|x|x==name) }
}
