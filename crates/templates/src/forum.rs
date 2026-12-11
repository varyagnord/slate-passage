use crate::filters;
use askama::Template;

pub struct Category {
    pub slug: String,
    pub title: String,
    pub description: String,
    pub count: i64,
}
pub struct Summary {
    pub path: String,
    pub title: String,
    pub category: String,
    pub author: String,
    pub date: String,
    pub replies: i32,
    pub solved: bool,
    pub pinned: bool,
}
#[derive(Template)]
#[template(path = "forum.html")]
pub struct Listing {
    pub lang: String,
    pub category: String,
    pub title: String,
    pub description: String,
    pub categories: Vec<Category>,
    pub topics: Vec<Summary>,
    pub query: String,
    pub previous: String,
    pub next: String,
}

#[derive(Template)]
#[template(path = "forum_new.html")]
pub struct Compose {
    pub lang: String,
    pub categories: Vec<Category>,
    pub selected: String,
    pub modules: Vec<(String, String)>,
    pub nonce: String,
}

pub struct Reply {
    pub id: String,
    pub author: String,
    pub html: String,
    pub date: String,
    pub solution: bool,
}
pub struct Thread {
    pub snippet: String,
    pub category: String,
    pub category_name: String,
    pub title: String,
    pub html: String,
    pub author: String,
    pub date: String,
    pub path: String,
    pub locked: bool,
    pub signed_in: bool,
    pub owner: bool,
    pub module: String,
    pub module_name: String,
    pub docs: String,
    pub solution: String,
    pub replies: Vec<Reply>,
    pub count: i32,
    pub nonce: String,
    pub page: i64,
    pub pages: i64,
}
#[derive(Template)]
#[template(path = "forum_topic.html")]
pub struct Topic {
    pub lang: String,
    pub t: Thread,
}
#[derive(Template)]
#[template(path = "forum_discussion.html")]
pub struct Discussion {
    pub lang: String,
    pub t: Thread,
}

#[derive(Template)]
#[template(path = "admin_forum.html")]
pub struct Moderation {
    pub platform_admin: bool,
    pub lang: String,
    pub categories: Vec<(String, String, String, i32)>,
    pub topics: Vec<(String, String, String, bool, bool, bool)>,
    pub posts: Vec<(String, String, String, bool, bool)>,
    pub reports: Vec<(String, String, String, String)>,
    pub log: Vec<(String, String, String)>,
    pub selected: String,
    pub page: i64,
    pub more: bool,
}
