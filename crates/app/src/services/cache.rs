use std::{
    any::Any,
    collections::{BTreeMap, HashSet, hash_map::DefaultHasher},
    future::Future,
    hash::{Hash, Hasher},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use axum::{
    body::Body,
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header},
    response::Response,
};
use bytes::Bytes;
use moka::future::Cache;
use uuid::Uuid;

use crate::error::AppError;

const MAX_CACHED_PAGE_BYTES: usize = 2 * 1024 * 1024; // 2 MiB safety cap per HTML/XML page
const MAX_INFLIGHT_REVALIDATIONS: usize = 2048; // Hard cap preventing unbounded SWR HashSet growth
const REVALIDATE_SHARDS: usize = 16; // Striped locks eliminate contention on concurrent stale hits
const CACHE_EPOCH_CHANNEL: &str = "miro_cache_epochs";
const DEFAULT_PAGE_BUDGET_MB: u64 = 96; // Tuned for 4 GB RAM VPS (L2 Guest Pre-Compressed Pages)
const DEFAULT_DATA_BUDGET_MB: u64 = 32; // Tuned for 4 GB RAM VPS (L1 Data & Fragments)
const DEFAULT_SOFT_TTL_SECS: u64 = 60;
const DEFAULT_HARD_TTL_SECS: u64 = 300;
const DEFAULT_DATA_TTL_SECS: u64 = 180;
const DEFAULT_SEARCH_TTL_SECS: u64 = 45;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Encoding {
    Identity,
    Gzip,
    Brotli,
    Zstd,
}

impl Encoding {
    pub fn negotiate(headers: &HeaderMap) -> Self {
        let Some(raw) = headers.get(header::ACCEPT_ENCODING).and_then(|v| v.to_str().ok()) else {
            return Self::Identity;
        };
        let mut zstd = false;
        let mut br = false;
        let mut gzip = false;
        for part in raw.split(',') {
            let mut pieces = part.split(';');
            let token = pieces.next().unwrap_or_default().trim().to_ascii_lowercase();
            let zero_q = pieces.any(|param| {
                let p = param.trim().to_ascii_lowercase();
                p == "q=0" || p == "q=0.0" || p == "q=0.00" || p == "q=0.000"
            });
            if zero_q {
                continue;
            }
            match token.as_str() {
                "zstd" => zstd = true,
                "br" => br = true,
                "gzip" => gzip = true,
                _ => {}
            }
        }
        if zstd {
            Self::Zstd
        } else if br {
            Self::Brotli
        } else if gzip {
            Self::Gzip
        } else {
            Self::Identity
        }
    }

