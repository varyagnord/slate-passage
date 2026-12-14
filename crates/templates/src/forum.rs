use crate::filters;
use askama::Template;

#[derive(Clone)]
pub struct Category {
    pub slug: String,
    pub title: String,
    pub description: String,
    pub count: i64,
    pub solved: i64,
    pub unanswered: i64,
}

#[derive(Clone)]
pub struct LeaderboardHelper {
    pub name: String,
    pub photo: String,
    pub initial: String,
    pub solutions: i64,
    pub helpful_votes: i64,
    pub role: String,
}

#[derive(Clone)]
pub struct SidebarTopic {
    pub path: String,
    pub title: String,
    pub date: String,
    pub oc_build: String,
}

#[derive(Clone)]
pub struct RelatedTopic {
    pub path: String,
    pub title: String,
    pub solved: bool,
    pub replies: i32,
    pub votes: i32,
    pub oc_build: String,
}

#[derive(Clone)]
pub struct Summary {
    pub path: String,
    pub title: String,
    pub snippet: String,
    pub category: String,
    pub category_slug: String,
    pub author: String,
    pub photo: String,
    pub author_initial: String,
    pub author_role: String,
    pub date: String,
    pub last_author: String,
    pub replies: i32,
    pub votes: i32,
    pub views: i32,
    pub solved: bool,
    pub pinned: bool,
    pub oc_build: String,
    pub php_version: String,
    pub theme_name: String,
    pub module_name: String,
    pub module_slug: String,
}

#[derive(Template)]
#[template(path = "forum.html", blocks=["panel"])]
pub struct Listing {
    pub lang: String,
    pub category: String,
    pub title: String,
    pub description: String,
    pub filter: String,
    pub build: String,
    pub categories: Vec<Category>,
    pub topics: Vec<Summary>,
    pub leaderboard: Vec<LeaderboardHelper>,
    pub unanswered_sidebar: Vec<SidebarTopic>,
    pub all_topics: i64,
    pub total_topics: i64,
    pub solved_topics: i64,
    pub unanswered_topics: i64,
    pub query: String,
    pub previous: String,
    pub next: String,
    pub noindex: bool,
}

#[derive(Template)]
#[template(path = "forum_feed.html")]
pub struct ListingFeed {
    pub topics: Vec<Summary>,
    pub filter: String,
    pub build: String,
    pub query: String,
    pub previous: String,
    pub next: String,
}

pub struct SuggestItem {
    pub kind: String,
    pub title: String,
    pub url: String,
    pub meta: String,
    pub solved: bool,
}

#[derive(Template)]
#[template(path = "forum_suggest.html")]
pub struct SuggestResults {
    pub items: Vec<SuggestItem>,
    pub query: String,
}

#[derive(Template)]
#[template(path = "forum_new.html")]
pub struct Compose {
    pub lang: String,
    pub categories: Vec<Category>,
    pub selected: String,
    pub selected_module: String,
    pub modules: Vec<(String, String)>,
    pub nonce: String,
}

pub struct Reply {
    pub id: String,
    pub author: String,
    pub photo: String,
    pub author_initial: String,
    pub author_role: String,
    pub html: String,
    pub date: String,
    pub edited_date: String,
    pub solution: bool,
    pub is_ai_helper: bool,
    pub votes: i32,
    pub voted: bool,
    pub can_edit: bool,
    pub reply_to_post_id: String,
    pub quoted_excerpt: String,
    pub quoted_author: String,
}

pub struct Thread {
    pub id: String,
    pub slug: String,
    pub snippet: String,
    pub category: String,
    pub category_name: String,
    pub title: String,
    pub html: String,
    pub author: String,
    pub photo: String,
    pub author_initial: String,
    pub author_role: String,
    pub date: String,
    pub path: String,
    pub locked: bool,
    pub signed_in: bool,
    pub owner: bool,
    pub module: String,
    pub module_name: String,
    pub module_version: String,
    pub docs: String,
    pub oc_build: String,
    pub php_version: String,
    pub theme_name: String,
    pub votes: i32,
    pub voted: bool,
    pub views: i32,
    pub subscribed: bool,
    pub solution: String,
    pub solution_author: String,
    pub solution_excerpt: String,
    pub replies: Vec<Reply>,
    pub related: Vec<RelatedTopic>,
    pub count: i32,
    pub nonce: String,
    pub page: i64,
    pub pages: i64,
    pub qa_json: String,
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
#[template(path = "forum_reply_partials.html")]
pub struct TopicPartials {
    pub lang: String,
    pub t: Thread,
}

#[derive(Template)]
#[template(path = "forum_vote_btn.html")]
pub struct VoteFragment {
    pub action: String,
    pub post_id: String,
    pub votes: i32,
    pub voted: bool,
    pub signed_in: bool,
    pub label: String,
}

#[derive(Template)]
#[template(path = "forum_subscribe_btn.html")]
pub struct SubscribeFragment {
    pub action: String,
    pub subscribed: bool,
    pub signed_in: bool,
}

pub struct AiConfigView {
    pub first_line_enabled: bool,
    pub first_line_auto_publish: bool,
    pub first_line_delay_minutes: i32,
    pub ai_helper_name: String,
    pub seed_guides_enabled: bool,
    pub seed_guides_auto_publish: bool,
    pub duplicate_linker_enabled: bool,
    pub telegram_digest_enabled: bool,
    pub spam_triage_enabled: bool,
    pub store_audit_enabled: bool,
    pub task_exchange_enabled: bool,
    pub max_ai_replies_per_day: i32,
    pub daily_token_budget: i32,
    pub min_confidence: i16,
    pub telegram_digest_channel: String,
}

pub struct AiDraftItem {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub body_markdown: String,
    pub confidence: i16,
    pub created_at: String,
    pub topic_path: String,
}

pub struct AiRunItem {
    pub engine: String,
    pub trigger_source: String,
    pub status: String,
    pub items_processed: i32,
    pub drafts_created: i32,
    pub published_count: i32,
    pub tokens_used: i32,
    pub summary: String,
    pub started_at: String,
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
    pub ai_cfg: AiConfigView,
    pub ai_drafts: Vec<AiDraftItem>,
    pub ai_runs: Vec<AiRunItem>,
    pub ai_tokens_today: i64,
    pub ai_replies_today: i64,
    pub forum_epoch: u64,
    pub notice: String,
}
