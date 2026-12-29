use crate::filters;
use askama::Template;

#[derive(Debug, Clone)]
pub struct OssOriginView {
    pub origin_kind: String,
    pub spdx_license: String,
    pub upstream_provider: String,
    pub upstream_repo_url: String,
    pub upstream_repo_display: String,
    pub upstream_author: String,
    pub upstream_commit_sha: String,
    pub license_file_present: bool,
    pub red_lab_screenshots_count: i16,
    pub following: bool,
    pub can_follow: bool,
}

#[derive(Debug, Clone)]
pub struct AdminOssCuratedRow {
    pub module_id: String,
    pub slug: String,
    pub title: String,
    pub spdx_license: String,
    pub upstream_author: String,
    pub upstream_repo_url: String,
    pub origin_kind: String,
    pub screenshots_count: i16,
}

#[derive(Debug, Clone)]
pub struct AdminOssClaimRow {
    pub id: String,
    pub module_slug: String,
    pub module_title: String,
    pub claim_kind: String,
    pub requester_handle: String,
    pub contact_email: String,
    pub verify_token: String,
    pub note: String,
    pub status: String,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct AdminOssAutopilotDraftRow {
    pub ready: bool,
    pub prepared: bool,
    pub brief: String,
    pub id: String,
    pub title: String,
    pub spdx_license: String,
    pub upstream_author: String,
    pub upstream_repo_url: String,
    pub demand_topic: String,
    pub demand_source_tier: String,
    pub quality_score: i16,
    pub upstream_commit_sha: String,
    pub status: String,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct AdminOssAutopilotRunRow {
    pub run_date: String,
    pub selected_topic: String,
    pub source_tier: String,
    pub outcome: String,
    pub lines: Vec<(String, String)>,
    pub duration_ms: i32,
    pub candidates_scanned: i32,
}

#[derive(Template)]
#[template(path = "admin_oss_curator.html")]
pub struct AdminOssCuratorTemplate {
    pub lang: String,
    pub curated_modules: Vec<AdminOssCuratedRow>,
    pub claims: Vec<AdminOssClaimRow>,
    pub pending_claims_count: usize,
    pub autopilot_enabled: bool,
    pub autopilot_limit: i16,
    pub autopilot_min_score: i16,
    pub autopilot_run_hour_msk: i16,
    pub autopilot_protect_paid: bool,
    pub auto_docs: bool,
    pub copy_prompt: String,
    pub default_copy_prompt: &'static str,
    pub autopilot_wordstat_folder_id: String,
    pub report: OssReportTemplate,
    pub sources: Vec<(String, String, bool, String)>,
    pub github_token: bool,
    pub wordstat_key: bool,
    pub folder_set: bool,

    pub flash: String,
}

#[derive(Template)]
#[template(path = "partials/oss_audit_result.html")]
pub struct OssAuditResultPartialTemplate {
    pub ok: bool,
    pub heading: String,
    pub detail: String,
    pub blockers: Vec<String>,
}

#[derive(Template)]
#[template(path = "partials/oss_draft_action.html")]
pub struct OssDraftActionPartialTemplate {
    pub id: String,
    pub title: String,
    pub status: String,
    pub status_note: String,
}

#[derive(Template)]
#[template(path = "partials/oss_claim_action.html")]
pub struct OssClaimActionPartialTemplate {
    pub id: String,
    pub module_title: String,
    pub status: String,
    pub pending_count: i64,
}

#[derive(Template)]
#[template(path = "partials/oss_report.html")]
pub struct OssReportTemplate {
    pub excluded: OssExcludedTemplate,
    pub notice: String,
    pub autopilot_drafts: Vec<AdminOssAutopilotDraftRow>,
    pub autopilot_runs: Vec<AdminOssAutopilotRunRow>,
}

#[derive(Template)]
#[template(path = "partials/oss_excluded.html")]
pub struct OssExcludedTemplate {
    pub rows: Vec<OssExcluded>,
    pub previous: i64,
    pub next: i64,
}
pub struct OssExcluded {
    pub title: String,
    pub url: String,
    pub category: String,
    pub brief: String,
    pub license: String,
    pub reason: String,
    pub manual: bool,
}
