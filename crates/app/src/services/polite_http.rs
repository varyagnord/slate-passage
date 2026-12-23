//! Polite, low-load, browser-aligned HTTP client for author-approved catalog transfers.
//!
//! Design goals:
//! - Standard desktop Chrome `User-Agent` (overridable via `IMPORT_USER_AGENT`), plus
//!   realistic `Accept`, `Accept-Language`, `Referer`, `Sec-Fetch-*`, and HTTP/2 +
//!   `gzip`/`deflate`/`br`/`zstd` compression.
//! - Shared per-host scheduler (`Semaphore` + pacing timestamps) across ALL sellers and
//!   background media ingestion so concurrent transfers never burst a single host.
//! - Human-paced random jitter via `getrandom`, occasional reading pauses, and adaptive
//!   EWMA TTFB backoff (slows down smoothly when a remote server slows down).
//! - Strict `robots.txt` parsing & 12h Moka cache (`Disallow`, `Allow`, `Crawl-delay`).
//! - Full `Retry-After` parsing (integer seconds and IMF-fixdate) and per-host circuit
//!   breaker that halts remaining requests immediately on `429`, repeated `503`/timeouts,
//!   or anti-bot challenge responses — never attempts to bypass Cloudflare/CAPTCHA/WAF.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use moka::future::Cache;
use reqwest::{
    Client, StatusCode,
    header::{self, HeaderMap, HeaderValue},
};
use tokio::sync::Semaphore;

/// Standard desktop Chrome User-Agent (overridable via `IMPORT_USER_AGENT`).
pub const DEFAULT_BROWSER_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36";

const ACCEPT_HTML: &str =
    "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,*/*;q=0.8";
const ACCEPT_IMAGE: &str = "image/avif,image/webp,image/png,image/jpeg,*/*;q=0.8";
const ACCEPT_LANG: &str = "ru-RU,ru;q=0.9,en-US;q=0.8,en;q=0.7";
const MAX_RETRY_AFTER_SECS: u64 = 900;
const MAX_ADAPTIVE_GAP_MS: u64 = 10_000;
const ROBOTS_MAX_BYTES: usize = 256 * 1024;
const ROBOTS_TTL: Duration = Duration::from_secs(12 * 3600);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestKind {
    Listing,
    Card,
    Media,
    Robots,
}

#[derive(Clone, Debug)]
pub enum PoliteError {
    DisallowedByRobots,
    /// Host circuit breaker is currently open for this many seconds.
    Paused(u64),
    /// Remote site responded 429 or 503 (optional `Retry-After` seconds).
    RateLimited(Option<u64>),
    /// Anti-bot interstitial detected; stop immediately and offer browser HTML / ZIP / Concierge.
    AntiBot(u64),
    Blocked,
    NotFound,
    Timeout,
    InvalidContent,
    Network,
}

pub enum PoliteFetchResult<T> {
    Fresh {
        body: T,
        etag: Option<String>,
        last_modified: Option<String>,
        content_type: Option<String>,
        elapsed_ms: u64,
    },
    NotModified {
        elapsed_ms: u64,
    },
}

#[derive(Clone, Debug, Default)]
struct RobotsRules {
    disallow: Vec<String>,
    allow: Vec<String>,
    crawl_delay_ms: Option<u64>,
}

