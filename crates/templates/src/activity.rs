use crate::{DownloadView, filters};
use askama::Template;

pub struct LibraryItem {
    pub title: String,
    pub slug: String,
    pub cover: String,
    pub version: String,
    pub status: &'static str,
    pub page: bool,
    pub docs: String,
    pub order: String,
    pub files: Vec<DownloadView>,
}
pub struct ModuleRow {
    pub cover:String,
    pub code:String,
    pub id: String,
    pub slug: String,
    pub title: String,
    pub status: String,
    pub free: bool,
    pub downloads: i64,
    pub orders: i64,
    pub qty: i64,
    pub gross: String,
    pub promo_zero_label: String,
    pub direct_ref_url: String,
}
pub struct Day {
    pub date: String,
    pub downloads: i64,
    pub sales: i64,
    pub width: i64,
}
#[derive(Template)]
#[template(path="seller_activity.html",blocks=["report"])]
pub struct Activity {
    pub preset:u16,
    pub admin:bool,
    pub lang: String,
    pub start: String,
    pub end: String,
    pub path: String,
    pub title: String,
    pub id: String,
    pub tracking: String,
    pub historic: i64,
    pub downloads: i64,
    pub orders: i64,
    pub qty: i64,
    pub gross: String,
    pub refunds: String,
    pub net: String,
    pub credit: String,
    pub rows: Vec<ModuleRow>,
    pub days: Vec<Day>,
    pub versions: Vec<(String, String, i64)>,
    pub operations: Vec<(String, String, String, String, String, String, i32)>,
    pub next: String,
    pub prev: String,
    pub launch_summary: String,
    pub launch_program_banner: String,
}
