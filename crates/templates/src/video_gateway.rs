use askama::Template;
use crate::filters;

pub struct VideoGatewaySettingsView {
    pub enabled: bool,
    pub require_verified_author: bool,
    pub require_premoderation: bool,
    pub prefer_author_oauth: bool,
    pub default_provider: String,
    pub max_file_mb: i32,
    pub max_duration_secs: i32,
    pub daily_quota_per_user: i32,
    pub quarantine_default_title: String,
}

pub struct VideoPoolView {
    pub id: String,
    pub provider: String,
    pub provider_label: &'static str,
    pub label: String,
    pub owner_id: i64,
    pub has_token: bool,
    pub max_videos: i32,
    pub current_videos: i32,
    pub utilization_pct: i32,
    pub quarantine_album_id: String,
    pub enabled: bool,
    pub priority: i32,
    pub last_error: String,
}

pub struct VideoPlaylistEdgeView {
    pub id: String,
    pub category_slug: String,
    pub purpose: String,
    pub purpose_label: &'static str,
    pub pool_id: String,
    pub pool_label: String,
    pub playlist_external_id: String,
    pub playlist_title: String,
    pub weight: i32,
}

pub struct VideoJobView {
    pub id: String,
    pub uploader_name: String,
    pub module_id: String,
    pub module_title: String,
    pub ownership_mode: String,
    pub ownership_label: &'static str,
    pub provider: String,
    pub provider_label: &'static str,
    pub title: String,
    pub purpose: String,
    pub purpose_label: &'static str,
    pub status: String,
    pub status_label: &'static str,
    pub progress_pct: i16,
    pub embed_url: String,
    pub public_url: String,
    pub poster_url: String,
    pub file_size_mb: String,
    pub last_error: String,
    pub moderation_note: String,
    pub created_at: String,
}

pub struct AuthorVideoConnectionView {
    pub provider: String,
    pub provider_label: &'static str,
    pub connected: bool,
    pub external_owner_id: String,
    pub display_name: String,
    pub playlist_id: String,
    pub vk_oauth_ready: bool,
}

#[derive(Template)]
#[template(path = "admin_video_gateway.html")]
pub struct AdminVideoGatewayTemplate {
    pub lang: String,
    pub notice: String,
    pub settings: VideoGatewaySettingsView,
    pub pools: Vec<VideoPoolView>,
    pub playlists: Vec<VideoPlaylistEdgeView>,
    pub moderation_queue: Vec<VideoJobView>,
    pub recent_jobs: Vec<VideoJobView>,
    pub categories: Vec<(String, String)>,
}

#[derive(Template)]
#[template(path = "seller_videos.html")]
pub struct SellerVideosTemplate {
    pub lang: String,
    pub notice: String,
    pub gateway_enabled: bool,
    pub max_file_mb: i32,
    pub daily_quota: i32,
    pub used_today: i64,
    pub prefer_author_oauth: bool,
    pub vk_connection: AuthorVideoConnectionView,
    pub modules: Vec<(String, String)>,
    pub jobs: Vec<VideoJobView>,
}

#[derive(Template)]
#[template(path = "admin_video_gateway.html", block = "moderation_queue_block")]
pub struct AdminVideoModerationQueuePartial {
    pub moderation_queue: Vec<VideoJobView>,
}

#[derive(Template)]
#[template(path = "seller_videos.html", block = "video_jobs_list")]
pub struct SellerVideosJobsBlockTemplate {
    pub jobs: Vec<VideoJobView>,
}