impl RobotsRules {
    fn parse(text: &str) -> Self {
        let mut active_group = false;
        let mut saw_rule_in_group = false;
        let mut wildcard_disallow = Vec::new();
        let mut wildcard_allow = Vec::new();
        let mut wildcard_delay_ms: Option<u64> = None;

        for raw_line in text.lines() {
            let line = raw_line.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let Some((raw_key, raw_val)) = line.split_once(':') else {
                continue;
            };
            let key = raw_key.trim().to_ascii_lowercase();
            let val = raw_val.trim();
            if key == "user-agent" {
                if saw_rule_in_group {
                    active_group = false;
                    saw_rule_in_group = false;
                }
                if val == "*" {
                    active_group = true;
                }
                continue;
            }
            if !active_group {
                continue;
            }
            saw_rule_in_group = true;
            match key.as_str() {
                "disallow" if !val.is_empty() => wildcard_disallow.push(val.to_owned()),
                "allow" if !val.is_empty() => wildcard_allow.push(val.to_owned()),
                "crawl-delay" => {
                    if let Ok(sec) = val.parse::<f64>()
                        && sec.is_finite()
                        && sec > 0.0
                    {
                        let ms = (sec * 1000.0).round().clamp(250.0, 30_000.0) as u64;
                        wildcard_delay_ms = Some(wildcard_delay_ms.map_or(ms, |prev| prev.max(ms)));
                    }
                }
                _ => {}
            }
        }
        Self {
            disallow: wildcard_disallow,
            allow: wildcard_allow,
            crawl_delay_ms: wildcard_delay_ms,
        }
    }

    fn is_allowed(&self, path_and_query: &str) -> bool {
        let best_allow = self
            .allow
            .iter()
            .filter_map(|p| robots_match_len(p, path_and_query))
            .max()
            .unwrap_or(0);
        let best_disallow = self
            .disallow
            .iter()
            .filter_map(|p| robots_match_len(p, path_and_query))
            .max()
            .unwrap_or(0);
        if best_disallow == 0 {
            return true;
        }
        best_allow >= best_disallow
    }
}

fn robots_match_len(pattern: &str, path: &str) -> Option<usize> {
    let anchored_end = pattern.ends_with('$');
    let pat = if anchored_end {
        &pattern[..pattern.len() - 1]
    } else {
        pattern
    };
    if !pat.contains('*') {
        if anchored_end {
            return (path == pat).then_some(pat.len());
        }
        return path.starts_with(pat).then_some(pat.len());
    }
    let parts: Vec<&str> = pat.split('*').collect();
    let mut pos = 0usize;
    for (idx, part) in parts.iter().enumerate() {
        if part.is_empty() {
            continue;
        }
        if idx == 0 {
            if !path[pos..].starts_with(part) {
                return None;
            }
            pos += part.len();
        } else if let Some(found) = path[pos..].find(part) {
            pos += found + part.len();
        } else {
            return None;
        }
    }
    if anchored_end && pos != path.len() && !parts.last().is_some_and(|p| p.is_empty()) {
        return None;
    }
    Some(pat.len())
}

struct HostTiming {
    next_html_at: Instant,
    next_media_at: Instant,
    ewma_ttfb_ms: f64,
    clean_streak: u32,
    error_streak: u32,
    request_counter: u32,
    circuit_open_until: Option<Instant>,
    circuit_strikes: u32,
    crawl_delay_ms: Option<u64>,
}

impl Default for HostTiming {
    fn default() -> Self {
        let now = Instant::now();
        Self {
            next_html_at: now,
            next_media_at: now,
            ewma_ttfb_ms: 450.0,
            clean_streak: 0,
            error_streak: 0,
            request_counter: 0,
            circuit_open_until: None,
            circuit_strikes: 0,
            crawl_delay_ms: None,
        }
    }
}

struct PerHostState {
    html_sem: Arc<Semaphore>,
    media_sem: Arc<Semaphore>,
    timing: Mutex<HostTiming>,
}

impl Default for PerHostState {
    fn default() -> Self {
        Self {
            html_sem: Arc::new(Semaphore::new(1)),
            media_sem: Arc::new(Semaphore::new(1)),
            timing: Mutex::new(HostTiming::default()),
        }
    }
}

pub struct PoliteHostHub {
    client: Client,
    hosts: Mutex<HashMap<String, Arc<PerHostState>>>,
    robots: Cache<String, RobotsRules>,
    user_agent: String,
}

fn resolve_user_agent() -> String {
    std::env::var("IMPORT_USER_AGENT")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty() && s.len() <= 240 && !s.chars().any(char::is_control))
        .unwrap_or_else(|| DEFAULT_BROWSER_UA.to_owned())
}

