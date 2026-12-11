use crate::filters;
use askama::Template;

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