    pub fn header_value(self) -> &'static str {
        match self {
            Self::Identity => "identity",
            Self::Gzip => "gzip",
            Self::Brotli => "br",
            Self::Zstd => "zstd",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum PageScope {
    Home,
    Catalog,
    Module,
    Authors,
    Content,
    Forum,
    Exchange,
    Sitemap,
    Docs,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct PageKey {
    pub on_docs: bool,
    pub path: Arc<str>,
    pub query: Arc<str>,
    pub lang: Arc<str>,
    pub hx_request: bool,
    pub encoding: Encoding,
    pub epoch: u64,
}

impl PageKey {
    fn weight(&self) -> u32 {
        (64 + self.path.len() + self.query.len() + self.lang.len())
            .min(u32::MAX as usize) as u32
    }

    fn shard(&self) -> usize {
        let mut h = DefaultHasher::new();
        self.hash(&mut h);
        (h.finish() as usize) % REVALIDATE_SHARDS
    }
}

#[derive(Clone)]
pub struct CachedPage {
    pub status: StatusCode,
    pub content_type: HeaderValue,
    pub content_encoding: Option<HeaderValue>,
    pub vary: HeaderValue,
    pub etag: HeaderValue,
    pub cache_control: Option<HeaderValue>,
    pub referrer_policy: Option<HeaderValue>,
    pub x_robots_tag: Option<HeaderValue>,
    pub link: Option<HeaderValue>,
    pub speculation_rules: Option<HeaderValue>,
    pub body: Bytes,
    pub fetched_at: Instant,
}

impl CachedPage {
    pub fn from_parts(
        status: StatusCode,
        headers: &HeaderMap,
        body: Bytes,
    ) -> Self {
        let content_type = headers
            .get(header::CONTENT_TYPE)
            .cloned()
            .unwrap_or_else(|| HeaderValue::from_static("text/html; charset=utf-8"));
        let content_encoding = headers.get(header::CONTENT_ENCODING).cloned();
        let vary = match headers.get(header::VARY).and_then(|v| v.to_str().ok()) {
            Some(existing) if existing.to_ascii_lowercase().contains("hx-request") => {
                headers.get(header::VARY).cloned().unwrap_or_else(|| {
                    HeaderValue::from_static("Accept-Encoding, HX-Request")
                })
            }
            Some(existing) if !existing.trim().is_empty() => {
                HeaderValue::from_str(&format!("{existing}, HX-Request"))
                    .unwrap_or_else(|_| HeaderValue::from_static("Accept-Encoding, HX-Request"))
            }
            _ => HeaderValue::from_static("Accept-Encoding, HX-Request"),
        };
        let etag = headers.get(header::ETAG).cloned().unwrap_or_else(|| {
            HeaderValue::from_str(&crate::delivery::compute_weak_etag(&body))
                .unwrap_or_else(|_| HeaderValue::from_static("W/\"0\""))
        });
        let cache_control = headers.get(header::CACHE_CONTROL).cloned();
        let referrer_policy = headers.get(header::REFERRER_POLICY).cloned();
        let x_robots_tag = headers.get("x-robots-tag").cloned();
        let link = headers.get(header::LINK).cloned();
        let speculation_rules = headers.get("speculation-rules").cloned();
        Self {
            status,
            content_type,
            content_encoding,
            vary,
            etag,
            cache_control,
            referrer_policy,
            x_robots_tag,
            link,
            speculation_rules,
            body,
            fetched_at: Instant::now(),
        }
    }

    pub fn matches_if_none_match(&self, req_headers: &HeaderMap) -> bool {
        let Ok(target) = self.etag.to_str() else {
            return false;
        };
        crate::delivery::etag_matches_if_none_match(target, req_headers)
    }

    pub fn into_response(&self, head_only: bool, req_headers: &HeaderMap, cache_state: &'static str) -> Response {
        let not_modified = self.matches_if_none_match(req_headers);
        let status = if not_modified {
            StatusCode::NOT_MODIFIED
        } else {
            self.status
        };
        let body = if head_only || not_modified {
            Body::empty()
        } else {
            Body::from(self.body.clone())
        };
        let mut response = Response::new(body);
        *response.status_mut() = status;
        let headers = response.headers_mut();
        headers.insert(header::CONTENT_TYPE, self.content_type.clone());
        if let Some(enc) = &self.content_encoding {
            headers.insert(header::CONTENT_ENCODING, enc.clone());
        }
        if head_only && !not_modified {
            if let Ok(len) = HeaderValue::from_str(&self.body.len().to_string()) {
                headers.insert(header::CONTENT_LENGTH, len);
            }
        }
        headers.insert(header::VARY, self.vary.clone());
        headers.insert(header::ETAG, self.etag.clone());
        if let Some(cc) = &self.cache_control {
            headers.insert(header::CACHE_CONTROL, cc.clone());
        }
        if let Some(rp) = &self.referrer_policy {
            headers.insert(header::REFERRER_POLICY, rp.clone());
        }
        if let Some(robots) = &self.x_robots_tag {
            headers.insert(HeaderName::from_static("x-robots-tag"), robots.clone());
        }
        if let Some(link) = &self.link {
            headers.insert(header::LINK, link.clone());
        }
        if let Some(rules) = &self.speculation_rules {
            headers.insert(HeaderName::from_static("speculation-rules"), rules.clone());
        }
        let state_label = if not_modified { "HIT-304" } else { cache_state };
        headers.insert(HeaderName::from_static("x-miro-cache"), HeaderValue::from_static(state_label));
        response
    }
}

#[derive(Clone)]
struct DataEntry {
    value: Arc<dyn Any + Send + Sync>,
    weight: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UserUnreadCounters {
    pub dm_unread: i64,
    pub forum_unread: i64,
    pub exchange_active: i64,
    pub inbox_unread: i64,
}

impl UserUnreadCounters {
    pub fn total(self) -> i64 {
        self.dm_unread + self.forum_unread + self.exchange_active + self.inbox_unread
    }
}

#[derive(Clone, Debug)]
pub struct CacheSnapshot {
    pub page_hits: u64,
    pub page_stale_hits: u64,
    pub page_misses: u64,
    pub page_evictions: u64,
    pub page_entries: u64,
    pub page_used_bytes: u64,
    pub page_budget_bytes: u64,
    pub data_hits: u64,
    pub data_misses: u64,
    pub data_evictions: u64,
    pub data_entries: u64,
    pub data_used_bytes: u64,
    pub data_budget_bytes: u64,
    pub search_hits: u64,
    pub search_misses: u64,
    pub search_evictions: u64,
    pub search_entries: u64,
    pub user_counters_hits: u64,
    pub user_counters_misses: u64,
    pub user_counters_evictions: u64,
    pub user_counters_entries: u64,
    pub revalidating_inflight: usize,
    pub catalog_epoch: u64,
    pub reviews_epoch: u64,
    pub layout_epoch: u64,
    pub locale_epoch: u64,
    pub content_epoch: u64,
    pub forum_epoch: u64,
    pub exchange_epoch: u64,
    pub ai_growth_epoch: u64,
    pub autopublish_epoch: u64,
    pub video_gateway_epoch: u64,
    pub editorial_epoch: u64,
    pub newsletter_epoch: u64,
    pub ops_epoch: u64,
    pub licensing_epoch: u64,
    pub manual_epoch: u64,
    pub license_cache_entries: u64,
    pub soft_ttl_secs: u64,
    pub hard_ttl_secs: u64,
}

impl CacheSnapshot {
    pub fn total_hits(&self) -> u64 {
        self.page_hits + self.data_hits + self.search_hits
    }

    pub fn total_misses(&self) -> u64 {
        self.page_misses + self.data_misses + self.search_misses
    }

    pub fn hit_rate_percent(&self) -> f64 {
        let hits = self.total_hits();
        let total = hits + self.total_misses();
        if total == 0 {
            0.0
        } else {
            (hits as f64) * 100.0 / (total as f64)
        }
    }

    pub fn page_hit_rate_percent(&self) -> f64 {
        let total = self.page_hits + self.page_misses;
        if total == 0 {
            0.0
        } else {
            (self.page_hits as f64) * 100.0 / (total as f64)
        }
    }

    pub fn data_hit_rate_percent(&self) -> f64 {
        let total = self.data_hits + self.data_misses;
        if total == 0 {
            0.0
        } else {
            (self.data_hits as f64) * 100.0 / (total as f64)
        }
    }
}

pub struct SiteCache {
    pages: Cache<PageKey, Arc<CachedPage>>,
    data: Cache<String, DataEntry>,
    search: Cache<String, Bytes>,
    user_counters: Cache<Uuid, UserUnreadCounters>,
    admin_nav_counts: Cache<Uuid, Bytes>,
    license_verify: Cache<String, Bytes>,
    license_negative: Cache<String, ()>,
    callback_dedupe: Cache<String, ()>,
    newsletter_throttle: Cache<String, ()>,
    revalidating: [Mutex<HashSet<PageKey>>; REVALIDATE_SHARDS],
    revalidating_count: AtomicUsize,
    page_budget_bytes: u64,
    data_budget_bytes: u64,
    soft_ttl: Duration,
    hard_ttl: Duration,
    // Versioned O(1) invalidation epochs (lock-free, zero race condition).
    catalog_epoch: AtomicU64,
    reviews_epoch: AtomicU64,
    layout_epoch: AtomicU64,
    locale_epoch: AtomicU64,
    content_epoch: AtomicU64,
    forum_epoch: AtomicU64,
    ai_growth_epoch: AtomicU64,
    exchange_epoch: AtomicU64,
    autopublish_epoch: AtomicU64,
    video_gateway_epoch: AtomicU64,
    editorial_epoch: AtomicU64,
    newsletter_epoch: AtomicU64,
    ops_epoch: AtomicU64,
    read_only_maintenance: std::sync::atomic::AtomicBool,
    licensing_epoch: AtomicU64,
    manual_epoch: AtomicU64,
    // Live telemetry counters surfaced on /admin/health.
    page_hits: AtomicU64,
    page_stale_hits: AtomicU64,
    page_misses: AtomicU64,
    page_evictions: Arc<AtomicU64>,
    data_hits: AtomicU64,
    data_misses: AtomicU64,
    data_evictions: Arc<AtomicU64>,
    search_hits: AtomicU64,
    search_misses: AtomicU64,
    search_evictions: Arc<AtomicU64>,
    user_counters_hits: AtomicU64,
    user_counters_misses: AtomicU64,
    user_counters_evictions: Arc<AtomicU64>,
    epoch_tx: OnceLock<tokio::sync::mpsc::UnboundedSender<&'static str>>,
}

fn cache_instance_id() -> &'static str {
    static INSTANCE_ID: OnceLock<String> = OnceLock::new();
    INSTANCE_ID.get_or_init(|| Uuid::now_v7().simple().to_string())
}

fn env_u64(name: &str, default: u64, min: u64, max: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(|v| v.clamp(min, max))
        .unwrap_or(default)
}

impl Default for SiteCache {
    fn default() -> Self {
        Self::from_env()
    }
}

impl SiteCache {
    pub fn from_env() -> Self {
        let page_mb = env_u64("CACHE_PAGE_BUDGET_MB", DEFAULT_PAGE_BUDGET_MB, 16, 512);
        let data_mb = env_u64("CACHE_DATA_BUDGET_MB", DEFAULT_DATA_BUDGET_MB, 8, 256);
        let soft_secs = env_u64("CACHE_PAGE_SOFT_TTL_SECS", DEFAULT_SOFT_TTL_SECS, 5, 3600);
        let hard_secs = env_u64(
            "CACHE_PAGE_HARD_TTL_SECS",
            DEFAULT_HARD_TTL_SECS,
            soft_secs,
            7200,
        );
        Self::new(
            page_mb * 1024 * 1024,
            data_mb * 1024 * 1024,
            Duration::from_secs(soft_secs),
            Duration::from_secs(hard_secs),
        )
    }

    pub fn new(
        page_budget_bytes: u64,
        data_budget_bytes: u64,
        soft_ttl: Duration,
        hard_ttl: Duration,
    ) -> Self {
        let page_evictions = Arc::new(AtomicU64::new(0));
        let page_ev_cb = page_evictions.clone();
        let pages = Cache::builder()
            .weigher(|k: &PageKey, v: &Arc<CachedPage>| {
                k.weight()
                    .saturating_add(v.body.len().min(u32::MAX as usize) as u32)
                    .saturating_add(256)
            })
            .max_capacity(page_budget_bytes)
            .time_to_live(hard_ttl)
            .time_to_idle(hard_ttl)
            .eviction_listener(move |_k, _v, cause| {
                if matches!(
                    cause,
                    moka::notification::RemovalCause::Size | moka::notification::RemovalCause::Expired
                ) {
                    page_ev_cb.fetch_add(1, Ordering::Relaxed);
                }
            })
            .build();

        let data_evictions = Arc::new(AtomicU64::new(0));
        let data_ev_cb = data_evictions.clone();
        let data = Cache::builder()
            .weigher(|k: &String, v: &DataEntry| {
                (k.len().min(u32::MAX as usize) as u32)
                    .saturating_add(v.weight)
                    .max(1)
            })
            .max_capacity(data_budget_bytes)
            .time_to_live(Duration::from_secs(DEFAULT_DATA_TTL_SECS))
            .time_to_idle(Duration::from_secs(DEFAULT_DATA_TTL_SECS))
            .eviction_listener(move |_k, _v, cause| {
                if matches!(
                    cause,
                    moka::notification::RemovalCause::Size | moka::notification::RemovalCause::Expired
                ) {
                    data_ev_cb.fetch_add(1, Ordering::Relaxed);
                }
            })
            .build();

        let search_evictions = Arc::new(AtomicU64::new(0));
        let search_ev_cb = search_evictions.clone();
        let search_budget = (data_budget_bytes / 4).max(4 * 1024 * 1024);
        let search = Cache::builder()
            .weigher(|k: &String, v: &Bytes| {
                (k.len().min(u32::MAX as usize) as u32)
                    .saturating_add(v.len().min(u32::MAX as usize) as u32)
                    .max(1)
            })
            .max_capacity(search_budget)
            .time_to_live(Duration::from_secs(DEFAULT_SEARCH_TTL_SECS))
            .eviction_listener(move |_k, _v, cause| {
                if matches!(
                    cause,
                    moka::notification::RemovalCause::Size | moka::notification::RemovalCause::Expired
                ) {
                    search_ev_cb.fetch_add(1, Ordering::Relaxed);
                }
            })
            .build();

        let user_counters_evictions = Arc::new(AtomicU64::new(0));
        let uc_ev_cb = user_counters_evictions.clone();
        let user_counters = Cache::builder()
            .max_capacity(10_000)
            .time_to_live(Duration::from_secs(30))
            .time_to_idle(Duration::from_secs(30))
            .eviction_listener(move |_k, _v, cause| {
                if matches!(
                    cause,
                    moka::notification::RemovalCause::Size | moka::notification::RemovalCause::Expired
                ) {
                    uc_ev_cb.fetch_add(1, Ordering::Relaxed);
                }
            })
            .build();

        // L1 Moka cache for /api/v1/license/verify (5-min TTL + 45s negative cache against brute force)
        let admin_nav_counts = Cache::builder()
            .max_capacity(256)
            .time_to_live(Duration::from_secs(10))
            .time_to_idle(Duration::from_secs(10))
            .build();
        let license_verify = Cache::builder().support_invalidation_closures()
            .max_capacity(50_000)
            .time_to_live(Duration::from_secs(300))
            .time_to_idle(Duration::from_secs(180))
            .build();
        let license_negative = Cache::builder().support_invalidation_closures()
            .max_capacity(50_000)
            .time_to_live(Duration::from_secs(45))
            .build();
        let callback_dedupe = Cache::builder()
            .max_capacity(20_000)
            .time_to_live(Duration::from_secs(600))
            .build();
        let newsletter_throttle = Cache::builder()
            .max_capacity(8_192)
            .time_to_live(Duration::from_secs(300))
            .build();

        Self {
            pages,
            data,
            search,
            user_counters,
            admin_nav_counts,
            license_verify,
            license_negative,
            callback_dedupe,
            newsletter_throttle,
            revalidating: std::array::from_fn(|_| Mutex::new(HashSet::new())),
            revalidating_count: AtomicUsize::new(0),
            page_budget_bytes,
            data_budget_bytes,
            soft_ttl,
            hard_ttl,
            catalog_epoch: AtomicU64::new(1),
            reviews_epoch: AtomicU64::new(1),
            layout_epoch: AtomicU64::new(1),
            locale_epoch: AtomicU64::new(1),
            content_epoch: AtomicU64::new(1),
            forum_epoch: AtomicU64::new(1),
            ai_growth_epoch: AtomicU64::new(1),
            exchange_epoch: AtomicU64::new(1),
            autopublish_epoch: AtomicU64::new(1),
            video_gateway_epoch: AtomicU64::new(1),
            editorial_epoch: AtomicU64::new(1),
            newsletter_epoch: AtomicU64::new(1),
            ops_epoch: AtomicU64::new(1),
            read_only_maintenance: std::sync::atomic::AtomicBool::new(false),
            licensing_epoch: AtomicU64::new(1),
            manual_epoch: AtomicU64::new(1),
            page_hits: AtomicU64::new(0),
            page_stale_hits: AtomicU64::new(0),
            page_misses: AtomicU64::new(0),
            page_evictions,
            data_hits: AtomicU64::new(0),
            data_misses: AtomicU64::new(0),
            data_evictions,
            search_hits: AtomicU64::new(0),
            search_misses: AtomicU64::new(0),
            search_evictions,
            user_counters_hits: AtomicU64::new(0),
            user_counters_misses: AtomicU64::new(0),
            user_counters_evictions,
            epoch_tx: OnceLock::new(),
        }
    }

    /// Attaches a 50ms-debounced `pg_notify('miro_cache_epochs', ...)` broadcaster so local epoch
    /// bumps automatically synchronize across horizontally scaled app replicas without hot-path waits.
    pub fn attach_epoch_broadcaster(&self, db: sqlx::PgPool) {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<&'static str>();
        if self.epoch_tx.set(tx).is_err() {
            return;
        }
        tokio::spawn(async move {
            let mut pending: HashSet<&'static str> = HashSet::new();
            while let Some(first) = rx.recv().await {
                pending.insert(first);
                tokio::time::sleep(Duration::from_millis(50)).await;
                while let Ok(more) = rx.try_recv() {
                    pending.insert(more);
                }
                let origin_id = cache_instance_id();
                let payloads: Vec<String> = pending
                    .drain()
                    .map(|scope| format!("{origin_id}:{scope}"))
                    .collect();
                if !payloads.is_empty() {
                    let _ = sqlx::query(
                        "SELECT pg_notify($1, p) FROM UNNEST($2::text[]) AS p",
                    )
                    .bind(CACHE_EPOCH_CHANNEL)
                    .bind(&payloads)
                    .execute(&db)
                    .await;
                }
            }
        });
    }

    #[inline]
    fn broadcast_scope(&self, scope: &'static str) {
        if let Some(tx) = self.epoch_tx.get() {
            let _ = tx.send(scope);
        }
    }

    // ---- O(1) Versioned Epoch Readers & Mutators ----

    pub fn catalog_epoch(&self) -> u64 {
        self.catalog_epoch.load(Ordering::Acquire)
    }

    pub fn reviews_epoch(&self) -> u64 {
        self.reviews_epoch.load(Ordering::Acquire)
    }

    pub fn layout_epoch(&self) -> u64 {
        self.layout_epoch.load(Ordering::Acquire)
    }

    pub fn locale_epoch(&self) -> u64 {
        self.locale_epoch.load(Ordering::Acquire)
    }

    pub fn content_epoch(&self) -> u64 {
        self.content_epoch.load(Ordering::Acquire)
    }

    pub fn forum_epoch(&self) -> u64 {
        self.forum_epoch.load(Ordering::Acquire)
    }

    pub fn ai_growth_epoch(&self) -> u64 {
        self.ai_growth_epoch.load(Ordering::Acquire)
    }

    pub fn exchange_epoch(&self) -> u64 {
        self.exchange_epoch.load(Ordering::Acquire)
    }

    pub fn autopublish_epoch(&self) -> u64 {
        self.autopublish_epoch.load(Ordering::Acquire)
    }

    pub fn video_gateway_epoch(&self) -> u64 {
        self.video_gateway_epoch.load(Ordering::Acquire)
    }

    pub fn editorial_epoch(&self) -> u64 {
        self.editorial_epoch.load(Ordering::Acquire)
    }

    pub fn newsletter_epoch(&self) -> u64 {
        self.newsletter_epoch.load(Ordering::Acquire)
    }

    pub fn licensing_epoch(&self) -> u64 {
        self.licensing_epoch.load(Ordering::Acquire)
    }

    pub fn manual_epoch(&self) -> u64 {
        self.manual_epoch.load(Ordering::Acquire)
    }

    pub fn bump_catalog(&self) {
        self.catalog_epoch.fetch_add(1, Ordering::AcqRel);
        self.broadcast_scope("catalog");
    }

    pub fn bump_reviews(&self) {
        self.reviews_epoch.fetch_add(1, Ordering::AcqRel);
        self.broadcast_scope("reviews");
    }

    pub fn bump_layout(&self) {
        self.layout_epoch.fetch_add(1, Ordering::AcqRel);
        self.broadcast_scope("layout");
    }

    pub fn bump_locale(&self) {
        self.locale_epoch.fetch_add(1, Ordering::AcqRel);
        self.broadcast_scope("locale");
    }

    pub fn bump_content(&self) {
        self.content_epoch.fetch_add(1, Ordering::AcqRel);
        self.broadcast_scope("content");
    }

    pub fn bump_forum(&self) {
        self.forum_epoch.fetch_add(1, Ordering::AcqRel);
        self.broadcast_scope("forum");
    }

    pub fn bump_ai_growth(&self) {
        self.ai_growth_epoch.fetch_add(1, Ordering::AcqRel);
        self.broadcast_scope("ai_growth");
    }

    pub fn bump_exchange(&self) {
        self.exchange_epoch.fetch_add(1, Ordering::AcqRel);
        self.broadcast_scope("exchange");
    }

    pub fn bump_autopublish(&self) {
        self.autopublish_epoch.fetch_add(1, Ordering::AcqRel);
        self.broadcast_scope("autopublish");
    }

    pub fn bump_video_gateway(&self) {
        self.video_gateway_epoch.fetch_add(1, Ordering::AcqRel);
        self.broadcast_scope("video_gateway");
    }

    pub fn bump_editorial(&self) {
        self.editorial_epoch.fetch_add(1, Ordering::AcqRel);
        self.content_epoch.fetch_add(1, Ordering::AcqRel);
        self.broadcast_scope("editorial");
    }

    pub fn bump_licensing(&self) {
        self.licensing_epoch.fetch_add(1, Ordering::AcqRel);
        self.broadcast_scope("licensing");
    }

    /// Looks up a signed license verification payload in Moka L1.
    pub async fn get_license_verify(&self, cache_key: &str) -> Option<Bytes> {
        self.license_verify.get(cache_key).await
    }

    pub async fn store_license_verify(&self, cache_key: String, payload: Bytes) {
        self.license_verify.insert(cache_key, payload).await;
    }

    pub async fn is_license_negatively_cached(&self, cache_key: &str) -> bool {
        self.license_negative.get(cache_key).await.is_some()
    }

    pub async fn mark_license_negative(&self, cache_key: String) {
        self.license_negative.insert(cache_key, ()).await;
    }

    /// Zero-stale revocation: immediately evicts cached verification entries on refund, revoke, or domain transfer.
    pub async fn invalidate_license_prefix(&self, key_hash_prefix: &str) {
        self.licensing_epoch.fetch_add(1, Ordering::AcqRel);
        let prefix = key_hash_prefix.to_owned();
        let _ = self
            .license_verify
            .invalidate_entries_if(move |k, _| k.starts_with(&prefix));
        let neg_prefix = key_hash_prefix.to_owned();
        let _ = self
            .license_negative
            .invalidate_entries_if(move |k, _| k.starts_with(&neg_prefix));
    }

    /// Returns `true` if this webhook callback ID has not been seen in the last 10 minutes (atomic L1 dedupe).
    pub async fn claim_callback_once(&self, provider: &str, callback_id: &str) -> bool {
        let key = format!("{provider}:{callback_id}");
        self.callback_dedupe.entry(key).or_insert(()).await.is_fresh()
    }

    /// Returns `true` if a Double Opt-In confirmation email can be dispatched for this address (5-min Moka L1 cooldown).
    pub async fn allow_newsletter_confirm_send(&self, normalized_email: &str) -> bool {
        self.newsletter_throttle
            .entry(normalized_email.to_owned())
            .or_insert(())
            .await
            .is_fresh()
    }

    pub fn ops_epoch(&self) -> u64 {
        self.ops_epoch.load(Ordering::Relaxed)
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only_maintenance.load(Ordering::Relaxed)
    }

    pub fn set_read_only(&self, enabled: bool) {
        self.read_only_maintenance.store(enabled, Ordering::Relaxed);
        self.ops_epoch.fetch_add(1, Ordering::Relaxed);
        self.broadcast_scope("ops");
    }

    pub fn invalidate_ops(&self) {
        self.ops_epoch.fetch_add(1, Ordering::Relaxed);
        self.broadcast_scope("ops");
    }

    pub fn invalidate_newsletter(&self) {
        self.newsletter_epoch.fetch_add(1, Ordering::AcqRel);
        self.admin_nav_counts.invalidate_all();
        self.broadcast_scope("newsletter");
    }

    pub fn purge_all(&self) {
        self.purge_all_local();
        self.broadcast_scope("all");
    }

    pub fn scope_epoch(&self, scope: PageScope) -> u64 {
        let mut h: u64 = 0xcbf29ce484222325;
        let mix = |acc: &mut u64, val: u64| {
            *acc ^= val;
            *acc = acc.wrapping_mul(0x100000001b3);
        };
        mix(&mut h, self.manual_epoch());
        mix(&mut h, self.layout_epoch());
        mix(&mut h, self.locale_epoch());
        match scope {
            PageScope::Home | PageScope::Authors => {
                mix(&mut h, self.catalog_epoch());
            }
            PageScope::Catalog => {
                mix(&mut h, self.catalog_epoch());
                mix(&mut h, self.ai_growth_epoch());
            }
            PageScope::Module => {
                mix(&mut h, self.catalog_epoch());
                mix(&mut h, self.reviews_epoch());
                mix(&mut h, self.ai_growth_epoch());
                mix(&mut h, self.video_gateway_epoch());
            }
            PageScope::Content => {
                mix(&mut h, self.content_epoch());
            }
            PageScope::Forum => {
                mix(&mut h, self.forum_epoch());
            }
            PageScope::Exchange => {
                mix(&mut h, self.catalog_epoch());
                mix(&mut h, self.forum_epoch());
                mix(&mut h, self.exchange_epoch());
            }
            PageScope::Sitemap => {
                mix(&mut h, self.catalog_epoch());
                mix(&mut h, self.content_epoch());
                mix(&mut h, self.forum_epoch());
                mix(&mut h, self.exchange_epoch());
            }
            PageScope::Docs => {
                mix(&mut h, self.catalog_epoch());
                mix(&mut h, self.content_epoch());
                mix(&mut h, self.ai_growth_epoch());
            }
        }
        h
    }

    // ---- L1 Fragment / Data Cache (Single-Lookup Singleflight via Moka try_get_with) ----

    pub async fn get_or_load<T, F, Fut>(
        &self,
        key: String,
        weight_fn: impl FnOnce(&T) -> u32 + Send,
        load: F,
    ) -> Result<Arc<T>, AppError>
    where
        T: Send + Sync + 'static,
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<T, AppError>> + Send,
    {
        let missed = AtomicBool::new(false);
        let entry = self
            .data
            .try_get_with(key, async {
                missed.store(true, Ordering::Relaxed);
                let value = load().await?;
                let weight = weight_fn(&value).max(64);
                Ok::<DataEntry, AppError>(DataEntry {
                    value: Arc::new(value),
                    weight,
                })
            })
            .await
            .map_err(|arc_err| match Arc::try_unwrap(arc_err) {
                Ok(err) => err,
                Err(shared) => {
                    if matches!(&*shared, AppError::NotFound) {
                        AppError::NotFound
                    } else {
                        AppError::Internal(anyhow::anyhow!("{shared}"))
                    }
                }
            })?;
        if missed.load(Ordering::Relaxed) {
            self.data_misses.fetch_add(1, Ordering::Relaxed);
        } else {
            self.data_hits.fetch_add(1, Ordering::Relaxed);
        }
        Arc::downcast::<T>(entry.value)
            .map_err(|_| AppError::Internal(anyhow::anyhow!("cache type mismatch")))
    }

    // ---- Short-TTL Search Suggestions Cache ----

    pub async fn get_or_load_search<F, Fut>(
        &self,
        key: String,
        load: F,
    ) -> Result<Bytes, AppError>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<Bytes, AppError>> + Send,
    {
        let missed = AtomicBool::new(false);
        let out = self
            .search
            .try_get_with(key, async {
                missed.store(true, Ordering::Relaxed);
                load().await
            })
            .await
            .map_err(|arc_err| match Arc::try_unwrap(arc_err) {
                Ok(err) => err,
                Err(shared) => AppError::Internal(anyhow::anyhow!("{shared}")),
            })?;
        if missed.load(Ordering::Relaxed) {
            self.search_misses.fetch_add(1, Ordering::Relaxed);
        } else {
            self.search_hits.fetch_add(1, Ordering::Relaxed);
        }
        Ok(out)
    }

    // ---- O(1) Isolated Per-User Live Unread Counters (never leaks into Guest L2) ----

    pub async fn get_or_load_user_counters<F, Fut>(
        &self,
        user_id: Uuid,
        load: F,
    ) -> Result<UserUnreadCounters, AppError>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<UserUnreadCounters, AppError>> + Send,
    {
        let missed = AtomicBool::new(false);
        let out = self
            .user_counters
            .try_get_with(user_id, async {
                missed.store(true, Ordering::Relaxed);
                load().await
            })
            .await
            .map_err(|arc_err| match Arc::try_unwrap(arc_err) {
                Ok(err) => err,
                Err(shared) => AppError::Internal(anyhow::anyhow!("{shared}")),
            })?;
        if missed.load(Ordering::Relaxed) {
            self.user_counters_misses.fetch_add(1, Ordering::Relaxed);
        } else {
            self.user_counters_hits.fetch_add(1, Ordering::Relaxed);
        }
        Ok(out)
    }

    pub async fn invalidate_user_counters(&self, user_id: Uuid) {
        self.user_counters.invalidate(&user_id).await;
    }

    /// Short-TTL (10s) Moka L1 zero-copy JSON cache for /admin/nav-counts sidebar badges.
    pub async fn get_or_load_admin_nav_counts<F, Fut>(
        &self,
        user_id: Uuid,
        load: F,
    ) -> Result<Bytes, AppError>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<Bytes, AppError>> + Send,
    {
        self.admin_nav_counts
            .try_get_with(user_id, load())
            .await
            .map_err(|arc_err| match Arc::try_unwrap(arc_err) {
                Ok(err) => err,
                Err(shared) => AppError::Internal(anyhow::anyhow!("{shared}")),
            })
    }

    pub async fn invalidate_admin_nav_counts(&self, user_id: Uuid) {
        self.admin_nav_counts.invalidate(&user_id).await;
    }

    pub fn invalidate_all_admin_nav_counts(&self) {
        self.admin_nav_counts.invalidate_all();
    }

    pub async fn invalidate_user_counters_batch(&self, user_ids: &[Uuid]) {
        use futures_util::StreamExt;
        if user_ids.is_empty() {
            return;
        }
        futures_util::stream::iter(
            user_ids
                .iter()
                .copied()
                .map(|uid| async move { self.user_counters.invalidate(&uid).await }),
        )
        .buffer_unordered(32)
        .collect::<Vec<()>>()
        .await;
    }

    // ---- L2 Guest Pre-Compressed Page Cache ("Mini-LSCache") ----

    pub async fn lookup_page(&self, key: &PageKey) -> Option<(Arc<CachedPage>, bool)> {
        let entry = self.pages.get(key).await?;
        let stale = entry.fetched_at.elapsed() >= self.soft_ttl;
        self.page_hits.fetch_add(1, Ordering::Relaxed);
        if stale {
            self.page_stale_hits.fetch_add(1, Ordering::Relaxed);
        }
        Some((entry, stale))
    }

    pub fn record_page_miss(&self) {
        self.page_misses.fetch_add(1, Ordering::Relaxed);
    }

    pub async fn store_page(&self, key: PageKey, page: CachedPage) {
        if page.body.len() <= MAX_CACHED_PAGE_BYTES {
            self.pages.insert(key, Arc::new(page)).await;
        }
    }

    /// Returns true if this caller won the right to spawn a background Soft-TTL refresh.
    pub fn try_begin_revalidate(&self, key: &PageKey) -> bool {
        if self.revalidating_count.load(Ordering::Relaxed) >= MAX_INFLIGHT_REVALIDATIONS {
            return false;
        }
        let mut guard = self.revalidating[key.shard()]
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if guard.insert(key.clone()) {
            self.revalidating_count.fetch_add(1, Ordering::Relaxed);
            true
        } else {
            false
        }
    }

    pub fn finish_revalidate(&self, key: &PageKey) {
        let mut guard = self.revalidating[key.shard()]
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if guard.remove(key) {
            self.revalidating_count.fetch_sub(1, Ordering::Relaxed);
        }
    }

    fn purge_all_local(&self) {
        self.manual_epoch.fetch_add(1, Ordering::AcqRel);
        self.catalog_epoch.fetch_add(1, Ordering::AcqRel);
        self.reviews_epoch.fetch_add(1, Ordering::AcqRel);
        self.layout_epoch.fetch_add(1, Ordering::AcqRel);
        self.locale_epoch.fetch_add(1, Ordering::AcqRel);
        self.content_epoch.fetch_add(1, Ordering::AcqRel);
        self.forum_epoch.fetch_add(1, Ordering::AcqRel);
        self.ai_growth_epoch.fetch_add(1, Ordering::AcqRel);
        self.exchange_epoch.fetch_add(1, Ordering::AcqRel);
        self.autopublish_epoch.fetch_add(1, Ordering::AcqRel);
        self.video_gateway_epoch.fetch_add(1, Ordering::AcqRel);
        self.editorial_epoch.fetch_add(1, Ordering::AcqRel);
        self.newsletter_epoch.fetch_add(1, Ordering::AcqRel);
        self.licensing_epoch.fetch_add(1, Ordering::AcqRel);
        self.pages.invalidate_all();
        self.data.invalidate_all();
        self.search.invalidate_all();
        self.user_counters.invalidate_all();
        self.admin_nav_counts.invalidate_all();
        self.license_verify.invalidate_all();
        self.license_negative.invalidate_all();
    }

    /// Applies a cross-node epoch invalidation event received via PG LISTEN/NOTIFY
    /// without re-broadcasting (sender echo suppression via instance ID prefix).
    pub fn apply_remote_epoch(&self, raw_payload: &str) {
        let trimmed = raw_payload.trim();
        let scope = if let Some((sender_id, sc)) = trimmed.split_once(':') {
            if sender_id == cache_instance_id() {
                return;
            }
            sc
        } else {
            trimmed
        };
        match scope {
            "catalog" => {
                self.catalog_epoch.fetch_add(1, Ordering::AcqRel);
            }
            "reviews" => {
                self.reviews_epoch.fetch_add(1, Ordering::AcqRel);
            }
            "layout" => {
                self.layout_epoch.fetch_add(1, Ordering::AcqRel);
                tokio::spawn(crate::services::web_push::invalidate_settings_cache());
            }
            "storage" => {
                tokio::spawn(crate::services::storage_hub::invalidate_cache());
            }
            "locale" => {
                self.locale_epoch.fetch_add(1, Ordering::AcqRel);
            }
            "content" => {
                self.content_epoch.fetch_add(1, Ordering::AcqRel);
            }
            "forum" => {
                self.forum_epoch.fetch_add(1, Ordering::AcqRel);
            }
            "ai_growth" => {
                self.ai_growth_epoch.fetch_add(1, Ordering::AcqRel);
            }
            "exchange" => {
                self.exchange_epoch.fetch_add(1, Ordering::AcqRel);
            }
            "autopublish" => {
                self.autopublish_epoch.fetch_add(1, Ordering::AcqRel);
            }
            "video_gateway" => {
                self.video_gateway_epoch.fetch_add(1, Ordering::AcqRel);
            }
            "editorial" => {
                self.editorial_epoch.fetch_add(1, Ordering::AcqRel);
                self.content_epoch.fetch_add(1, Ordering::AcqRel);
            }
            "ops" => { self.ops_epoch.fetch_add(1, Ordering::AcqRel); }
            "newsletter" => {
                self.newsletter_epoch.fetch_add(1, Ordering::AcqRel);
                self.admin_nav_counts.invalidate_all();
            }
            "licensing" => {
                self.licensing_epoch.fetch_add(1, Ordering::AcqRel);
            }
            "all" => self.purge_all_local(),
            _ => {}
        }
    }

    pub fn snapshot(&self) -> CacheSnapshot {
        let revalidating_inflight = self.revalidating_count.load(Ordering::Relaxed);
        CacheSnapshot {
            page_hits: self.page_hits.load(Ordering::Relaxed),
            page_stale_hits: self.page_stale_hits.load(Ordering::Relaxed),
            page_misses: self.page_misses.load(Ordering::Relaxed),
            page_evictions: self.page_evictions.load(Ordering::Relaxed),
            page_entries: self.pages.entry_count(),
            page_used_bytes: self.pages.weighted_size(),
            page_budget_bytes: self.page_budget_bytes,
            data_hits: self.data_hits.load(Ordering::Relaxed),
            data_misses: self.data_misses.load(Ordering::Relaxed),
            data_evictions: self.data_evictions.load(Ordering::Relaxed),
            data_entries: self.data.entry_count(),
            data_used_bytes: self.data.weighted_size(),
            data_budget_bytes: self.data_budget_bytes,
            search_hits: self.search_hits.load(Ordering::Relaxed),
            search_misses: self.search_misses.load(Ordering::Relaxed),
            search_evictions: self.search_evictions.load(Ordering::Relaxed),
            search_entries: self.search.entry_count(),
            user_counters_hits: self.user_counters_hits.load(Ordering::Relaxed),
            user_counters_misses: self.user_counters_misses.load(Ordering::Relaxed),
            user_counters_evictions: self.user_counters_evictions.load(Ordering::Relaxed),
            user_counters_entries: self.user_counters.entry_count(),
            revalidating_inflight,
            catalog_epoch: self.catalog_epoch(),
            reviews_epoch: self.reviews_epoch(),
            layout_epoch: self.layout_epoch(),
            locale_epoch: self.locale_epoch(),
            content_epoch: self.content_epoch(),
            forum_epoch: self.forum_epoch(),
            exchange_epoch: self.exchange_epoch(),
            ai_growth_epoch: self.ai_growth_epoch(),
            autopublish_epoch: self.autopublish_epoch(),
            video_gateway_epoch: self.video_gateway_epoch(),
            editorial_epoch: self.editorial_epoch(),
            ops_epoch: self.ops_epoch(),
            newsletter_epoch: self.newsletter_epoch(),
            licensing_epoch: self.licensing_epoch(),
            manual_epoch: self.manual_epoch(),
            license_cache_entries: self.license_verify.entry_count(),
            soft_ttl_secs: self.soft_ttl.as_secs(),
            hard_ttl_secs: self.hard_ttl.as_secs(),
        }
    }
}

/// Strict allowlist of public GET/HEAD routes eligible for L2 Guest Pre-Compressed Page Cache.
fn has_overlong_search_query(query: Option<&str>) -> bool {
    let Some(q) = query else {
        return false;
    };
    url::form_urlencoded::parse(q.as_bytes()).any(|(k, v)| k == "q" && v.chars().count() > 64)
}

pub fn page_scope(on_docs: bool, path: &str, query: Option<&str>) -> Option<PageScope> {
    if path == "/sitemap.xml" || path.starts_with("/sitemaps/") {
        return Some(PageScope::Sitemap);
    }
    if on_docs {
        if path.starts_with("/api/")
            || path.contains("/_assistant/")
            || path == "/robots.txt"
            || path == "/llms.txt"
            || path == "/indexnow-key.txt"
            || (path == "/" && has_overlong_search_query(query))
        {
            return None;
        }
        return Some(PageScope::Docs);
    }
    if path == "/" {
        return Some(PageScope::Home);
    }
    if path == "/catalog" || path.starts_with("/catalog/") || path.starts_with("/integrations/") {
        if has_overlong_search_query(query) {
            return None;
        }
        return Some(PageScope::Catalog);
    }
    if path.starts_with("/module/")
        && !path.contains("/download/")
        && !path.ends_with("/reviews")
    {
        // The handler verifies the seller and sets a private attribution cookie.
        // Never normalize this visit into an anonymous cache hit.
        if query.is_some_and(|raw| url::form_urlencoded::parse(raw.as_bytes())
            .any(|(key, value)| key == "ref" && value.starts_with("author-"))) {
            return None;
        }
        return Some(PageScope::Module);
    }
    if path == "/authors" || (path.starts_with("/authors/") && path != "/authors/apply") {
        return Some(PageScope::Authors);
    }
    if path == "/news/dzen.xml" {
        return None;
    }
    if path == "/blog"
        || path.starts_with("/blog/")
        || path == "/news"
        || path.starts_with("/news/")
        || path.starts_with("/legal/")
        || path == "/contact-admin"
    {
        return Some(PageScope::Content);
    }
    if path == "/forum"
        || (path.starts_with("/forum/")
            && path != "/forum/new"
            && path != "/forum/preview"
            && path != "/forum/suggest"
            && !path.ends_with("/join")
            && !path.ends_with("/solution")
            && !path.ends_with("/report")
            && !path.ends_with("/vote")
            && !path.ends_with("/subscribe")
            && !path.ends_with("/edit"))
    {
        if has_overlong_search_query(query) {
            return None;
        }
        return Some(PageScope::Forum);
    }
    if path == "/exchange"
        || (path.starts_with("/exchange/tasks/")
            && !path.ends_with("/bids")
            && !path.ends_with("/accept"))
    {
        return Some(PageScope::Exchange);
    }
    None
}

/// Returns the strict allowlist of functional query parameters that can affect HTML output
/// for a given L2-cacheable public route. Everything else (utm_*, erid, etext, yclid, ref,
/// random bot junk) is discarded so it never splits cache keys or pollutes canonical/hreflang HTML.
fn allowed_query_params(on_docs: bool, path: &str) -> &'static [&'static str] {
    if on_docs {
        if path == "/" {
            &["build", "page", "preset", "q"]
        } else {
            &[]
        }
    } else if path == "/catalog/shelf" {
        &["hub"]
    } else if path == "/catalog/newest" {
        &["limit"]
    } else if path == "/catalog" || path.starts_with("/catalog/") {
        &["build", "free_only", "page", "php", "preset", "q"]
    } else if path.starts_with("/integrations/") {
        &["page"]
    } else if path.starts_with("/module/") {
        &["build"]
    } else if path == "/forum" || path.starts_with("/forum/") {
        &["build", "category", "filter", "page", "q"]
    } else if path == "/exchange" {
        &["category", "from_forum", "module", "service"]
    } else {
        // /, /authors*, /blog*, /news*, /legal/*, /contact-admin, /exchange/tasks/*, /sitemap*
        &[]
    }
}

/// Canonicalizes query string for L2 cache keys & sanitized miss rendering using a BTreeMap
/// (deterministic sorted order, deduplicated keys, per-route allowlist, no empty/default noise).
pub fn normalize_query_for_route(on_docs: bool, path: &str, query: Option<&str>) -> String {
    let allowlist = allowed_query_params(on_docs, path);
    if allowlist.is_empty() {
        return String::new();
    }
    let Some(raw) = query.filter(|q| !q.is_empty()) else {
        return String::new();
    };
    let mut sorted = BTreeMap::<String, String>::new();
    for (k, v) in url::form_urlencoded::parse(raw.as_bytes()) {
        let key = k.as_ref();
        if !allowlist.contains(&key) {
            continue;
        }
        let val = v.trim();
        if val.is_empty() {
            continue;
        }
        // Bound fragment cache cardinality to the variants the handlers actually render.
        if key == "hub" && !matches!(val, "free"|"opencart-4"|"opencart-3"|"opencart-2-3"|"ocstore-3") {
            continue;
        }
        if key == "limit" {
            if let Ok(n) = val.parse::<i64>() && n > 6 {
                sorted.insert(key.to_owned(), n.min(18).to_string());
            }
            continue;
        }
        if key == "page" && val == "1" {
            continue;
        }
        if key == "free_only" && matches!(val.to_ascii_lowercase().as_str(), "0" | "false") {
            continue;
        }
        sorted.insert(key.to_owned(), val.to_owned());
    }
    if sorted.is_empty() {
        return String::new();
    }
    let mut ser = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in sorted {
        ser.append_pair(&k, &v);
    }
    ser.finish()
}

/// General query canonicalizer (BTreeMap-sorted, strips ad/tracking/referral parameters).
#[allow(dead_code)]
pub fn normalize_query(query: Option<&str>) -> String {
    let Some(raw) = query.filter(|q| !q.is_empty()) else {
        return String::new();
    };
    let mut sorted = BTreeMap::<String, String>::new();
    for (k, v) in url::form_urlencoded::parse(raw.as_bytes()) {
        let lower = k.to_ascii_lowercase();
        if lower.starts_with("utm_")
            || matches!(
                lower.as_str(),
                "yclid"
                    | "ysclid"
                    | "gclid"
                    | "fbclid"
                    | "_openstat"
                    | "erid"
                    | "etext"
                    | "rb_clickid"
                    | "ref"
                    | "referrer"
                    | "from"
            )
        {
            continue;
        }
        let val = v.trim();
        if !val.is_empty() {
            sorted.insert(k.into_owned(), val.to_owned());
        }
    }
    if sorted.is_empty() {
        return String::new();
    }
    let mut ser = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in sorted {
        ser.append_pair(&k, &v);
    }
    ser.finish()
}

/// Checks whether a guest HTTP response is safe to store in L2 Page Cache.
pub fn response_cacheable(_scope: PageScope, status: StatusCode, headers: &HeaderMap) -> bool {
    if status != StatusCode::OK {
        return false;
    }
    // Never cache any response that emits Set-Cookie (auth/session/CSRF).
    if headers.contains_key(header::SET_COOKIE) {
        return false;
    }
    if let Some(cc) = headers.get(header::CACHE_CONTROL).and_then(|v| v.to_str().ok()) {
        let lower = cc.to_ascii_lowercase();
        if lower.contains("private") || lower.contains("no-store") {
            return false;
        }
    }
    true
}

pub fn warmup_enabled() -> bool {
    !matches!(
        std::env::var("CACHE_WARMUP")
            .ok()
            .as_deref()
            .map(str::trim),
        Some("0" | "false" | "FALSE" | "off")
    )
}

pub fn warmup_module_limit() -> i64 {
    std::env::var("CACHE_WARMUP_MODULES")
        .ok()
        .and_then(|v| v.trim().parse::<i64>().ok())
        .map(|v| v.clamp(10, 250))
        .unwrap_or(100)
}

pub fn warmup_concurrency() -> usize {
    std::env::var("CACHE_WARMUP_CONCURRENCY")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .map(|v| v.clamp(1, 8))
        .unwrap_or(4)
}

/// Subscribes to PG LISTEN `miro_cache_epochs` for multi-replica Moka L1/L2 epoch invalidation.
pub async fn epoch_sync_listener(state: crate::state::AppState) {
    use sqlx::postgres::PgListener;
    state.cache.attach_epoch_broadcaster(state.db.clone());
    loop {
        if let Ok(mut listener) = PgListener::connect(&state.config.database_url).await
            && listener.listen(CACHE_EPOCH_CHANNEL).await.is_ok()
        {
            state.cache.purge_all_local();
            while let Ok(Some(notif)) = listener.try_recv().await {
                if let Some(item) = notif.payload().strip_prefix("public-item:")
                    && let Some((slug, revision)) = item.split_once(':')
                    && !slug.is_empty() && slug.len() <= 180
                    && slug.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                {
                    state.cache.apply_remote_epoch("catalog");
                    state.chat_hub.emit_storefront_local(&crate::services::chat_hub::StorefrontEvent::ItemChanged {
                        slug: slug.to_owned(), revision: revision.to_owned(),
                    });
                } else {
                    state.cache.apply_remote_epoch(notif.payload());
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn negotiates_best_supported_encoding() {
        let mut h = HeaderMap::new();
        h.insert(header::ACCEPT_ENCODING, HeaderValue::from_static("gzip, deflate, br, zstd"));
        assert_eq!(Encoding::negotiate(&h), Encoding::Zstd);

        h.insert(header::ACCEPT_ENCODING, HeaderValue::from_static("gzip, br;q=0.8, zstd;q=0"));
        assert_eq!(Encoding::negotiate(&h), Encoding::Brotli);

        h.insert(header::ACCEPT_ENCODING, HeaderValue::from_static("gzip"));
        assert_eq!(Encoding::negotiate(&h), Encoding::Gzip);

        assert_eq!(Encoding::negotiate(&HeaderMap::new()), Encoding::Identity);
    }

    #[test]
    fn shelf_filters_survive_guest_cache() {
        for hub in ["free","opencart-4","opencart-3","opencart-2-3","ocstore-3"] {
            let q=format!("hub={hub}");
            assert_eq!(normalize_query_for_route(false,"/catalog/shelf",Some(&q)),q);
        }
        assert_eq!(normalize_query_for_route(false,"/catalog/shelf",Some("hub=junk&limit=18")),"");
        for (q, expected) in [("limit=6",""),("limit=12&ref=x","limit=12"),("limit=500","limit=18")] {
            assert_eq!(normalize_query_for_route(false,"/catalog/newest",Some(q)),expected);
        }
    }

    #[test]
    fn normalizes_query_and_strips_tracking_noise() {
        assert_eq!(normalize_query_for_route(false, "/exchange", Some("service=install&module=sapsan&utm_source=test")), "module=sapsan&service=install");
        // Order-independent BTreeMap canonicalization
        assert_eq!(
            normalize_query_for_route(false, "/catalog", Some("page=2&build=oc4&utm_source=yandex&erid=2Vtzq&yclid=12345")),
            "build=oc4&page=2"
        );
        assert_eq!(
            normalize_query_for_route(false, "/catalog", Some("build=oc4&page=2&ref=partner&etext=abc")),
            "build=oc4&page=2"
        );
        // Collapses default page=1, empty values, and unknown bot params
        assert_eq!(
            normalize_query_for_route(false, "/catalog", Some("page=1&q=&free_only=false&foo=bar&rb_clickid=777")),
            ""
        );
        // Routes without query filters ignore all ad/random params (protects canonical/hreflang & docs noindex)
        assert_eq!(
            normalize_query_for_route(false, "/", Some("utm_campaign=spring&fbclid=abc&ref=habr&random=1")),
            ""
        );
        assert_eq!(
            normalize_query_for_route(true, "/", Some("utm_source=tg&erid=2Vtzq")),
            ""
        );
        assert_eq!(
            normalize_query_for_route(false, "/module/strizh", Some("build=oc4&utm_medium=cpc&foo=1")),
            "build=oc4"
        );
        assert_eq!(
            normalize_query(Some("utm_source=yandex&erid=123&ref=partner&page=2&sort=price")),
            "page=2&sort=price"
        );
    }

    #[test]
    fn blocks_private_routes_from_guest_page_cache() {
        assert_eq!(page_scope(false, "/", None), Some(PageScope::Home));
        assert_eq!(page_scope(false, "/module/strizh", None), Some(PageScope::Module));
        for query in ["ref=author-name", "build=oc4&%72ef=author%2Dname"] {
            assert_eq!(page_scope(false, "/module/strizh", Some(query)), None);
        }
        assert_eq!(page_scope(false, "/module/strizh", Some("ref=partner")), Some(PageScope::Module));
        assert_eq!(page_scope(false, "/module/strizh/download/file.zip", None), None);
        assert_eq!(page_scope(false, "/admin/health", None), None);
        assert_eq!(page_scope(false, "/seller/modules", None), None);
        assert_eq!(page_scope(false, "/account", None), None);
        assert_eq!(page_scope(false, "/forum/new", None), None);
        assert_eq!(page_scope(false, "/exchange", None), Some(PageScope::Exchange));
        assert_eq!(page_scope(false, "/exchange/tasks/task-123", None), Some(PageScope::Exchange));
        assert_eq!(page_scope(false, "/exchange/deals/0193", None), None);
        assert_eq!(page_scope(false, "/sitemap.xml", None), Some(PageScope::Sitemap));
        assert_eq!(page_scope(true, "/strizh/install", None), Some(PageScope::Docs));
        assert_eq!(page_scope(true, "/strizh/_assistant/ask", None), None);
        assert_eq!(
            normalize_query_for_route(false, "/exchange", Some("utm_source=tg&category=ocmod&from_forum=t-1")),
            "category=ocmod&from_forum=t-1"
        );
    }

    #[test]
    fn rejects_set_cookie_from_cache() {
        let mut headers = HeaderMap::new();
        headers.insert(header::SET_COOKIE, HeaderValue::from_static("sid=123"));
        assert!(!response_cacheable(PageScope::Home, StatusCode::OK, &headers));
        assert!(!response_cacheable(PageScope::Module, StatusCode::OK, &headers));
    }

    #[tokio::test]
    async fn duplicate_callbacks_have_one_winner_and_revocation_clears_both_caches() {
        let cache=SiteCache::new(1<<24,1<<23,Duration::from_secs(60),Duration::from_secs(300));
        let claims=futures_util::future::join_all((0..32).map(|_| cache.claim_callback_once("max","evt"))).await;
        assert_eq!(claims.into_iter().filter(|v|*v).count(),1);
        assert!(cache.claim_callback_once("telegram","evt").await);
        cache.store_license_verify("hash:module".into(), Bytes::from_static(b"lease")).await;
        cache.mark_license_negative("hash:other".into()).await;
        cache.invalidate_license_prefix("hash").await;
        assert!(cache.get_license_verify("hash:module").await.is_none());
        assert!(!cache.is_license_negatively_cached("hash:other").await);
    }

    #[tokio::test]
    async fn epoch_bump_invalidates_scope_in_o1() {
        let cache = SiteCache::new(
            16 * 1024 * 1024,
            8 * 1024 * 1024,
            Duration::from_secs(60),
            Duration::from_secs(300),
        );
        let before = cache.scope_epoch(PageScope::Module);
        cache.bump_reviews();
        let after_review = cache.scope_epoch(PageScope::Module);
        assert_ne!(before, after_review);

        let home_before = cache.scope_epoch(PageScope::Home);
        cache.bump_reviews();
        // Reviews do not unnecessarily invalidate Home cache epoch.
        assert_eq!(home_before, cache.scope_epoch(PageScope::Home));

        cache.bump_catalog();
        assert_ne!(home_before, cache.scope_epoch(PageScope::Home));

        let ex_before = cache.scope_epoch(PageScope::Exchange);
        cache.bump_reviews();
        assert_eq!(ex_before, cache.scope_epoch(PageScope::Exchange));
        // Exchange shows solved threads, module prefills and executor rankings.
        cache.bump_forum();
        let ex_forum = cache.scope_epoch(PageScope::Exchange);
        assert_ne!(ex_before, ex_forum);
        cache.bump_catalog();
        let ex_catalog = cache.scope_epoch(PageScope::Exchange);
        assert_ne!(ex_forum, ex_catalog);
        cache.bump_exchange();
        assert_ne!(ex_catalog, cache.scope_epoch(PageScope::Exchange));

        let mod_before = cache.scope_epoch(PageScope::Module);
        cache.bump_video_gateway();
        assert_ne!(mod_before, cache.scope_epoch(PageScope::Module));

        let docs_before = cache.scope_epoch(PageScope::Docs);
        let cat_before = cache.scope_epoch(PageScope::Catalog);
        cache.bump_ai_growth();
        assert_ne!(docs_before, cache.scope_epoch(PageScope::Docs));
        assert_ne!(cat_before, cache.scope_epoch(PageScope::Catalog));
    }

    #[test]
    fn cached_page_preserves_early_hints_and_returns_304() {
        let mut src_headers = HeaderMap::new();
        src_headers.insert(
            header::LINK,
            HeaderValue::from_static("</static/css/app.generated.css>; rel=preload; as=style"),
        );
        src_headers.insert(
            HeaderName::from_static("speculation-rules"),
            HeaderValue::from_static("\"/speculation-rules.json\""),
        );
        let page = CachedPage::from_parts(StatusCode::OK, &src_headers, Bytes::from_static(b"<h1>ok</h1>"));
        let mut req_headers = HeaderMap::new();
        req_headers.insert(header::IF_NONE_MATCH, page.etag.clone());
        let resp = page.into_response(false, &req_headers, "HIT");
        assert_eq!(resp.status(), StatusCode::NOT_MODIFIED);
        assert_eq!(resp.headers().get("x-miro-cache").unwrap(), "HIT-304");
        assert_eq!(
            resp.headers().get("speculation-rules").unwrap(),
            "\"/speculation-rules.json\""
        );
        assert!(resp.headers().contains_key(header::LINK));
    }

    #[tokio::test]
    async fn user_counters_cache_isolates_and_invalidates_per_user() {
        let cache = SiteCache::new(
            16 * 1024 * 1024,
            8 * 1024 * 1024,
            Duration::from_secs(60),
            Duration::from_secs(300),
        );
        let u1 = Uuid::now_v7();
        let u2 = Uuid::now_v7();

        let first = cache
            .get_or_load_user_counters(u1, || async {
                Ok(UserUnreadCounters {
                    dm_unread: 2,
                    forum_unread: 1,
                    exchange_active: 1,
                    inbox_unread: 0,
                })
            })
            .await
            .unwrap();
        assert_eq!(first.total(), 4);

        let second = cache
            .get_or_load_user_counters(u2, || async {
                Ok(UserUnreadCounters {
                    dm_unread: 0,
                    forum_unread: 3,
                    exchange_active: 0,
                    inbox_unread: 0,
                })
            })
            .await
            .unwrap();
        assert_eq!(second.total(), 3);

        // Cache hit for u1 returns cached 2 even with different loader
        let cached = cache
            .get_or_load_user_counters(u1, || async {
                Ok(UserUnreadCounters {
                    dm_unread: 99,
                    forum_unread: 99,
                    exchange_active: 99,
                    inbox_unread: 0,
                })
            })
            .await
            .unwrap();
        assert_eq!(cached.dm_unread, 2);

        // Invalidate u1 only; u2 remains cached
        cache.invalidate_user_counters(u1).await;
        let reloaded = cache
            .get_or_load_user_counters(u1, || async {
                Ok(UserUnreadCounters {
                    dm_unread: 5,
                    forum_unread: 1,
                    exchange_active: 1,
                    inbox_unread: 0,
                })
            })
            .await
            .unwrap();
        assert_eq!(reloaded.dm_unread, 5);
    }
}