impl PoliteHostHub {
    pub fn from_env() -> anyhow::Result<Self> {
        let user_agent = resolve_user_agent();
        let client = Client::builder()
            .https_only(true)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(12))
            .pool_max_idle_per_host(2)
            .pool_idle_timeout(Duration::from_secs(60))
            .tcp_keepalive(Duration::from_secs(45))
            .gzip(true)
            .brotli(true)
            .deflate(true)
            .zstd(true)
            .user_agent(&user_agent)
            .build()?;
        let robots = Cache::builder()
            .max_capacity(64)
            .time_to_live(ROBOTS_TTL)
            .build();
        Ok(Self {
            client,
            hosts: Mutex::new(HashMap::new()),
            robots,
            user_agent,
        })
    }

    pub fn user_agent(&self) -> &str {
        &self.user_agent
    }

    fn host_state(&self, host: &str) -> Arc<PerHostState> {
        let key = host.to_ascii_lowercase();
        let mut map = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(key)
            .or_insert_with(|| Arc::new(PerHostState::default()))
            .clone()
    }

    pub fn remaining_pause_secs(&self, host: &str) -> Option<u64> {
        let st = self.host_state(host);
        let t = st.timing.lock().unwrap_or_else(|e| e.into_inner());
        let until = t.circuit_open_until?;
        let now = Instant::now();
        if until > now {
            Some(until.duration_since(now).as_secs().max(1))
        } else {
            None
        }
    }

    fn trip_circuit(&self, host: &str, retry_after_secs: Option<u64>) -> u64 {
        let st = self.host_state(host);
        let mut t = st.timing.lock().unwrap_or_else(|e| e.into_inner());
        t.circuit_strikes = t.circuit_strikes.saturating_add(1).min(5);
        t.error_streak = t.error_streak.saturating_add(1);
        t.clean_streak = 0;
        let base_secs = match t.circuit_strikes {
            1 => 30,
            2 => 120,
            3 => 300,
            _ => 600,
        };
        let wait_secs = retry_after_secs
            .map(|s| s.clamp(10, MAX_RETRY_AFTER_SECS))
            .unwrap_or(base_secs);
        let until = Instant::now() + Duration::from_secs(wait_secs);
        t.circuit_open_until = Some(t.circuit_open_until.map_or(until, |prev| prev.max(until)));
        t.next_html_at = t.next_html_at.max(until);
        t.next_media_at = t.next_media_at.max(until);
        tracing::warn!(host = %host, wait_secs, strikes = t.circuit_strikes, "Polite import circuit breaker opened");
        wait_secs
    }

    fn record_success(&self, host: &str, kind: RequestKind, elapsed_ms: u64) {
        let st = self.host_state(host);
        let mut t = st.timing.lock().unwrap_or_else(|e| e.into_inner());
        t.error_streak = 0;
        t.clean_streak = t.clean_streak.saturating_add(1);
        if t.clean_streak >= 8 {
            t.circuit_strikes = t.circuit_strikes.saturating_sub(1);
        }
        t.circuit_open_until = None;
        let sample = (elapsed_ms as f64).clamp(50.0, 12_000.0);
        t.ewma_ttfb_ms = t.ewma_ttfb_ms * 0.75 + sample * 0.25;
        t.request_counter = t.request_counter.saturating_add(1);

        let (min_gap, max_gap) = match kind {
            RequestKind::Robots => (200, 400),
            RequestKind::Listing => (900, 1800),
            RequestKind::Card => (550, 1250),
            RequestKind::Media => (650, 1350),
        };
        let mut gap_ms = jitter_ms(min_gap, max_gap);
        // Adaptive AIMD scaling when the remote server responds slower than normal.
        if t.ewma_ttfb_ms > 1_200.0 {
            let mult = (t.ewma_ttfb_ms / 800.0).clamp(1.5, 3.0);
            gap_ms = ((gap_ms as f64) * mult).round() as u64;
        } else if t.ewma_ttfb_ms > 800.0 {
            gap_ms = ((gap_ms as f64) * 1.25).round() as u64;
        }
        // Respect Crawl-delay from robots.txt as a hard lower bound.
        if let Some(delay) = t.crawl_delay_ms {
            gap_ms = gap_ms.max(delay);
        }
        // Occasional natural reading pause every 15–19 HTML requests.
        if matches!(kind, RequestKind::Card | RequestKind::Listing) && t.request_counter % 17 == 0 {
            gap_ms = gap_ms.saturating_add(jitter_ms(1_800, 3_200));
        }
        gap_ms = gap_ms.min(MAX_ADAPTIVE_GAP_MS);
        let next = Instant::now() + Duration::from_millis(gap_ms);
        match kind {
            RequestKind::Media => t.next_media_at = next,
            _ => t.next_html_at = next,
        }
    }

    fn record_transient_error(&self, host: &str, kind: RequestKind) {
        let should_trip = {
            let st = self.host_state(host);
            let mut t = st.timing.lock().unwrap_or_else(|e| e.into_inner());
            t.clean_streak = 0;
            t.error_streak = t.error_streak.saturating_add(1);
            let backoff = Duration::from_millis(jitter_ms(1_500, 3_000));
            let next = Instant::now() + backoff;
            match kind {
                RequestKind::Media => t.next_media_at = t.next_media_at.max(next),
                _ => t.next_html_at = t.next_html_at.max(next),
            }
            t.error_streak >= 3
        };
        if should_trip {
            let _ = self.trip_circuit(host, None);
        }
    }

    fn set_crawl_delay(&self, host: &str, crawl_delay_ms: Option<u64>) {
        let st = self.host_state(host);
        let mut t = st.timing.lock().unwrap_or_else(|e| e.into_inner());
        t.crawl_delay_ms = crawl_delay_ms;
    }

    async fn load_robots(&self, host: &str) -> RobotsRules {
        let key = host.to_ascii_lowercase();
        if let Some(cached) = self.robots.get(&key).await {
            return cached;
        }
        let rules = self.fetch_robots_uncached(&key).await;
        self.set_crawl_delay(&key, rules.crawl_delay_ms);
        self.robots.insert(key, rules.clone()).await;
        rules
    }

    async fn fetch_robots_uncached(&self, host: &str) -> RobotsRules {
        let url = format!("https://{host}/robots.txt");
        let st = self.host_state(host);
        let Ok(_permit) = st.html_sem.clone().acquire_owned().await else {
            return RobotsRules::default();
        };
        let mut headers = HeaderMap::new();
        headers.insert(header::ACCEPT, HeaderValue::from_static("text/plain,*/*;q=0.5"));
        headers.insert(header::ACCEPT_LANGUAGE, HeaderValue::from_static(ACCEPT_LANG));
        let started = Instant::now();
        let Ok(mut res) = self.client.get(&url).headers(headers).send().await else {
            return RobotsRules::default();
        };
        let elapsed_ms = started.elapsed().as_millis() as u64;
        if !res.status().is_success() {
            // 404/403 on robots.txt simply means no explicit Crawl-delay/rules parsed.
            self.record_success(host, RequestKind::Robots, elapsed_ms);
            return RobotsRules::default();
        }
        if res.content_length().is_some_and(|cl| cl > ROBOTS_MAX_BYTES as u64) {
            return RobotsRules::default();
        }
        let mut buf = Vec::new();
        while let Ok(Some(chunk)) = res.chunk().await {
            if buf.len() + chunk.len() > ROBOTS_MAX_BYTES {
                break;
            }
            buf.extend_from_slice(&chunk);
        }
        self.record_success(host, RequestKind::Robots, elapsed_ms);
        RobotsRules::parse(&String::from_utf8_lossy(&buf))
    }

    /// Acquires the per-host slot, honors circuit breaker & pacing delay.
    /// Returns `(permit, waited_ms)`.
    async fn acquire_slot(
        &self,
        host: &str,
        kind: RequestKind,
    ) -> Result<(tokio::sync::OwnedSemaphorePermit, u64), PoliteError> {
        if let Some(secs) = self.remaining_pause_secs(host) {
            return Err(PoliteError::Paused(secs));
        }
        let st = self.host_state(host);
        let sem = if matches!(kind, RequestKind::Media) {
            st.media_sem.clone()
        } else {
            st.html_sem.clone()
        };
        let permit = sem.acquire_owned().await.map_err(|_| PoliteError::Network)?;
        let wait_dur = {
            let t = st.timing.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(until) = t.circuit_open_until {
                let now = Instant::now();
                if until > now {
                    return Err(PoliteError::Paused(until.duration_since(now).as_secs().max(1)));
                }
            }
            let target = if matches!(kind, RequestKind::Media) {
                t.next_media_at
            } else {
                t.next_html_at
            };
            target.saturating_duration_since(Instant::now())
        };
        let waited_ms = wait_dur.as_millis() as u64;
        if !wait_dur.is_zero() {
            tokio::time::sleep(wait_dur).await;
        }
        Ok((permit, waited_ms))
    }

    /// Checks `robots.txt` for the given URL path and returns `Ok(delay_hint_ms)` if allowed.
    pub async fn ensure_robots_allowed(&self, url: &url::Url) -> Result<(), PoliteError> {
        let Some(host) = url.host_str() else {
            return Err(PoliteError::InvalidContent);
        };
        let rules = self.load_robots(host).await;
        let path_q = match url.query() {
            Some(q) if !q.is_empty() => format!("{}?{q}", url.path()),
            _ => url.path().to_owned(),
        };
        if !rules.is_allowed(&path_q) {
            return Err(PoliteError::DisallowedByRobots);
        }
        Ok(())
    }

    /// Fetches an HTML page politely with browser-aligned headers and conditional caching.
    pub async fn fetch_html(
        &self,
        raw_url: &str,
        kind: RequestKind,
        referer: Option<&str>,
        etag: Option<&str>,
        last_modified: Option<&str>,
        max_bytes: usize,
        is_antibot: fn(&str) -> bool,
    ) -> Result<(PoliteFetchResult<String>, u64), PoliteError> {
        let parsed = url::Url::parse(raw_url).map_err(|_| PoliteError::InvalidContent)?;
        let host = parsed.host_str().ok_or(PoliteError::InvalidContent)?.to_owned();
        if !matches!(kind, RequestKind::Robots) {
            self.ensure_robots_allowed(&parsed).await?;
        }
        let (_permit, waited_ms) = self.acquire_slot(&host, kind).await?;

        let mut headers = HeaderMap::new();
        headers.insert(header::ACCEPT, HeaderValue::from_static(ACCEPT_HTML));
        headers.insert(header::ACCEPT_LANGUAGE, HeaderValue::from_static(ACCEPT_LANG));
        headers.insert(
            header::HeaderName::from_static("upgrade-insecure-requests"),
            HeaderValue::from_static("1"),
        );
        headers.insert(
            header::HeaderName::from_static("sec-fetch-dest"),
            HeaderValue::from_static("document"),
        );
        headers.insert(
            header::HeaderName::from_static("sec-fetch-mode"),
            HeaderValue::from_static("navigate"),
        );
        let fetch_site = match referer.and_then(|r| url::Url::parse(r).ok()) {
            Some(ref_u) if ref_u.host_str().is_some_and(|rh| rh.eq_ignore_ascii_case(&host)) => {
                "same-origin"
            }
            Some(_) => "cross-site",
            None => "none",
        };
        headers.insert(
            header::HeaderName::from_static("sec-fetch-site"),
            HeaderValue::from_static(fetch_site),
        );
        if let Some(ref_val) = referer.and_then(|r| HeaderValue::from_str(r).ok()) {
            headers.insert(header::REFERER, ref_val);
        }
        if let Some(v) = etag.and_then(|s| HeaderValue::from_str(s.trim()).ok()) {
            headers.insert(header::IF_NONE_MATCH, v);
        }
        if let Some(v) = last_modified.and_then(|s| HeaderValue::from_str(s.trim()).ok()) {
            headers.insert(header::IF_MODIFIED_SINCE, v);
        }

        let started = Instant::now();
        let mut res = self
            .client
            .get(raw_url)
            .headers(headers)
            .send()
            .await
            .map_err(|err| {
                self.record_transient_error(&host, kind);
                if err.is_timeout() {
                    PoliteError::Timeout
                } else {
                    PoliteError::Network
                }
            })?;
        let elapsed_ms = started.elapsed().as_millis() as u64;
        let status = res.status();
        let retry_after = res
            .headers()
            .get(header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(parse_retry_after);

        if status == StatusCode::NOT_MODIFIED {
            self.record_success(&host, kind, elapsed_ms);
            return Ok((PoliteFetchResult::NotModified { elapsed_ms }, waited_ms));
        }
        if status == StatusCode::NOT_FOUND {
            self.record_success(&host, kind, elapsed_ms);
            return Err(PoliteError::NotFound);
        }
        if status == StatusCode::TOO_MANY_REQUESTS {
            let pause = self.trip_circuit(&host, retry_after);
            return Err(PoliteError::RateLimited(Some(pause)));
        }
        if status == StatusCode::FORBIDDEN || status == StatusCode::SERVICE_UNAVAILABLE {
            let mut preview = Vec::new();
            while let Ok(Some(chunk)) = res.chunk().await {
                preview.extend_from_slice(&chunk);
                if preview.len() >= 4096 {
                    break;
                }
            }
            let head = String::from_utf8_lossy(&preview);
            if is_antibot(&head) {
                let pause = self.trip_circuit(&host, Some(retry_after.unwrap_or(180)));
                return Err(PoliteError::AntiBot(pause));
            }
            if status == StatusCode::SERVICE_UNAVAILABLE {
                let pause = self.trip_circuit(&host, retry_after);
                return Err(PoliteError::RateLimited(Some(pause)));
            }
            self.record_transient_error(&host, kind);
            return Err(PoliteError::Blocked);
        }
        if status.is_redirection() {
            return Err(PoliteError::Blocked);
        }
        if !status.is_success() {
            self.record_transient_error(&host, kind);
            return Err(PoliteError::Network);
        }
        let content_type = res
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        if let Some(ct) = content_type.as_deref() {
            let ct_lc = ct.to_ascii_lowercase();
            if !ct_lc.starts_with("text/html")
                && !ct_lc.starts_with("application/xhtml+xml")
                && !ct_lc.starts_with("text/plain")
            {
                return Err(PoliteError::InvalidContent);
            }
        }
        if res.content_length().is_some_and(|cl| cl > max_bytes as u64) {
            return Err(PoliteError::InvalidContent);
        }
        let resp_etag = res
            .headers()
            .get(header::ETAG)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty() && s.len() <= 200);
        let resp_last_mod = res
            .headers()
            .get(header::LAST_MODIFIED)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty() && s.len() <= 120);

        let mut data = Vec::new();
        while let Some(chunk) = res.chunk().await.map_err(|err| {
            self.record_transient_error(&host, kind);
            if err.is_timeout() {
                PoliteError::Timeout
            } else {
                PoliteError::Network
            }
        })? {
            if data.len() + chunk.len() > max_bytes {
                return Err(PoliteError::InvalidContent);
            }
            data.extend_from_slice(&chunk);
        }
        let html = String::from_utf8_lossy(&data).into_owned();
        if is_antibot(&html) {
            let pause = self.trip_circuit(&host, Some(180));
            return Err(PoliteError::AntiBot(pause));
        }
        self.record_success(&host, kind, elapsed_ms);
        Ok((
            PoliteFetchResult::Fresh {
                body: html,
                etag: resp_etag,
                last_modified: resp_last_mod,
                content_type,
                elapsed_ms,
            },
            waited_ms,
        ))
    }

    /// Fetches a remote media asset politely with Referer, conditional headers, and circuit breaker.
    pub async fn fetch_image(
        &self,
        raw_url: &str,
        referer: Option<&str>,
        etag: Option<&str>,
        last_modified: Option<&str>,
        max_bytes: usize,
    ) -> Result<PoliteFetchResult<Vec<u8>>, PoliteError> {
        let parsed = url::Url::parse(raw_url).map_err(|_| PoliteError::InvalidContent)?;
        let host = parsed.host_str().ok_or(PoliteError::InvalidContent)?.to_owned();
        let (_permit, _waited) = self.acquire_slot(&host, RequestKind::Media).await?;

        let mut headers = HeaderMap::new();
        headers.insert(header::ACCEPT, HeaderValue::from_static(ACCEPT_IMAGE));
        headers.insert(header::ACCEPT_LANGUAGE, HeaderValue::from_static(ACCEPT_LANG));
        headers.insert(
            header::HeaderName::from_static("sec-fetch-dest"),
            HeaderValue::from_static("image"),
        );
        headers.insert(
            header::HeaderName::from_static("sec-fetch-mode"),
            HeaderValue::from_static("no-cors"),
        );
        let fetch_site = match referer.and_then(|r| url::Url::parse(r).ok()) {
            Some(ref_u) if ref_u.host_str().is_some_and(|rh| rh.eq_ignore_ascii_case(&host)) => {
                "same-origin"
            }
            _ => "cross-site",
        };
        headers.insert(
            header::HeaderName::from_static("sec-fetch-site"),
            HeaderValue::from_static(fetch_site),
        );
        if let Some(ref_val) = referer.and_then(|r| HeaderValue::from_str(r).ok()) {
            headers.insert(header::REFERER, ref_val);
        }
        if let Some(v) = etag.and_then(|s| HeaderValue::from_str(s.trim()).ok()) {
            headers.insert(header::IF_NONE_MATCH, v);
        }
        if let Some(v) = last_modified.and_then(|s| HeaderValue::from_str(s.trim()).ok()) {
            headers.insert(header::IF_MODIFIED_SINCE, v);
        }

        let started = Instant::now();
        let mut res = self
            .client
            .get(raw_url)
            .headers(headers)
            .send()
            .await
            .map_err(|err| {
                self.record_transient_error(&host, RequestKind::Media);
                if err.is_timeout() {
                    PoliteError::Timeout
                } else {
                    PoliteError::Network
                }
            })?;
        let elapsed_ms = started.elapsed().as_millis() as u64;
        let status = res.status();
        let retry_after = res
            .headers()
            .get(header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(parse_retry_after);

        if status == StatusCode::NOT_MODIFIED {
            self.record_success(&host, RequestKind::Media, elapsed_ms);
            return Ok(PoliteFetchResult::NotModified { elapsed_ms });
        }
        if status == StatusCode::TOO_MANY_REQUESTS || status == StatusCode::SERVICE_UNAVAILABLE {
            let pause = self.trip_circuit(&host, retry_after);
            return Err(PoliteError::RateLimited(Some(pause)));
        }
        if !status.is_success() {
            return Err(if status == StatusCode::NOT_FOUND {
                PoliteError::NotFound
            } else {
                PoliteError::Blocked
            });
        }
        let content_type = res
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        if let Some(ct) = content_type.as_deref() {
            let ct_lc = ct.to_ascii_lowercase();
            if !ct_lc.starts_with("image/") && !ct_lc.starts_with("application/octet-stream") {
                return Err(PoliteError::InvalidContent);
            }
        }
        if res.content_length().is_some_and(|cl| cl > max_bytes as u64) {
            return Err(PoliteError::InvalidContent);
        }
        let resp_etag = res
            .headers()
            .get(header::ETAG)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty() && s.len() <= 200);
        let resp_last_mod = res
            .headers()
            .get(header::LAST_MODIFIED)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty() && s.len() <= 120);

        let mut data = Vec::new();
        while let Some(chunk) = res.chunk().await.map_err(|err| {
            self.record_transient_error(&host, RequestKind::Media);
            if err.is_timeout() {
                PoliteError::Timeout
            } else {
                PoliteError::Network
            }
        })? {
            if data.len() + chunk.len() > max_bytes {
                return Err(PoliteError::InvalidContent);
            }
            data.extend_from_slice(&chunk);
        }
        self.record_success(&host, RequestKind::Media, elapsed_ms);
        Ok(PoliteFetchResult::Fresh {
            body: data,
            etag: resp_etag,
            last_modified: resp_last_mod,
            content_type,
            elapsed_ms,
        })
    }
}

