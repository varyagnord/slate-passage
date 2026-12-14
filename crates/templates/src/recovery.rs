use crate::filters;
use askama::Template;

#[derive(Clone, Default)]
pub struct Link {
    pub url: String,
    pub label: String,
}

#[derive(Template)]
#[template(path = "recovery.html")]
pub struct Recovery<'a> {
    pub code:String,
    pub support_label:&'a str,
    pub lang: &'a str,
    pub fragment: bool,
    pub status: u16,
    pub bureau: &'a str,
    pub title: &'a str,
    pub message: &'a str,
    pub primary: Link,
    pub search: String,
    pub context: &'a str, pub market: &'a str,pub prefix:String,pub docs_index:String,
    pub search_label: &'a str,
    pub links: Vec<Link>,
    pub art: &'a str,
}

#[derive(Clone)]
pub struct Alternative {pub url:String,pub name:String,pub reason:String,pub common:String,pub difference:String,pub old:String,pub new:String,pub source_url:String,pub target_url:String}
#[derive(Template)]
#[template(path = "archive.html")]
pub struct Archive {
    pub lang: String,
    pub title: String,
    pub summary: String,
    pub version: String,
    pub builds: Vec<String>,
    pub docs: Option<String>,
    pub order: Option<String>,
    pub guest: bool,
    pub alternatives: Vec<Alternative>,
    pub downloads: Vec<crate::DownloadView>,
}

#[derive(Template)]
#[template(path = "alternatives.html")]
pub struct Editor {
    pub relations:Vec<(String,String,String,String,bool)>,
    pub lang: String,
    pub admin: bool,
    pub needs_review: bool,
    pub automatic:bool,pub pending:Vec<(String,String,String,String,String)>,
    pub title: String,
    pub action: String,
    pub modules: Vec<(String, String)>,
    pub task: String,
    pub integration: String,
    pub rules: Vec<(String, String, String)>,
    pub proposal: String,
    pub preview: Vec<Alternative>,
}
