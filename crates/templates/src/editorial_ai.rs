use askama::Template;
use crate::filters;

pub struct EditorialDraftRowView {
    pub id: String,
    pub nomination_kind: String,
    pub nomination_label: &'static str,
    pub period_key: String,
    pub status: String,
    pub status_label: &'static str,
    pub draft_version: i32,
    pub title: String,
    pub lead: String,
    pub fact_check_passed: bool,
    pub decided_via: String,
    pub created_at: String,
    pub scheduled_for: String,
}

#[derive(Template)]
#[template(path = "admin_editorial.html")]
pub struct AdminEditorialTemplate {
    pub lang: String,
    pub notice: String,
    pub drafts: Vec<EditorialDraftRowView>,
}

#[derive(Template)]
#[template(path = "admin_editorial.html", block = "draft_list")]
pub struct AdminEditorialDraftListPartial {
    pub drafts: Vec<EditorialDraftRowView>,
}
