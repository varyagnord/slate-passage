use askama::Template;
use crate::filters;

#[derive(Debug, Clone)]
pub struct B2bInvoiceRow {
    pub id: String,
    pub invoice_number: String,
    pub company_name: String,
    pub inn: String,
    pub kpp: String,
    pub amount_rub: String,
    pub vat_label: String,
    pub status: String,
    pub status_label: String,
    pub upd_status: String,
    pub upd_label: String,
    pub payment_purpose: String,
    pub bank_source: String,
    pub due_at: String,
    pub paid_at: String,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct BundleCardView {
    pub id: String,
    pub slug: String,
    pub title: String,
    pub summary: String,
    pub discount_percent: i16,
    pub items: Vec<BundleItemView>,
    pub raw_total_rub: String,
    pub final_total_rub: String,
    pub savings_rub: String,
}

#[derive(Debug, Clone)]
pub struct BundleItemView {
    pub module_id: String,
    pub slug: String,
    pub title: String,
    pub price_rub: String,
}

#[derive(Debug, Clone)]
pub struct PromoCodeRow {
    pub id: String,
    pub code: String,
    pub scope_label: String,
    pub discount_percent: i16,
    pub used_count: i32,
    pub max_uses_label: String,
    pub expires_at: String,
    pub enabled: bool,
    pub note: String,
}

#[derive(Debug, Clone)]
pub struct PartnerLedgerRow {
    pub entry_kind: String,
    pub amount_rub: String,
    pub status: String,
    pub note: String,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct SupportTicketRow {
    pub id: String,
    pub ticket_number: String,
    pub subject: String,
    pub category_label: String,
    pub status: String,
    pub status_label: String,
    pub priority: String,
    pub module_title: String,
    pub cms_context: String,
    pub sla_due_at: String,
    pub is_overdue: bool,
    pub last_message_at: String,
}

#[derive(Debug, Clone)]
pub struct SupportMessageRow {
    pub author_role: String,
    pub author_role_label: String,
    pub body: String,
    pub is_internal: bool,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct ReleaseAlertRow {
    pub id: String,
    pub release_id: String,
    pub module_slug: String,
    pub module_title: String,
    pub version: String,
    pub release_kind: String,
    pub release_kind_label: String,
    pub changelog_md: String,
    pub php_compat: String,
    pub ocmod_check_status: String,
    pub is_read: bool,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct SellerReleaseRow {
    pub id: String,
    pub module_id: String,
    pub module_title: String,
    pub version: String,
    pub release_kind: String,
    pub release_kind_label: String,
    pub ocmod_check_status: String,
    pub php_compat: String,
    pub notified_at: String,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct AuditEventRow {
    pub id: String,
    pub actor_label: String,
    pub area: String,
    pub action: String,
    pub target_type: String,
    pub target_id: String,
    pub summary: String,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct OpsAlertRow {
    pub alert_key: String,
    pub severity: String,
    pub title: String,
    pub detail: String,
    pub last_notified_at: String,
    pub is_active: bool,
}

#[derive(Debug, Clone)]
pub struct BackupRestoreRow {
    pub backup_ref: String,
    pub status: String,
    pub duration_ms: i32,
    pub tables_verified: i32,
    pub rows_sample: i64,
    pub error_detail: String,
    pub checked_at: String,
}

#[derive(Debug, Clone)]
pub struct SimpleOption {
    pub id: String,
    pub label: String,
}

#[derive(Template)]
#[template(path = "public_status.html")]
pub struct PublicStatusTemplate {
    pub lang: String,
    pub overall: String,
    pub db_ok: bool,
    pub read_only_mode: bool,
    pub db_latency_ms: u64,
    pub last_backup_status: String,
    pub last_backup_at: String,
    pub last_restore_status: String,
    pub last_restore_at: String,
}

#[derive(Template)]
#[template(path = "bundles_index.html")]
pub struct BundlesIndexTemplate {
    pub lang: String,
    pub bundles: Vec<BundleCardView>,
}

#[derive(Template)]
#[template(path = "account_b2b_invoices.html")]
pub struct AccountB2bInvoicesTemplate {
    pub lang: String,
    pub invoices: Vec<B2bInvoiceRow>,
    pub flash: String,
    pub error_msg: String,
}

#[derive(Template)]
#[template(path = "account_tickets.html")]
pub struct AccountTicketsTemplate {
    pub lang: String,
    pub tickets: Vec<SupportTicketRow>,
    pub orders: Vec<SimpleOption>,
    pub stores: Vec<SimpleOption>,
    pub flash: String,
}

#[derive(Template)]
#[template(path = "ticket_thread.html")]
pub struct TicketThreadTemplate {
    pub lang: String,
    pub viewer_role: String, // "buyer" | "seller" | "staff"
    pub back_url: String,
    pub reply_url: String,
    pub ticket: SupportTicketRow,
    pub messages: Vec<SupportMessageRow>,
    pub flash: String,
}

#[derive(Template)]
#[template(path = "account_updates.html")]
pub struct AccountUpdatesTemplate {
    pub lang: String,
    pub alerts: Vec<ReleaseAlertRow>,
}

#[derive(Template)]
#[template(path = "seller_partner.html")]
pub struct SellerPartnerTemplate {
    pub lang: String,
    pub has_profile: bool,
    pub referral_code: String,
    pub referral_url: String,
    pub tier: String,
    pub commission_pct: String,
    pub client_discount_pct: String,
    pub balance_rub: String,
    pub total_earned_rub: String,
    pub total_referrals: i32,
    pub ledger: Vec<PartnerLedgerRow>,
    pub flash: String,
}

#[derive(Template)]
#[template(path = "seller_promos.html")]
pub struct SellerPromosTemplate {
    pub lang: String,
    pub modules: Vec<SimpleOption>,
    pub promos: Vec<PromoCodeRow>,
    pub flash: String,
}

#[derive(Template)]
#[template(path = "seller_tickets.html")]
pub struct SellerTicketsTemplate {
    pub lang: String,
    pub avg_response_label: String,
    pub tickets: Vec<SupportTicketRow>,
    pub overdue_count: i64,
}

#[derive(Template)]
#[template(path = "seller_releases.html")]
pub struct SellerReleasesTemplate {
    pub lang: String,
    pub releases: Vec<SellerReleaseRow>,
    pub flash: String,
}

#[derive(Template)]
#[template(path = "admin_ops.html")]
pub struct AdminOpsTemplate {
    pub lang: String,
    pub overall: String,
    pub db_ok: bool,
    pub db_latency_ms: u64,
    pub read_only_mode: bool,
    pub kkt_stuck_count: i64,
    pub failed_autopublish_7d: i64,
    pub failed_newsletter_7d: i64,
    pub overdue_tickets_count: i64,
    pub pending_b2b_invoices: i64,
    pub last_backup_status: String,
    pub last_backup_at: String,
    pub last_restore_status: String,
    pub last_restore_at: String,
    pub alerts: Vec<OpsAlertRow>,
    pub restore_checks: Vec<BackupRestoreRow>,
    pub flash: String,
}

#[derive(Template)]
#[template(path = "admin_b2b.html")]
pub struct AdminB2bTemplate {
    pub lang: String,
    pub invoices: Vec<B2bInvoiceRow>,
    pub query: String,
    pub flash: String,
}

#[derive(Template)]
#[template(path = "admin_promos.html")]
pub struct AdminPromosTemplate {
    pub lang: String,
    pub promos: Vec<PromoCodeRow>,
    pub bundles: Vec<BundleCardView>,
    pub categories: Vec<SimpleOption>,
    pub modules: Vec<SimpleOption>,
    pub flash: String,
}

#[derive(Template)]
#[template(path = "admin_tickets.html")]
pub struct AdminTicketsTemplate {
    pub lang: String,
    pub tickets: Vec<SupportTicketRow>,
    pub overdue_count: i64,
    pub query: String,
    pub flash: String,
}

#[derive(Template)]
#[template(path = "admin_audit.html")]
pub struct AdminAuditTemplate {
    pub lang: String,
    pub area_filter: String,
    pub events: Vec<AuditEventRow>,
}

pub struct LabReview {
    pub evidence_tier_label:String, pub network_isolation_label:String, pub outbound_warning:String,
    pub id:String,
    pub module_id:String,
    pub title:String,
    pub version:String,
    pub previous:String,
    pub phase:String,
    pub status:String,
    pub runs:Vec<String>,
    pub screens:Vec<String>,
    pub draft:String,
    pub pages:Vec<(String,String,String)>,
    pub updated:String,
    pub summary:String,
}
#[derive(Template)]
#[template(path="seller_lab.html")]
pub struct SellerLabTemplate {
    pub lang:String,
    pub reviews:Vec<LabReview>,
}