pub fn jitter_ms(min_ms: u64, max_ms: u64) -> u64 {
    if max_ms <= min_ms {
        return min_ms;
    }
    let mut buf = [0u8; 8];
    if getrandom::fill(&mut buf).is_err() {
        return min_ms + (max_ms - min_ms) / 2;
    }
    let span = max_ms - min_ms + 1;
    min_ms + (u64::from_le_bytes(buf) % span)
}

/// Parses `Retry-After` as integer seconds or IMF-fixdate (RFC 9110 §10.2.3).
pub fn parse_retry_after(raw: &str) -> Option<u64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(secs) = trimmed.parse::<u64>() {
        return Some(secs.clamp(1, MAX_RETRY_AFTER_SECS));
    }
    let target_unix = parse_imf_fixdate_unix(trimmed)?;
    let now_unix = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs() as i64;
    let delta = (target_unix - now_unix).max(1) as u64;
    Some(delta.min(MAX_RETRY_AFTER_SECS))
}

/// Zero-dependency parser for HTTP IMF-fixdate (`Wed, 21 Oct 2015 07:28:00 GMT`).
fn parse_imf_fixdate_unix(s: &str) -> Option<i64> {
    let rest = s.split_once(',').map(|(_, r)| r.trim()).unwrap_or(s.trim());
    let parts: Vec<&str> = rest.split_whitespace().collect();
    if parts.len() != 5 || !parts[4].eq_ignore_ascii_case("GMT") {
        return None;
    }
    let day: i64 = parts[0].parse().ok()?;
    let month: i64 = match parts[1].to_ascii_lowercase().as_str() {
        "jan" => 1,
        "feb" => 2,
        "mar" => 3,
        "apr" => 4,
        "may" => 5,
        "jun" => 6,
        "jul" => 7,
        "aug" => 8,
        "sep" => 9,
        "oct" => 10,
        "nov" => 11,
        "dec" => 12,
        _ => return None,
    };
    let year: i64 = parts[2].parse().ok()?;
    let mut hms = parts[3].split(':');
    let hour: i64 = hms.next()?.parse().ok()?;
    let min: i64 = hms.next()?.parse().ok()?;
    let sec: i64 = hms.next()?.parse().ok()?;
    if hms.next().is_some()
        || !(1970..=2100).contains(&year)
        || !(1..=31).contains(&day)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&min)
        || !(0..=60).contains(&sec)
    {
        return None;
    }
    // Howard Hinnant's civil-from-days inverse.
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * m + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + hour * 3_600 + min * 60 + sec)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_robots_and_crawl_delay() {
        let txt = r#"
User-agent: *
Disallow: /account/
Disallow: /cart
Allow: /cart/info
Crawl-delay: 2.5
# comment
User-agent: OtherBot
Disallow: /
"#;
        let rules = RobotsRules::parse(txt);
        assert_eq!(rules.crawl_delay_ms, Some(2500));
        assert!(!rules.is_allowed("/account/orders"));
        assert!(!rules.is_allowed("/cart"));
        assert!(rules.is_allowed("/cart/info"));
        assert!(rules.is_allowed("/author/mod1"));
    }

    #[test]
    fn parses_retry_after_seconds_and_http_date() {
        assert_eq!(parse_retry_after("45"), Some(45));
        assert_eq!(parse_retry_after("99999"), Some(MAX_RETRY_AFTER_SECS));
        assert!(parse_imf_fixdate_unix("Wed, 21 Oct 2026 07:28:00 GMT").is_some());
        assert!(parse_imf_fixdate_unix("invalid").is_none());
    }
}
