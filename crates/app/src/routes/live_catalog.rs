// Public pages only, fixed HTTPS allowlist, no redirects, cookies or marketplace credentials.
use super::{
    auth::require_same_origin,
    media::{clean_listing_html as clean_editor_html, seller_id},
};
use crate::{error::AppError, state::AppState};
use axum::{
    Json,
    extract::State,
    http::{HeaderMap, HeaderValue},
    response::{
        Sse,
        sse::{Event, KeepAlive},
    },
};
use futures_util::stream;
use serde_json::{Value, json};
use std::convert::Infallible;
use uuid::Uuid;

const LIVE_ROOT: &str = "https://liveopencart.ru/";
const PRODELO_ROOT: &str = "https://prodelo.biz/";
const OCF_PROFILE_ROOT: &str = "https://opencartforum.com/profile/";
const OCCOM_MEMBER_ROOT: &str =
    "https://www.opencart.com/index.php?route=marketplace/extension&filter_member=";
const LIVE_BATCH_LIMIT: usize = 120;
const LIVE_QUICK_LIMIT: usize = 20;
const LIVE_MAX_PAGES: u8 = 8;
const LIVE_QUICK_PAGES: u8 = 2;
const MAX_HTML_BYTES: usize = 1_500_000;

const LIVE_RESERVED_ROOTS: &[&str] = &[
    "opencart-moduli-shablony",
    "cart",
    "checkout",
    "login",
    "register",
    "account",
    "search",
    "blog",
    "news",
    "info",
    "information",
    "contact",
    "privacy",
    "terms",
    "support",
    "compare",
    "wishlist",
    "index.php",
    "image",
];

const PRODELO_RESERVED_ROOTS: &[&str] = &[
    "cart",
    "checkout",
    "login",
    "register",
    "simpleregister",
    "account",
    "search",
    "blog",
    "news",
    "info",
    "information",
    "contact",
    "contacts",
    "faq",
    "privacy",
    "terms",
    "terms-dlya-avtorov",
    "warranty",
    "vashi-obzory-na-nashem-kanale",
    "payment",
    "support",
    "specials",
    "partnerskaya-programma",
    "compare",
    "wishlist",
    "moduli",
    "moduli-opencart",
    "shablony",
    "shabloni-opencart",
    "uslugi",
    "uslugi-opencart",
    "gotoviy-internet-magazin-opencart",
    "services",
    "index.php",
    "developers",
    "avtory",
    "authors",
    "brands",
    "image",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SourceKind {
    LiveOpenCart,
    ProDelo,
    OpenCartForum,
    OpenCartCom,
}

impl SourceKind {
    fn label(self) -> &'static str {
        match self {
            Self::LiveOpenCart => "LiveOpenCart",
            Self::ProDelo => "ProDelo",
            Self::OpenCartForum => "OpenCartForum",
            Self::OpenCartCom => "OpenCart.com",
        }
    }

    fn root(self) -> &'static str {
        match self {
            Self::LiveOpenCart => LIVE_ROOT,
            Self::ProDelo => PRODELO_ROOT,
            Self::OpenCartForum => "https://opencartforum.com/",
            Self::OpenCartCom => "https://www.opencart.com/",
        }
    }
}

static LIMIT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
static ACTIVE_SELLERS: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<Uuid>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashSet::new()));

struct SellerGuard(Uuid);

impl SellerGuard {
    fn acquire(seller: Uuid) -> Option<Self> {
        let mut active = ACTIVE_SELLERS.lock().unwrap_or_else(|e| e.into_inner());
        if active.insert(seller) {
            Some(Self(seller))
        } else {
            None
        }
    }
}

impl Drop for SellerGuard {
    fn drop(&mut self) {
        let mut active = ACTIVE_SELLERS.lock().unwrap_or_else(|e| e.into_inner());
        active.remove(&self.0);
    }
}

fn valid_handle(p: &str, max_len: usize) -> bool {
    (2..=max_len).contains(&p.len())
        && p.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
        && p != ".."
        && !p.contains("..")
}

fn valid_occom_member(p: &str, max_len: usize) -> bool {
    if !(2..=max_len).contains(&p.len())
        || p == ".."
        || p.contains("..")
        || p.starts_with("%20")
        || p.ends_with("%20")
        || p.contains("%20%20")
    {
        return false;
    }
    let bytes = p.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if bytes.get(i..i + 3) == Some(b"%20") {
                i += 3;
                continue;
            }
            return false;
        }
        if bytes[i].is_ascii_alphanumeric() || b"_-.".contains(&bytes[i]) {
            i += 1;
        } else {
            return false;
        }
    }
    true
}

fn decode_occom_member(encoded: &str) -> String {
    encoded.replace("%20", " ")
}

fn detect_profile(s: &str) -> Option<SourceKind> {
    if let Some(p) = s.strip_prefix(LIVE_ROOT) {
        if valid_handle(p, 80) && !LIVE_RESERVED_ROOTS.contains(&p.to_ascii_lowercase().as_str()) {
            return Some(SourceKind::LiveOpenCart);
        }
    } else if let Some(rest) = s.strip_prefix(PRODELO_ROOT) {
        let parts: Vec<&str> = rest.split('/').collect();
        match parts.as_slice() {
            [handle]
                if valid_handle(handle, 80)
                    && !PRODELO_RESERVED_ROOTS.contains(&handle.to_ascii_lowercase().as_str()) =>
            {
                return Some(SourceKind::ProDelo);
            }
            [section, handle]
                if matches!(*section, "developers" | "avtory" | "authors" | "brands")
                    && valid_handle(handle, 80) =>
            {
                return Some(SourceKind::ProDelo);
            }
            _ => {}
        }
    } else if let Some(p) = s.strip_prefix(OCF_PROFILE_ROOT) {
        if valid_handle(p, 100) {
            return Some(SourceKind::OpenCartForum);
        }
    } else if let Some(p) = s.strip_prefix(OCCOM_MEMBER_ROOT) {
        if valid_occom_member(p, 96) {
            return Some(SourceKind::OpenCartCom);
        }
    }
    None
}

fn profile(s: &str) -> bool {
    detect_profile(s).is_some()
}

fn same_canonical_host(candidate: &str, expected: &str) -> bool {
    let cand = candidate.to_ascii_lowercase();
    let exp = expected.to_ascii_lowercase();
    cand == exp
        || (exp == "liveopencart.ru" && cand == "www.liveopencart.ru")
        || (exp == "prodelo.biz" && cand == "www.prodelo.biz")
        || (exp == "opencartforum.com" && cand == "www.opencartforum.com")
        || (exp == "www.opencart.com" && cand == "opencart.com")
}

fn resolve_on_origin(root: &str, raw: &str) -> Option<url::Url> {
    let base = url::Url::parse(root).ok()?;
    let mut joined = base.join(raw.trim()).ok()?;
    if !matches!(joined.scheme(), "https" | "http") || joined.port().is_some() {
        return None;
    }
    let exp_host = base.host_str()?;
    let cand_host = joined.host_str()?;
    if !same_canonical_host(cand_host, exp_host) {
        return None;
    }
    let _ = joined.set_scheme("https");
    let _ = joined.set_host(Some(exp_host));
    Some(joined)
}

fn normalize_owner_href(root: &str, raw: &str) -> Option<String> {
    let mut joined = resolve_on_origin(root, raw)?;
    joined.set_query(None);
    joined.set_fragment(None);
    let path = joined.path().trim_end_matches('/').to_owned();
    joined.set_path(&path);
    Some(joined.to_string().to_ascii_lowercase())
}

fn fnv1a64(input: &str) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in input.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn canonical_video_url(raw: &str) -> Option<String> {
    crate::services::video_embed::parse_video_embed(raw).map(|v| v.original_url)
}

fn push_unique_video(out: &mut Vec<String>, raw: &str) {
    if out.len() >= 12 {
        return;
    }
    if let Some(clean) = canonical_video_url(raw) {
        if !out.iter().any(|existing| existing == &clean) {
            out.push(clean);
        }
    }
}

fn extract_all_video_urls(doc: &dom_query::Document, scope: &str) -> Vec<String> {
    let mut out = Vec::new();
    for sel in scope.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        for node in doc.select(&format!("{sel} iframe")).iter() {
            if let Some(raw) = node.attr("src") {
                push_unique_video(&mut out, &raw);
            }
            if let Some(raw) = node.attr("data-src") {
                push_unique_video(&mut out, &raw);
            }
        }
        for node in doc.select(&format!("{sel} a[href]")).iter() {
            if let Some(raw) = node.attr("href") {
                push_unique_video(&mut out, &raw);
            }
        }
        let plain = doc.select(sel).text().to_string();
        for token in plain.split_whitespace() {
            let trimmed = token.trim_matches(|c: char| {
                matches!(c, '(' | ')' | '[' | ']' | '<' | '>' | '"' | '\'' | ',' | ';' | '.')
            });
            if trimmed.contains("://") || trimmed.starts_with("//") {
                push_unique_video(&mut out, trimmed);
            }
        }
    }
    out
}

fn trim_title_to_limit(raw: &str, max_chars: usize) -> (String, bool) {
    let trimmed = raw.trim();
    if trimmed.chars().count() <= max_chars {
        return (trimmed.to_owned(), false);
    }
    let slice: String = trimmed.chars().take(max_chars).collect();
    let cut = match slice.rfind(' ') {
        Some(pos) if pos >= max_chars / 2 => slice[..pos].trim_end_matches([' ', ',', ';', ':', '-', '—', '–', '(']).to_owned(),
        _ => slice.trim_end().to_owned(),
    };
    (cut, true)
}

fn strip_zero_width(raw: &str) -> String {
    raw.chars()
        .filter(|c| !matches!(c, '\u{200b}' | '\u{200c}' | '\u{200d}' | '\u{feff}' | '\u{00ad}'))
        .collect()
}

fn is_legacy_spec_token(val: &str) -> bool {
    let v = strip_zero_width(val).trim().to_lowercase();
    v.contains(" 1.5")
        || v.ends_with(" 1.5")
        || v.starts_with("1.5.")
        || v.contains(" 2.0")
        || v.starts_with("2.0.")
        || v.contains(" 2.2")
        || v.starts_with("2.2.")
        || v.starts_with("maxystore")
        || v == "php 5.3"
        || v == "php 5.4"
        || v == "php 5.5"
        || v.starts_with("php 5.3.")
        || v.starts_with("php 5.4.")
        || v.starts_with("php 5.5.")
}

fn decode_basic_entities(raw: &str) -> String {
    raw.replace("&nbsp;", " ")
        .replace("&#160;", " ")
        .replace("&quot;", "\"")
        .replace("&#34;", "\"")
        .replace("&#39;", "'")
        .replace("&#x27;", "'")
        .replace("&apos;", "'")
        .replace("&laquo;", "«")
        .replace("&#171;", "«")
        .replace("&raquo;", "»")
        .replace("&#187;", "»")
        .replace("&mdash;", "—")
        .replace("&#8212;", "—")
        .replace("&ndash;", "–")
        .replace("&#8211;", "–")
        .replace("&hellip;", "…")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

const MAX_REMOTE_IMAGE_BYTES: usize = 8 * 1024 * 1024;
const ALLOWED_IMAGE_EXTS: &[&str] = &[".jpg", ".jpeg", ".png", ".webp", ".gif", ".avif"];

const BLOCKED_IMAGE_FRAGMENTS: &[&str] = &[
    "/paymetod/",
    "/stickers/",
    "/flags/",
    "/banners/",
    "/avatars/",
    "/articles/",
    "/logo/",
    "/emoticons/",
    "/profile/",
    "/adaptive/",
    "logoru",
    "logo_ny",
    "favicon",
];

fn normalize_remote_image_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("https:////") {
        format!("https://{rest}")
    } else if let Some(rest) = trimmed.strip_prefix("http:////") {
        format!("https://{rest}")
    } else if let Some(rest) = trimmed.strip_prefix("//") {
        format!("https://{rest}")
    } else {
        trimmed.to_owned()
    }
}

pub(crate) fn is_allowed_image_url(raw: &str) -> bool {
    let normalized = normalize_remote_image_url(raw);
    let trimmed = normalized.as_str();
    if trimmed.len() < 24
        || trimmed.len() > 500
        || trimmed.contains(['?', '#'])
        || trimmed.contains("..")
        || trimmed.chars().any(char::is_control)
    {
        return false;
    }
    let allowed_prefix = trimmed.starts_with("https://liveopencart.ru/image/data/")
        || trimmed.starts_with("https://liveopencart.ru/image/catalog/")
        || trimmed.starts_with("https://liveopencart.ru/image/cache/data/")
        || trimmed.starts_with("https://liveopencart.ru/image/cache/catalog/")
        || trimmed.starts_with("https://prodelo.biz/image/catalog/")
        || trimmed.starts_with("https://prodelo.biz/image/data/")
        || trimmed.starts_with("https://prodelo.biz/image/cache/catalog/")
        || trimmed.starts_with("https://prodelo.biz/image/cache/data/")
        || trimmed.starts_with("https://image.opencart.com/cache/")
        || trimmed.starts_with("https://image.opencart.com/original/")
        || trimmed.starts_with("https://opencartforum.com/uploads/");
    if !allowed_prefix {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if BLOCKED_IMAGE_FRAGMENTS.iter().any(|frag| lower.contains(frag)) {
        return false;
    }
    ALLOWED_IMAGE_EXTS.iter().any(|ext| lower.ends_with(ext))
}

fn extract_cache_dimensions(url: &str) -> Option<(u32, u32)> {
    let lower = url.to_ascii_lowercase();
    if !lower.contains("/image/cache/") && !lower.contains("image.opencart.com/cache/") {
        return None;
    }
    let dot = lower.rfind('.')?;
    let stem = &lower[..dot];
    let filename = stem.rsplit('/').next().unwrap_or(stem);
    // Match -<W>x<H> either at the end (OpenCart / OpenCart.com -resize-500x500),
    // with LiveOpenCart -800x800no-webp, or ProDelo -160x160-png9-alpha-v2-png-q90-alpha-v3
    for token in filename.split('-').skip(1) {
        if let Some((w_str, h_raw)) = token.split_once('x') {
            let h_str = h_raw.strip_suffix("no").unwrap_or(h_raw);
            if !w_str.is_empty()
                && !h_str.is_empty()
                && w_str.len() <= 5
                && h_str.len() <= 5
                && w_str.bytes().all(|b| b.is_ascii_digit())
                && h_str.bytes().all(|b| b.is_ascii_digit())
            {
                if let (Ok(w), Ok(h)) = (w_str.parse::<u32>(), h_str.parse::<u32>()) {
                    return Some((w, h));
                }
            }
        }
    }
    None
}

fn is_tiny_cache_thumbnail(url: &str) -> bool {
    extract_cache_dimensions(url).is_some_and(|(w, h)| w < 120 || h < 120)
}

fn has_valid_image_magic(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\xff\xd8\xff")
        || bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        || bytes.starts_with(b"GIF87a")
        || bytes.starts_with(b"GIF89a")
        || (bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP"))
        || (bytes.get(4..8) == Some(b"ftyp")
            && bytes
                .get(8..12)
                .is_some_and(|b| matches!(b, b"avif" | b"avis")))
}

pub(crate) async fn fetch_allowlisted_image_polite(
    state: &AppState,
    url: &str,
    referer: Option<&str>,
    etag: Option<&str>,
    last_modified: Option<&str>,
) -> Result<Option<(Vec<u8>, Option<String>, Option<String>)>, crate::services::polite_http::PoliteError> {
    use crate::services::polite_http::PoliteFetchResult;
    let normalized = normalize_remote_image_url(url);
    if !is_allowed_image_url(&normalized) {
        return Ok(None);
    }
    let safe_url = normalized.replace(' ', "%20");
    match state
        .polite_http
        .fetch_image(&safe_url, referer, etag, last_modified, MAX_REMOTE_IMAGE_BYTES)
        .await?
    {
        PoliteFetchResult::NotModified { .. } => Ok(None),
        PoliteFetchResult::Fresh {
            body,
            etag,
            last_modified,
            ..
        } => {
            if body.len() < 32 || !has_valid_image_magic(&body) {
                return Ok(None);
            }
            Ok(Some((body, etag, last_modified)))
        }
    }
}

pub(crate) fn image_dedupe_key(url: &str) -> String {
    let lower = normalize_remote_image_url(url).to_ascii_lowercase();
    let without_cache = lower
        .replace("/image/cache/data/", "/image/data/")
        .replace("/image/cache/catalog/", "/image/catalog/")
        .replace("image.opencart.com/cache/", "image.opencart.com/original/");
    let Some(dot) = without_cache.rfind('.') else {
        return without_cache;
    };
    let stem = &without_cache[..dot];
    let slash = stem.rfind('/').map(|i| i + 1).unwrap_or(0);
    let prefix = &stem[..slash];
    let filename = &stem[slash..];
    // OpenCart.com cache filenames: <hash>-resize-500x500 -> <hash>
    if let Some(pos) = filename.find("-resize-") {
        let rest = &filename[pos + 8..];
        if let Some((w, h)) = rest.split_once('x') {
            if !w.is_empty()
                && !h.is_empty()
                && w.bytes().all(|b| b.is_ascii_digit())
                && h.bytes().all(|b| b.is_ascii_digit())
            {
                return format!("{prefix}{}", &filename[..pos]);
            }
        }
    }
    // Strip OpenCart / LiveOpenCart / ProDelo thumbnail dimensions like -500x500, -800x800no-webp,
    // or -1280x1280-png9-alpha-v2-png-q90-alpha-v3
    let bytes = filename.as_bytes();
    for i in 0..bytes.len() {
        if bytes[i] == b'-' {
            let tail = &filename[i + 1..];
            let next_seg = tail.split('-').next().unwrap_or(tail);
            if let Some((w, h_raw)) = next_seg.split_once('x') {
                let h = h_raw.strip_suffix("no").unwrap_or(h_raw);
                if !w.is_empty()
                    && !h.is_empty()
                    && w.len() <= 5
                    && h.len() <= 5
                    && w.bytes().all(|b| b.is_ascii_digit())
                    && h.bytes().all(|b| b.is_ascii_digit())
                {
                    return format!("{prefix}{}", &filename[..i]);
                }
            }
        }
    }
    stem.to_owned()
}

fn resolve_image_candidate(root: &str, raw: &str) -> Option<String> {
    let normalized = normalize_remote_image_url(raw);
    if normalized.starts_with("https://image.opencart.com/") {
        return Some(normalized);
    }
    resolve_on_origin(root, &normalized).map(|u| u.to_string())
}

fn collect_high_res_images(doc: &dom_query::Document, root: &str, max_items: usize) -> Vec<String> {
    let mut ordered: Vec<(u8, String)> = Vec::new();
    // Priority 0: explicit product lightbox / gallery full-size links (never bare .image which hits related products & blog widgets)
    for node in doc
        .select("a.lightbox-image[href], a[data-fancybox='gallery'][href], a[data-lightbox='lightbox-thumbnail'][href], .product-info .image a[href], #image-additional a[href], .image-additional a[href], .thumbnails a[href], .product-images a[href], a.thumbnail[href], .cFileScreenshots a[href], a.ipsAttachLink_image[href]")
        .iter()
    {
        if let Some(raw) = node.attr("href") {
            if let Some(s) = resolve_image_candidate(root, &raw) {
                if is_allowed_image_url(&s) && !is_tiny_cache_thumbnail(&s) {
                    let prio = if s.contains("/image/cache/") || s.contains("image.opencart.com/cache/") {
                        1
                    } else {
                        0
                    };
                    ordered.push((prio, s));
                }
            }
        }
    }
    // Priority 2: main product image (#image), gallery, OpenCart.com cover (.well img), and description images
    for node in doc
        .select("img#image, .product-info .image img, #image-additional img, .image-additional img, .thumbnails img, .product-images img, #marketplace-extension-info .col-md-8 .well img, .cFileScreenshots img, #tab-description img")
        .iter()
    {
        for attr_name in ["data-zoom-image", "data-src", "src"] {
            if let Some(raw) = node.attr(attr_name) {
                if let Some(s) = resolve_image_candidate(root, &raw) {
                    if is_allowed_image_url(&s) && !is_tiny_cache_thumbnail(&s) {
                        let prio = if s.contains("/image/cache/") || s.contains("image.opencart.com/cache/") {
                            3
                        } else {
                            2
                        };
                        ordered.push((prio, s));
                    }
                }
            }
        }
    }
    ordered.sort_by_key(|(prio, _)| *prio);
    let mut seen_keys = std::collections::HashSet::new();
    let mut out = Vec::new();
    for (_, url) in ordered {
        let key = image_dedupe_key(&url);
        if seen_keys.insert(key) {
            out.push(url);
            if out.len() >= max_items {
                break;
            }
        }
    }
    out
}

fn extract_breadcrumb_hint(doc: &dom_query::Document) -> String {
    doc.select(".breadcrumb a, ul.breadcrumb li, .breadcrumbs a")
        .iter()
        .map(|n| n.text().split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|t| {
            !t.is_empty()
                && !matches!(
                    t.to_lowercase().as_str(),
                    "главная" | "home" | "модули" | "каталог" | "prodelo" | "opencart"
                )
        })
        .take(5)
        .collect::<Vec<_>>()
        .join(" ")
}

fn extract_faq_pairs(doc: &dom_query::Document) -> Vec<(String, String)> {
    let mut pairs: Vec<(String, String)> = Vec::new();
    let mut seen_q = std::collections::HashSet::new();
    let mut push_pair = |pairs: &mut Vec<(String, String)>, raw_q: &str, raw_a: &str| {
        if pairs.len() >= 12 {
            return;
        }
        let q: String = decode_basic_entities(raw_q)
            .chars()
            .filter(|c| !c.is_control())
            .take(160)
            .collect();
        let a: String = decode_basic_entities(raw_a)
            .replace('\0', "")
            .chars()
            .take(2_000)
            .collect();
        let q = q.trim().to_owned();
        let a = a.trim().to_owned();
        if q.chars().count() >= 6 && a.chars().count() >= 6 && seen_q.insert(q.to_lowercase()) {
            pairs.push((q, a));
        }
    };

    // 1. Dedicated <details><summary> blocks inside FAQ or description
    for details in doc
        .select("#tab-faq details, .faq details, #tab-description details")
        .iter()
    {
        let q = details.select("summary").text().to_string();
        let full = details.text().to_string();
        let a = full.replacen(&q, "", 1);
        push_pair(&mut pairs, &q, &a);
    }

    // 2. Definition lists <dl><dt>/<dd> inside #tab-faq or .faq
    for dl in doc.select("#tab-faq dl, .faq dl, #tab-description dl.faq").iter() {
        let dts: Vec<String> = dl.select("dt").iter().map(|n| n.text().to_string()).collect();
        let dds: Vec<String> = dl.select("dd").iter().map(|n| n.text().to_string()).collect();
        for (q, a) in dts.into_iter().zip(dds.into_iter()) {
            push_pair(&mut pairs, &q, &a);
        }
    }

    // 3. Dedicated .faq-item / #tab-faq blocks
    for item in doc.select("#tab-faq .faq-item, .faq-list .faq-item, [itemtype*='Question']").iter() {
        let q = item
            .select(".faq-question, .question, [itemprop='name'], h3, h4, strong")
            .iter()
            .next()
            .map(|n| n.text().to_string())
            .unwrap_or_default();
        let a = item
            .select(".faq-answer, .answer, [itemprop='text'], p")
            .iter()
            .next()
            .map(|n| n.text().to_string())
            .unwrap_or_default();
        push_pair(&mut pairs, &q, &a);
    }

    // 4. Inline "Вопрос: ... Ответ: ..." pairs inside #tab-description or #tab-faq
    if pairs.is_empty() {
        let raw_text = doc
            .select("#tab-faq, #tab-description")
            .iter()
            .map(|n| n.text().to_string())
            .collect::<Vec<_>>()
            .join("\n");
        let lines: Vec<&str> = raw_text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
        let mut i = 0;
        while i + 1 < lines.len() && pairs.len() < 12 {
            let lc = lines[i].to_lowercase();
            if lc.starts_with("вопрос:") || lc.starts_with("в:") || lc.starts_with("q:") {
                let q = lines[i]
                    .split_once(':')
                    .map(|(_, rest)| rest.trim())
                    .unwrap_or(lines[i]);
                let next_lc = lines[i + 1].to_lowercase();
                if next_lc.starts_with("ответ:") || next_lc.starts_with("о:") || next_lc.starts_with("a:") {
                    let a = lines[i + 1]
                        .split_once(':')
                        .map(|(_, rest)| rest.trim())
                        .unwrap_or(lines[i + 1]);
                    push_pair(&mut pairs, q, a);
                    i += 2;
                    continue;
                }
            }
            i += 1;
        }
    }

    pairs
}

fn is_iso_or_ru_date(tok: &str) -> bool {
    let t = tok.trim().trim_end_matches([':', '-', '—', '–', ',', ';']);
    t.len() == 10
        && t.bytes().filter(|b| *b == b'.' || *b == b'-').count() == 2
        && t.bytes().all(|b| b.is_ascii_digit() || b == b'.' || b == b'-')
}

fn html_to_lines(raw_html: &str) -> Vec<String> {
    let mut with_breaks = String::with_capacity(raw_html.len());
    let mut chars = raw_html.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '<' {
            let mut tag = String::new();
            for t in chars.by_ref() {
                if t == '>' {
                    break;
                }
                if tag.len() < 40 {
                    tag.push(t.to_ascii_lowercase());
                }
            }
            let name = tag.trim().split_whitespace().next().unwrap_or_default();
            if matches!(
                name,
                "br" | "br/" | "/p" | "/li" | "/div" | "/h1" | "/h2" | "/h3" | "/h4" | "/h5" | "/h6" | "/tr"
            ) {
                with_breaks.push('\n');
            } else {
                with_breaks.push(' ');
            }
        } else {
            with_breaks.push(ch);
        }
    }
    with_breaks
        .lines()
        .map(decode_basic_entities)
        .filter(|l| !l.is_empty())
        .collect()
}

fn parse_version_heading(line: &str) -> Option<(String, String)> {
    let trimmed = line
        .trim()
        .trim_start_matches(['#', '*', '-', '•', '[', ' '])
        .trim();
    if trimmed.len() < 2 || trimmed.len() > 100 {
        return None;
    }
    let lowered_orig = trimmed.to_lowercase();
    // ProDelo #tab-modification heading: "Обновление от 28.12.2022" or "Обновление 28.12.2022"
    if let Some(after_upd) = lowered_orig
        .strip_prefix("обновление от ")
        .or_else(|| lowered_orig.strip_prefix("обновление "))
        .or_else(|| lowered_orig.strip_prefix("update "))
    {
        if let Some(tok) = after_upd
            .split([' ', '(', ')', '[', ']', '—', '–'])
            .find(|t| is_iso_or_ru_date(t))
        {
            let clean_date = tok
                .trim()
                .trim_end_matches([':', '-', '—', '–', ',', ';'])
                .to_owned();
            return Some((clean_date.clone(), clean_date));
        }
    }
    // Date-first heading like "10.07.2025:" or "2025-07-10"
    let first_tok = trimmed
        .split([' ', '(', ')', '[', ']', '—', '–'])
        .next()
        .unwrap_or_default();
    if is_iso_or_ru_date(first_tok) {
        let clean_date = first_tok
            .trim()
            .trim_end_matches([':', '-', '—', '–', ',', ';'])
            .to_owned();
        return Some((clean_date.clone(), clean_date));
    }
    let lowered = lowered_orig;
    let has_ver_prefix = lowered.starts_with("версия ")
        || lowered.starts_with("version ")
        || lowered.starts_with("релиз ")
        || lowered.starts_with('v');
    let rest = lowered
        .strip_prefix("версия ")
        .or_else(|| lowered.strip_prefix("version "))
        .or_else(|| lowered.strip_prefix("релиз "))
        .or_else(|| lowered.strip_prefix('v'))
        .unwrap_or(&lowered)
        .trim_start_matches([' ', '[']);
    let mut ver = String::new();
    for ch in rest.chars() {
        if ch.is_ascii_digit() || ch == '.' {
            ver.push(ch);
        } else {
            break;
        }
    }
    let ver = ver.trim_matches('.');
    if ver.is_empty() || ver.len() > 20 {
        return None;
    }
    if !ver.contains('.') {
        // Allow single major version like "v5" or "Версия 5" only when explicitly prefixed and concise
        let trailing = rest[ver.len()..].trim();
        if !has_ver_prefix
            || ver.len() > 2
            || (!trailing.is_empty() && !trailing.starts_with(['(', '[', ']', ':', '-', '—', '–']))
        {
            return None;
        }
    }
    let date = trimmed
        .split(['(', ')', '[', ']', '—', '–', ' '])
        .find(|tok| is_iso_or_ru_date(tok))
        .map(|tok| tok.trim().trim_end_matches([':', '-', '—', '–', ',', ';']).to_owned())
        .unwrap_or_default();
    Some((ver.to_owned(), date))
}

fn extract_changelog(doc: &dom_query::Document, selector: &str) -> (Vec<Value>, String, String) {
    let mut lines: Vec<String> = Vec::new();
    for node in doc.select(selector).iter() {
        lines.extend(html_to_lines(&node.inner_html()));
    }
    if lines.is_empty() {
        let plain = doc.select(selector).text().to_string();
        for raw in plain.lines() {
            let clean = decode_basic_entities(raw);
            if !clean.is_empty() {
                lines.push(clean);
            }
        }
    }

    let mut entries: Vec<(String, String, Vec<String>)> = Vec::new();
    for line in &lines {
        if let Some((ver, date)) = parse_version_heading(line) {
            if entries.len() >= 20 {
                break;
            }
            entries.push((ver, date, Vec::new()));
        } else if let Some((_, _, notes)) = entries.last_mut() {
            if notes.len() < 12 {
                notes.push(line.chars().take(400).collect());
            }
        }
    }

    if entries.is_empty() && !lines.is_empty() {
        let joined: Vec<String> = lines.iter().take(10).cloned().collect();
        entries.push(("История".into(), String::new(), joined));
    }

    let mut md_parts = Vec::new();
    let mut json_entries = Vec::new();
    for (ver, date, notes) in &entries {
        let title_ver = if ver == "История" {
            "История изменений".to_owned()
        } else if ver == date && !date.is_empty() {
            date.clone()
        } else if date.is_empty() {
            format!("v{ver}")
        } else {
            format!("v{ver} ({date})")
        };
        let bullets = if notes.is_empty() {
            "- Обновление версии".to_owned()
        } else {
            notes
                .iter()
                .map(|n| format!("- {}", n.trim_start_matches(['-', '•', '*', ' '])))
                .collect::<Vec<_>>()
                .join("\n")
        };
        md_parts.push(format!("## {title_ver}\n{bullets}"));
        json_entries.push(json!({
            "version": ver,
            "date": date,
            "notes": notes,
        }));
    }

    let changelog_md: String = md_parts.join("\n\n").chars().take(16_000).collect();
    let summary_changes: String = lines.join(" ").chars().take(500).collect();
    (json_entries, changelog_md, summary_changes)
}

fn suggest_category_hint(title: &str, summary: &str) -> &'static str {
    let hay = format!("{title} {summary}").to_lowercase();
    if ["юkassa", "юкасс", "t-bank", "т-банк", "cloudpayments", "сбп", "54-фз", "эквайринг", "оплат", "robokassa", "сбер"]
        .iter()
        .any(|k| hay.contains(k))
    {
        "Оплата и 54-ФЗ"
    } else if ["сдэк", "cdek", "почта", "пвз", "доставк", "boxberry", "яндекс доставк", "деловые линии", "курьер"]
        .iter()
        .any(|k| hay.contains(k))
    {
        "Доставка и СДЭК"
    } else if ["кэш", "cache", "webp", "avif", "pagespeed", "ускорен", "lcp", "турбо", "оптимизац"]
        .iter()
        .any(|k| hay.contains(k))
    {
        "Скорость и кэш"
    } else if ["seo", "indexnow", "индекс", "sitemap", "чпу", "мета", "микроразметк", "canonical", "schema"]
        .iter()
        .any(|k| hay.contains(k))
    {
        "SEO и индексация"
    } else if ["1с", "1c", "ozon", "wildberries", "яндекс маркет", "yml", "xml", "excel", "прайс", "фид", "обмен", "склад"]
        .iter()
        .any(|k| hay.contains(k))
    {
        "Обмен и маркетплейсы"
    } else if ["passkey", "яндекс id", "vk id", "авторизац", "вход", "безопасност", "капча", "sms"]
        .iter()
        .any(|k| hay.contains(k))
    {
        "Авторизация и безопасность"
    } else {
        ""
    }
}

fn parse_rub_digits(raw: &str) -> Option<String> {
    let cleaned = raw.replace(['₽', ' ', '\u{00a0}', '\u{202f}'], "");
    let mut out = String::new();
    let mut dot_seen = false;
    for ch in cleaned.chars() {
        if ch.is_ascii_digit() {
            out.push(ch);
        } else if (ch == '.' || ch == ',') && !dot_seen && !out.is_empty() {
            out.push('.');
            dot_seen = true;
        } else if !out.is_empty() {
            break;
        }
    }
    let trimmed = out.trim_end_matches('.');
    if trimmed.is_empty() {
        return None;
    }
    super::seller_products::amount(trimmed).map(|_| trimmed.to_owned())
}

fn pagination_pages(kind: SourceKind, html: &str, owner: &str) -> Vec<String> {
    let doc = dom_query::Document::from(html);
    let owner_lc = owner.trim_end_matches('/').to_ascii_lowercase();
    let mut pages = std::collections::BTreeSet::new();
    for a in doc
        .select(".pagination a[href], .links a[href], .ipsPagination a[href], nav a[href]")
        .iter()
    {
        let Some(raw) = a.attr("href") else {
            continue;
        };
        let Some(url) = resolve_on_origin(kind.root(), &raw) else {
            continue;
        };
        match kind {
            SourceKind::LiveOpenCart | SourceKind::ProDelo => {
                if normalize_owner_href(kind.root(), url.as_str()).as_deref()
                    != Some(owner_lc.as_str())
                {
                    continue;
                }
                for (k, v) in url.query_pairs() {
                    if k == "page" {
                        if let Ok(n) = v.parse::<u8>() {
                            if (2..=LIVE_MAX_PAGES).contains(&n) {
                                pages.insert(n);
                            }
                        }
                    }
                }
            }
            SourceKind::OpenCartCom => {
                if url.path() != "/index.php" {
                    continue;
                }
                let Some(expected_member) = owner.strip_prefix(OCCOM_MEMBER_ROOT) else {
                    continue;
                };
                let expected_decoded = decode_occom_member(expected_member);
                let mut route_ok = false;
                let mut member_ok = false;
                let mut page_num: Option<u8> = None;
                for (k, v) in url.query_pairs() {
                    match k.as_ref() {
                        "route" if v == "marketplace/extension" => route_ok = true,
                        "filter_member"
                            if v.eq_ignore_ascii_case(&expected_decoded)
                                || v.eq_ignore_ascii_case(expected_member) =>
                        {
                            member_ok = true;
                        }
                        "page" => {
                            if let Ok(n) = v.parse::<u8>() {
                                if (2..=LIVE_MAX_PAGES).contains(&n) {
                                    page_num = Some(n);
                                }
                            }
                        }
                        _ => {}
                    }
                }
                if route_ok && member_ok {
                    if let Some(n) = page_num {
                        pages.insert(n);
                    }
                }
            }
            SourceKind::OpenCartForum => {
                let expected_prefix = format!("{owner_lc}/content/page/");
                let path_lc = normalize_owner_href(kind.root(), url.as_str()).unwrap_or_default();
                if let Some(rest) = path_lc.strip_prefix(&expected_prefix) {
                    if let Ok(n) = rest.trim_matches('/').parse::<u8>() {
                        if (2..=LIVE_MAX_PAGES).contains(&n) {
                            pages.insert(n);
                        }
                    }
                }
            }
        }
    }
    pages
        .into_iter()
        .map(|n| match kind {
            SourceKind::LiveOpenCart | SourceKind::ProDelo => format!("{owner}?page={n}"),
            SourceKind::OpenCartCom => format!("{owner}&page={n}"),
            SourceKind::OpenCartForum => format!("{owner}/content/page/{n}/?type=downloads_file"),
        })
        .collect()
}

fn links_raw(html: &str, cap: usize) -> Vec<String> {
    let doc = dom_query::Document::from(html);
    let mut result = Vec::new();
    for link in doc
        .select(".product-thumb .name a, .product-thumb .caption a, .product-thumb h4 a, .product-layout .name a, .product-layout h4 a, .product-grid .name a, .product-item a[href]")
        .iter()
    {
        let Some(raw) = link.attr("href") else {
            continue;
        };
        let Some(mut url) = resolve_on_origin(LIVE_ROOT, &raw) else {
            continue;
        };
        url.set_query(None);
        url.set_fragment(None);
        let directory = url.path().ends_with('/');
        let clean_path = url.path().trim_end_matches('/').to_owned();
        url.set_path(&clean_path);
        let segs: Vec<&str> = clean_path.trim_start_matches('/').split('/').collect();
        let s = url.to_string();
        let is_live_product = (s.starts_with("https://liveopencart.ru/opencart-moduli-shablony/moduli/")
            && (segs.len() >= 4 || (segs.len() == 3 && !directory)) && !segs.contains(&""))
            || ((s.starts_with("https://liveopencart.ru/opencart-moduli-shablony/shablony/")
                || s.starts_with("https://liveopencart.ru/opencart-moduli-shablony/shablonyi/"))
                && segs.len() >= 3);
        if s.len() < 600 && is_live_product && !result.contains(&s) {
            result.push(s);
        }
        if result.len() == cap {
            break;
        }
    }
    result
}

fn links(html: &str) -> Vec<String> {
    links_raw(html, LIVE_BATCH_LIMIT)
}

fn links_prodelo(html: &str, owner: &str) -> Vec<String> {
    let doc = dom_query::Document::from(html);
    let owner_lc = owner.trim_end_matches('/').to_ascii_lowercase();
    let mut result = Vec::new();
    for link in doc
        .select(".product-thumb .caption > a[href], .product-thumb .image > a[href], .product-thumb h4 a[href], .product-layout .name a[href], .product-layout .caption > a[href], .product-grid .caption a[href], .product-item a[href], .catalog-item a[href]")
        .iter()
    {
        let Some(raw) = link.attr("href") else {
            continue;
        };
        let Some(mut url) = resolve_on_origin(PRODELO_ROOT, &raw) else {
            continue;
        };
        url.set_query(None);
        url.set_fragment(None);
        let trimmed_path = url.path().trim_matches('/');
        if trimmed_path.is_empty() {
            continue;
        }
        let segs: Vec<&str> = trimmed_path.split('/').collect();
        let first_seg = segs[0].to_ascii_lowercase();
        // Exclude ProDelo services & turnkey-shop pages; allow moduli-opencart/<cat>/<slug>,
        // shabloni-opencart/<slug>, or direct product slugs (never bare reserved root pages).
        let is_product_path = match first_seg.as_str() {
            "moduli-opencart" => segs.len() >= 3,
            "shabloni-opencart" => segs.len() >= 2,
            "uslugi-opencart" | "uslugi" | "services" | "gotoviy-internet-magazin-opencart" => {
                false
            }
            _ => !PRODELO_RESERVED_ROOTS.contains(&first_seg.as_str()),
        };
        if !is_product_path {
            continue;
        }
        url.set_path(&format!("/{trimmed_path}"));
        let s = url.to_string();
        if s.len() < 600 && s.to_ascii_lowercase() != owner_lc && !result.contains(&s) {
            result.push(s);
        }
        if result.len() == LIVE_BATCH_LIMIT {
            break;
        }
    }
    result
}

pub(super) fn is_trial(title: &str) -> bool {
    let name = title.to_lowercase();
    ["ознакомительн", "пробн", "бесплатно 30 дней", "trial"]
        .iter()
        .any(|needle| name.contains(needle))
}

fn normalize_cms_attr(val: &str) -> String {
    let clean = val.trim().to_lowercase();
    if clean.starts_with("opencart 4.1") {
        return "opencart 4.1.x".into();
    }
    if clean.starts_with("opencart 4.0") || clean == "opencart 4.*" || clean == "opencart 4" {
        return "opencart 4.0.x".into();
    }
    if clean.starts_with("opencart 3.0") || clean == "opencart 3.*" || clean == "opencart 3" {
        return "opencart 3.0.x".into();
    }
    if clean.starts_with("ocstore 3.0")
        || clean == "ocstore 3.*"
        || clean == "ocstore 3"
        || clean.starts_with("livestore 3.")
        || clean == "livestore 3.*"
    {
        return "ocstore 3.0.x".into();
    }
    if clean.starts_with("opencart.pro 2.3") || clean == "opencart.pro 2.*" {
        return "opencart.pro 2.3".into();
    }
    if clean.starts_with("opencart 2.3") || clean == "opencart 2.*" {
        return "opencart 2.3".into();
    }
    if clean.starts_with("ocstore 2.3") || clean == "ocstore 2.*" {
        return "ocstore 2.3".into();
    }
    if clean.starts_with("opencart 2.1") {
        return "opencart 2.1".into();
    }
    if clean.starts_with("ocstore 2.1") {
        return "ocstore 2.1".into();
    }
    clean
}

fn slugify_segment(raw: &str) -> String {
    // Strip percent-encoded UTF-8 sequences like %E2%80%94 (em-dash) before slugifying
    let bytes = raw.as_bytes();
    let mut stripped = String::with_capacity(raw.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && bytes[i + 1].is_ascii_hexdigit()
            && bytes[i + 2].is_ascii_hexdigit()
        {
            stripped.push('-');
            i += 3;
        } else {
            stripped.push(bytes[i] as char);
            i += 1;
        }
    }
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in stripped.to_ascii_lowercase().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    let mut cleaned = out.trim_matches('-').to_owned();
    if cleaned.len() > 72 {
        let prefix = &cleaned[..72];
        cleaned = match prefix.rfind('-') {
            Some(pos) if pos >= 20 => prefix[..pos].trim_matches('-').to_owned(),
            _ => prefix.trim_matches('-').to_owned(),
        };
    }
    cleaned
}

fn seo_slug_from_url(source_url: &str, fallback_prefix: &str, fallback_id: u64) -> String {
    if let Ok(parsed) = url::Url::parse(source_url) {
        if let Some(seg) = parsed.path().trim_matches('/').rsplit('/').next() {
            let cleaned = slugify_segment(seg);
            if cleaned.len() >= 3 && !cleaned.bytes().all(|b| b.is_ascii_digit()) {
                return cleaned;
            }
        }
    }
    format!("{fallback_prefix}-{fallback_id}")
}

fn seo_slug_from_live_url(source_url: &str, fallback_id: u64) -> String {
    seo_slug_from_url(source_url, "live", fallback_id)
}

fn slugify_ascii_title(title: &str, fallback: &str) -> String {
    let cleaned = slugify_segment(title);
    if cleaned.len() >= 3 && !cleaned.bytes().all(|b| b.is_ascii_digit()) {
        cleaned
    } else {
        fallback.to_owned()
    }
}

fn expand_php_tokens(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let known = [
        "5.6", "7.0", "7.1", "7.2", "7.3", "7.4", "8.0", "8.1", "8.2", "8.3", "8.4", "8.5", "8.6",
    ];
    let clean = raw.replace(['–', '—'], "-");
    for part in clean.split([',', ';', '/', '|']) {
        let p = part
            .trim()
            .to_lowercase()
            .trim_start_matches("php")
            .trim()
            .to_owned();
        if let Some((start, end)) = p.split_once('-') {
            let s = start.trim();
            let e = end.trim();
            if let (Some(si), Some(ei)) = (
                known.iter().position(|v| *v == s),
                known.iter().position(|v| *v == e),
            ) {
                for v in &known[si.min(ei)..=si.max(ei)] {
                    if !out.iter().any(|x| x == v) {
                        out.push((*v).to_owned());
                    }
                }
                continue;
            }
        }
        for v in known {
            if p == v || p.starts_with(&format!("{v}.")) {
                if !out.iter().any(|x| x == v) {
                    out.push(v.to_owned());
                }
            }
        }
    }
    out
}

fn extract_query_digits(href: &str, key: &str) -> Option<u64> {
    let needle = format!("{key}=");
    let pos = href.find(&needle)?;
    let digits: String = href[pos + needle.len()..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    if digits.is_empty() {
        None
    } else {
        digits.parse::<u64>().ok()
    }
}

fn extract_live_product_id(doc: &dom_query::Document) -> Option<u64> {
    let attr = |selector: &str, key: &str| doc.select(selector).attr(key).map(|v| v.to_string());
    if let Some(id) = attr("input[name=product_id]", "value")
        .or_else(|| attr("[data-product-id]", "data-product-id"))
        .or_else(|| attr("[data-reaction-type='product'][data-reaction-id]", "data-reaction-id"))
        .and_then(|v| v.trim().parse::<u64>().ok())
    {
        return Some(id);
    }
    for node in doc.select("a[href*='pr_id='], a[href*='product_id=']").iter() {
        if let Some(href) = node.attr("href") {
            if let Some(id) =
                extract_query_digits(&href, "pr_id").or_else(|| extract_query_digits(&href, "product_id"))
            {
                return Some(id);
            }
        }
    }
    if let Some(id_attr) = attr("[id^='cdpduorit_container_reviews_product_id_']", "id") {
        if let Some(id) = id_attr
            .strip_prefix("cdpduorit_container_reviews_product_id_")
            .and_then(|v| v.trim().parse::<u64>().ok())
        {
            return Some(id);
        }
    }
    None
}

fn card(html: &str, owner: &str, options: &[(i64, String, String)]) -> Option<Value> {
    card_with_url(html, owner, "", options)
}

fn card_with_url(
    html: &str,
    owner: &str,
    source_url: &str,
    options: &[(i64, String, String)],
) -> Option<Value> {
    let doc = dom_query::Document::from(html);
    let attr = |selector: &str, key: &str| doc.select(selector).attr(key).map(|v| v.to_string());
    let owner_lc = owner.trim_end_matches('/').to_ascii_lowercase();
    let owns = doc
        .select("a[title='Все товары автора'], a[title*='товары автора'], .manufacturer a[href], .product-author a[href], .author a[href], [itemprop='brand'] a[href], .product-info a[href]")
        .iter()
        .filter_map(|a| a.attr("href"))
        .filter_map(|href| normalize_owner_href(LIVE_ROOT, &href))
        .any(|normalized| normalized == owner_lc);
    if !owns {
        return None;
    }
    let id = extract_live_product_id(&doc)?;
    let raw_title = decode_basic_entities(
        &doc.select("h1")
            .iter()
            .next()?
            .text(),
    );
    let (title, title_truncated) = trim_title_to_limit(&raw_title, 160);
    let trial = is_trial(&raw_title);

    let price_box = doc
        .select(".price, .product-price, .autocalc-product-price")
        .iter()
        .next();
    let old = price_box
        .as_ref()
        .and_then(|n| parse_rub_digits(&n.select(".price-old").text()))
        .unwrap_or_default();
    let special = price_box
        .as_ref()
        .is_some_and(|n| n.select(".price-old").length() > 0);
    let og_currency = attr("meta[property='og:price:currency']", "content")
        .or_else(|| attr("meta[property='product:price:currency']", "content"));
    let og_price = attr("meta[property='og:price:amount']", "content")
        .or_else(|| attr("meta[property='product:price:amount']", "content"))
        .and_then(|p| parse_rub_digits(&p))
        .filter(|p| {
            super::seller_products::amount(p).is_some_and(|v| v > 0)
                && matches!(og_currency.as_deref(), None | Some("RUB"))
        });
    let dom_price = og_price
        .or_else(|| {
            attr("meta[itemprop='price']", "content")
                .or_else(|| {
                    doc.select("[itemprop='price']")
                        .iter()
                        .next()
                        .map(|n| n.text().to_string())
                })
                .and_then(|p| parse_rub_digits(&p))
                .filter(|p| super::seller_products::amount(p).is_some_and(|v| v > 0))
        })
        .or_else(|| {
            price_box.as_ref().and_then(|n| {
                let raw = if n.select(".price-new").length() > 0 {
                    n.select(".price-new").text().to_string()
                } else {
                    n.text().to_string()
                };
                parse_rub_digits(&raw)
                    .filter(|p| super::seller_products::amount(p).is_some_and(|v| v > 0))
            })
        });
    let base = if special {
        super::seller_products::amount(&old)
            .filter(|v| *v > 0)
            .map(|_| old)
            .or_else(|| dom_price.clone())
    } else {
        dom_price.clone()
    };
    let price_box_lc = price_box
        .as_ref()
        .map(|n| n.text().to_lowercase())
        .unwrap_or_default();
    let free = !trial
        && dom_price.is_none()
        && (price_box_lc.contains("бесплатно")
            || doc
                .select("#tab-attribute")
                .text()
                .to_lowercase()
                .contains("бесплатно"));
    let review = trial || dom_price.is_none() || base.is_none();
    let images = collect_high_res_images(&doc, LIVE_ROOT, 8);
    let (changelog_entries, changelog_md, changes) =
        extract_changelog(&doc, "#tab-whatsnew, #tab-changelog, #tab-history");
    let faq_pairs = extract_faq_pairs(&doc);
    let faq_json = (!faq_pairs.is_empty())
        .then(|| serde_json::to_string(&faq_pairs).ok())
        .flatten();
    let breadcrumb_hint = extract_breadcrumb_hint(&doc);
    let mut video_urls = extract_all_video_urls(&doc, "#tab-description, #tab-video");
    let mut php_values = Vec::new();
    let mut cms_values = Vec::new();
    doc.select("#tab-description img,#tab-description script,#tab-description style")
        .remove();
    let raw_desc_html = doc.select("#tab-description").inner_html().to_string();
    let (desc_with_videos, inline_videos) = crate::services::video_embed::description(&raw_desc_html);
    for v in inline_videos {
        if !video_urls.iter().any(|existing| existing == &v) && video_urls.len() < 12 {
            video_urls.push(v);
        }
    }
    let video_url = video_urls.first().cloned();
    doc.select("#tab-description iframe").remove();
    let desc_plain = decode_basic_entities(&doc.select("#tab-description").text());
    let summary = attr("meta[property='og:description']", "content")
        .or_else(|| attr("meta[name='description']", "content"))
        .map(|s| decode_basic_entities(&s))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| desc_plain.chars().take(360).collect())
        .chars()
        .take(400)
        .collect::<String>();
    let content = clean_editor_html(&desc_with_videos);
    if content.trim().is_empty() || content.len() > 60000 || title.is_empty() || summary.is_empty()
    {
        return None;
    }
    let mut ids = Vec::new();
    let mut unknown = Vec::new();
    let mut legacy_specs = Vec::new();
    for node in doc.select("#tab-attribute .attribute span, #tab-attribute .attribute__item, #tab-attribute td").iter() {
        let cell_text = decode_basic_entities(&node.text());
        let cell_lc = cell_text.to_lowercase();
        if cell_lc.contains("php") {
            let expanded = expand_php_tokens(&cell_text);
            if !expanded.is_empty() {
                for php in expanded {
                    if !php_values.iter().any(|p| p == &php) {
                        php_values.push(php.clone());
                    }
                    if let Some((opt_id, _, _)) = options
                        .iter()
                        .find(|(_, k, label)| k == "php" && label.to_lowercase() == php)
                    {
                        ids.push(*opt_id);
                    } else {
                        let label = format!("php {php}");
                        if is_legacy_spec_token(&label) {
                            if !legacy_specs.iter().any(|u| u == &label) {
                                legacy_specs.push(label);
                            }
                        } else if !unknown.iter().any(|u| u == &label) {
                            unknown.push(label);
                        }
                    }
                }
                continue;
            }
        }
        for part in cell_text.split([',', ';', '|']) {
            let raw_text = part.trim().to_owned();
            if raw_text.is_empty() {
                continue;
            }
            let val = raw_text.to_lowercase();
            let (kind, target) = if let Some(php) = val.strip_prefix("php ") {
                let p = php.trim().to_owned();
                if !php_values.iter().any(|x| x == &p) {
                    php_values.push(p.clone());
                }
                ("php", p)
            } else if val.starts_with("opencart ")
                || val.starts_with("opencart.pro ")
                || val.starts_with("ocstore ")
                || val.starts_with("livestore ")
            {
                if !cms_values.iter().any(|c| c == &raw_text) {
                    cms_values.push(raw_text);
                }
                ("cms", normalize_cms_attr(&val))
            } else {
                continue;
            };
            if let Some((opt_id, _, _)) = options
                .iter()
                .find(|(_, k, label)| k == kind && label.to_lowercase() == target)
            {
                ids.push(*opt_id);
            } else if is_legacy_spec_token(&val) {
                if !legacy_specs.iter().any(|u| u == &val) {
                    legacy_specs.push(val);
                }
            } else if !unknown.iter().any(|u| u == &val) {
                unknown.push(val);
            }
        }
    }
    if ids.is_empty() && cms_values.is_empty() && php_values.is_empty() {
        let fallback_text = format!(
            "{title} {summary} {}",
            doc.select("#tab-attribute").text()
        );
        let (fb_ids, fb_php, fb_cms, fb_unknown) = match_text_specs(&fallback_text, options);
        ids.extend(fb_ids);
        php_values.extend(fb_php);
        cms_values.extend(fb_cms);
        unknown.extend(fb_unknown);
    }
    ids.sort_unstable();
    ids.dedup();
    let suggested_category = suggest_category_hint(&format!("{breadcrumb_hint} {title}"), &summary);
    let slug = seo_slug_from_live_url(source_url, id);
    Some(json!({
        "title": title,
        "title_truncated": title_truncated,
        "original_title": title_truncated.then_some(&raw_title),
        "summary": summary,
        "price": base,
        "effective": dom_price,
        "trial": trial,
        "free": free,
        "review_only": review,
        "special": special,
        "php": php_values,
        "cms": cms_values,
        "images": images,
        "video_url": video_url,
        "video_urls": video_urls,
        "videos_count": video_urls.len(),
        "suggested_category": suggested_category,
        "breadcrumb_category": breadcrumb_hint,
        "changes": changes,
        "changelog_entries": changelog_entries,
        "changelog_md": changelog_md,
        "faq": faq_json,
        "faq_pairs": faq_pairs,
        "content": content,
        "slug": slug,
        "external_id": format!("live:{id}"),
        "source_kind": "liveopencart",
        "source_label": SourceKind::LiveOpenCart.label(),
        "lang": "ru",
        "specs": ids,
        "unmatched": unknown,
        "legacy_specs": legacy_specs,
    }))
}

fn extract_structured_specs(
    doc: &dom_query::Document,
    selector: &str,
    options: &[(i64, String, String)],
) -> (Vec<i64>, Vec<String>, Vec<String>, Vec<String>, Vec<String>) {
    let mut ids = Vec::new();
    let mut php_values = Vec::new();
    let mut cms_values = Vec::new();
    let mut unknown = Vec::new();
    let mut legacy_specs = Vec::new();
    for node in doc.select(selector).iter() {
        let cell_text = strip_zero_width(&decode_basic_entities(&node.text()));
        let cell_lc = cell_text.to_lowercase();
        if cell_lc.contains("php") {
            let expanded = expand_php_tokens(&cell_text);
            if !expanded.is_empty() {
                for php in expanded {
                    if !php_values.iter().any(|p| p == &php) {
                        php_values.push(php.clone());
                    }
                    if let Some((opt_id, _, _)) = options
                        .iter()
                        .find(|(_, k, label)| k == "php" && label.to_lowercase() == php)
                    {
                        ids.push(*opt_id);
                    } else {
                        let label = format!("php {php}");
                        if is_legacy_spec_token(&label) {
                            if !legacy_specs.iter().any(|u| u == &label) {
                                legacy_specs.push(label);
                            }
                        } else if !unknown.iter().any(|u| u == &label) {
                            unknown.push(label);
                        }
                    }
                }
                continue;
            }
        }
        for part in cell_text.split([',', ';', '|']) {
            let raw_text = part.trim().to_owned();
            if raw_text.is_empty() {
                continue;
            }
            let val = raw_text.to_lowercase();
            let (kind, target) = if let Some(php) = val.strip_prefix("php ") {
                let p = php.trim().to_owned();
                if !php_values.iter().any(|x| x == &p) {
                    php_values.push(p.clone());
                }
                ("php", p)
            } else if val.starts_with("opencart ")
                || val.starts_with("opencart.pro ")
                || val.starts_with("ocstore ")
                || val.starts_with("livestore ")
                || val.starts_with("maxystore ")
            {
                if !cms_values.iter().any(|c| c == &raw_text) {
                    cms_values.push(raw_text);
                }
                ("cms", normalize_cms_attr(&val))
            } else {
                continue;
            };
            if let Some((opt_id, _, _)) = options
                .iter()
                .find(|(_, k, label)| k == kind && label.to_lowercase() == target)
            {
                ids.push(*opt_id);
            } else if is_legacy_spec_token(&val) {
                if !legacy_specs.iter().any(|u| u == &val) {
                    legacy_specs.push(val);
                }
            } else if !unknown.iter().any(|u| u == &val) {
                unknown.push(val);
            }
        }
    }
    ids.sort_unstable();
    ids.dedup();
    (ids, php_values, cms_values, unknown, legacy_specs)
}

fn card_prodelo(
    html: &str,
    owner: &str,
    source_url: &str,
    options: &[(i64, String, String)],
) -> Option<Value> {
    let doc = dom_query::Document::from(html);
    let attr = |selector: &str, key: &str| doc.select(selector).attr(key).map(|v| v.to_string());
    let owner_lc = owner.trim_end_matches('/').to_ascii_lowercase();
    let owns = doc
        .select(".product-author-main a[href], .developer-info a[href], .manufacturer a[href], .product-manufacturer a[href], [itemprop='brand'] a[href], a[title*='Все товары']")
        .iter()
        .filter_map(|a| a.attr("href"))
        .filter_map(|href| normalize_owner_href(PRODELO_ROOT, &href))
        .any(|normalized| normalized == owner_lc);
    if !owns {
        return None;
    }
    let id = attr("input[name=product_id]", "value")
        .or_else(|| attr("[data-product-id]", "data-product-id"))
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or_else(|| fnv1a64(source_url) % 10_000_000_000);
    let raw_title = decode_basic_entities(
        &doc.select("h1.heading, #product h1, #content > h1, h1")
            .iter()
            .find(|n| !n.text().trim().eq_ignore_ascii_case("faq"))?
            .text(),
    );
    let (title, title_truncated) = trim_title_to_limit(&raw_title, 160);
    let trial = is_trial(&raw_title);

    let price_box = doc
        .select(".product-price-row, #product_price, .product-buy-price .price, .price, .product-price, .autocalc-product-price")
        .iter()
        .next();
    let old = price_box
        .as_ref()
        .and_then(|n| {
            let old_text = n.select(".old_price, .price-old").text().to_string();
            parse_rub_digits(&old_text)
        })
        .unwrap_or_default();
    let special = price_box
        .as_ref()
        .is_some_and(|n| n.select(".old_price, .price-old").length() > 0);
    let price_box_lc = price_box
        .as_ref()
        .map(|n| n.text().to_lowercase())
        .unwrap_or_default();
    let data_ip_zero = doc
        .select("[data-ip='price']")
        .iter()
        .next()
        .is_some_and(|n| n.text().trim() == "0");
    let explicit_free_marker = price_box_lc.contains("бесплатно") || data_ip_zero;
    let data_ip_currency = attr("[data-ip='priceCurrency']", "content");
    let data_ip_price = doc
        .select("[data-ip='price']")
        .iter()
        .next()
        .and_then(|n| parse_rub_digits(&n.text()))
        .filter(|p| {
            super::seller_products::amount(p).is_some_and(|v| v > 0)
                && matches!(data_ip_currency.as_deref(), None | Some("RUB"))
        });
    let og_currency = attr("meta[property='og:price:currency']", "content")
        .or_else(|| attr("meta[property='product:price:currency']", "content"));
    let og_price = attr("meta[property='og:price:amount']", "content")
        .or_else(|| attr("meta[property='product:price:amount']", "content"))
        .and_then(|p| parse_rub_digits(&p))
        .filter(|p| {
            super::seller_products::amount(p).is_some_and(|v| v > 0)
                && matches!(og_currency.as_deref(), None | Some("RUB"))
        });
    let dom_price = if explicit_free_marker {
        None
    } else {
        og_price
            .or_else(|| {
                price_box.as_ref().and_then(|n| {
                    let raw = if n.select(".autocalc-product-special, .price-new").length() > 0 {
                        n.select(".autocalc-product-special, .price-new")
                            .text()
                            .to_string()
                    } else if n.select(".autocalc-product-price").length() > 0 {
                        n.select(".autocalc-product-price").text().to_string()
                    } else {
                        n.text().to_string()
                    };
                    parse_rub_digits(&raw)
                        .filter(|p| super::seller_products::amount(p).is_some_and(|v| v > 0))
                })
            })
            .or(data_ip_price)
            .or_else(|| {
                attr("meta[itemprop='price']", "content")
                    .and_then(|p| parse_rub_digits(&p))
                    .filter(|p| super::seller_products::amount(p).is_some_and(|v| v > 0))
            })
    };
    let base = if special {
        super::seller_products::amount(&old)
            .filter(|v| *v > 0)
            .map(|_| old)
            .or_else(|| dom_price.clone())
    } else {
        dom_price.clone()
    };
    let spec_tab_lc = doc
        .select("#tab-specification, #tab-attribute")
        .text()
        .to_lowercase();
    let free = !trial
        && dom_price.is_none()
        && (explicit_free_marker || spec_tab_lc.contains("бесплатно"));

    let mut video_urls = extract_all_video_urls(
        &doc,
        "#tab-description, #tab-video, .product-description, [itemprop='description']",
    );
    let images = collect_high_res_images(&doc, PRODELO_ROOT, 8);
    let (changelog_entries, changelog_md, changes) = extract_changelog(
        &doc,
        "#tab-modification, #tab-whatsnew, #tab-changelog, #tab-history",
    );
    // Remove ProDelo's global boilerplate FAQ tab (#tab-additional_tab) before extracting module FAQ
    doc.select("#tab-additional_tab").remove();
    let faq_pairs = extract_faq_pairs(&doc);
    let faq_json = (!faq_pairs.is_empty())
        .then(|| serde_json::to_string(&faq_pairs).ok())
        .flatten();
    let breadcrumb_hint = extract_breadcrumb_hint(&doc);

    doc.select("#tab-description img, #tab-description script, #tab-description style, .product-description img, .product-description script, .product-description style")
        .remove();
    let desc_node = doc
        .select("#tab-description, .product-description, [itemprop='description']")
        .iter()
        .next();
    let raw_html = desc_node
        .as_ref()
        .map(|n| n.inner_html().to_string())
        .unwrap_or_default();
    let (marked_html, inline_videos) = crate::services::video_embed::description(&raw_html);
    for v in inline_videos {
        if !video_urls.iter().any(|existing| existing == &v) && video_urls.len() < 12 {
            video_urls.push(v);
        }
    }
    let video_url = video_urls.first().cloned();
    doc.select("#tab-description iframe, .product-description iframe")
        .remove();
    let desc_plain = desc_node
        .as_ref()
        .map(|n| decode_basic_entities(&n.text()))
        .unwrap_or_default();
    let content = clean_editor_html(&marked_html);
    let summary = attr("meta[property='og:description']", "content")
        .or_else(|| attr("meta[name='description']", "content"))
        .map(|s| decode_basic_entities(&s))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| desc_plain.chars().take(360).collect())
        .chars()
        .take(400)
        .collect::<String>();
    if title.is_empty()
        || content.trim().is_empty()
        || content.len() > 60000
        || summary.is_empty()
    {
        return None;
    }

    let (mut ids, mut php_values, mut cms_values, mut unknown, legacy_specs) =
        extract_structured_specs(
            &doc,
            "#tab-specification .attribute > div > span:last-child, #tab-specification .attribute > div:not(:has(span)), #tab-specification td, #tab-attribute .attribute span, #tab-attribute .attribute__item, #tab-attribute td",
            options,
        );
    if ids.is_empty() && cms_values.is_empty() && php_values.is_empty() {
        let spec_source = strip_zero_width(&format!(
            "{title} {summary} {}",
            doc.select("#tab-specification, #tab-attribute, .product-attributes, .attribute, .product-specs")
                .text()
        ));
        let (fb_ids, fb_php, fb_cms, fb_unknown) = match_text_specs(&spec_source, options);
        ids.extend(fb_ids);
        php_values.extend(fb_php);
        cms_values.extend(fb_cms);
        unknown.extend(fb_unknown);
        ids.sort_unstable();
        ids.dedup();
    }
    let review = trial || dom_price.is_none() || base.is_none();
    let suggested_category =
        suggest_category_hint(&format!("{breadcrumb_hint} {title}"), &summary);
    let slug = seo_slug_from_url(source_url, "prodelo", id);
    Some(json!({
        "title": title,
        "title_truncated": title_truncated,
        "original_title": title_truncated.then_some(&raw_title),
        "summary": summary,
        "price": base,
        "effective": dom_price,
        "trial": trial,
        "free": free,
        "review_only": review,
        "special": special,
        "php": php_values,
        "cms": cms_values,
        "images": images,
        "video_url": video_url,
        "video_urls": video_urls,
        "videos_count": video_urls.len(),
        "suggested_category": suggested_category,
        "breadcrumb_category": breadcrumb_hint,
        "changes": changes,
        "changelog_entries": changelog_entries,
        "changelog_md": changelog_md,
        "faq": faq_json,
        "faq_pairs": faq_pairs,
        "content": content,
        "slug": slug,
        "external_id": format!("prodelo:{id}"),
        "source_kind": "prodelo",
        "source_label": SourceKind::ProDelo.label(),
        "lang": "ru",
        "specs": ids,
        "unmatched": unknown,
        "legacy_specs": legacy_specs,
    }))
}

fn match_text_specs(
    text: &str,
    options: &[(i64, String, String)],
) -> (Vec<i64>, Vec<String>, Vec<String>, Vec<String>) {
    let lower = strip_zero_width(text).to_lowercase();
    let mut ids = Vec::new();
    let mut php_values = Vec::new();
    let mut cms_values = Vec::new();
    let mut unknown = Vec::new();
    for (id, kind, label) in options {
        let needle = label.to_lowercase();
        let short_needle = needle.trim_end_matches(".x");
        let matched = if kind == "php" {
            lower.contains(&format!("php {needle}")) || lower.contains(&format!("php{needle}"))
        } else {
            lower.contains(&needle) || (short_needle.len() >= 10 && lower.contains(short_needle))
        };
        if matched {
            ids.push(*id);
            if kind == "php" {
                php_values.push(label.clone());
            } else {
                cms_values.push(label.clone());
            }
        }
    }
    if cms_values.is_empty() && lower.contains("opencart 4") {
        unknown.push("OpenCart 4.x".into());
    }
    ids.sort_unstable();
    ids.dedup();
    (ids, php_values, cms_values, unknown)
}

fn parse_occom_compatibility_versions(
    raw: &str,
    options: &[(i64, String, String)],
) -> (Vec<i64>, Vec<String>, Vec<String>, Vec<String>) {
    let mut ids = Vec::new();
    let mut cms_values = Vec::new();
    let mut unknown = Vec::new();
    let mut legacy_specs = Vec::new();
    for token in raw.split([',', ';', '|', '\n']) {
        let t = token.trim().to_ascii_lowercase();
        if t.is_empty() {
            continue;
        }
        let clean = t
            .strip_prefix("opencart ")
            .unwrap_or(&t)
            .trim();
        let canonical = if clean.starts_with("4.1") {
            Some(("OpenCart 4.1.x", "opencart 4.1.x"))
        } else if clean.starts_with("4.0") || clean == "4.x.x.x" || clean == "4.x" {
            Some(("OpenCart 4.0.x", "opencart 4.0.x"))
        } else if clean.starts_with("3.0") || clean == "3.x.x.x" || clean == "3.x" {
            Some(("OpenCart 3.0.x", "opencart 3.0.x"))
        } else if clean.starts_with("2.3") {
            Some(("OpenCart 2.3", "opencart 2.3"))
        } else if clean.starts_with("2.1") {
            Some(("OpenCart 2.1", "opencart 2.1"))
        } else if clean.starts_with("1.5") || clean.starts_with("2.0") || clean.starts_with("2.2") {
            let lbl = format!("opencart {clean}");
            if !legacy_specs.iter().any(|x| x == &lbl) && legacy_specs.len() < 12 {
                legacy_specs.push(lbl);
            }
            None
        } else {
            None
        };
        if let Some((display, target)) = canonical {
            if !cms_values.iter().any(|c| c == display) {
                cms_values.push(display.to_owned());
            }
            if let Some((opt_id, _, _)) = options
                .iter()
                .find(|(_, k, label)| k == "cms" && label.to_lowercase() == target)
            {
                if !ids.contains(opt_id) {
                    ids.push(*opt_id);
                }
            } else if !unknown.iter().any(|u| u == display) {
                unknown.push(display.to_owned());
            }
        }
    }
    ids.sort_unstable();
    ids.dedup();
    (ids, cms_values, unknown, legacy_specs)
}

fn links_ocf(html: &str) -> Vec<String> {
    let doc = dom_query::Document::from(html);
    let mut result = Vec::new();
    for link in doc.select("a[href]").iter() {
        let Some(raw) = link.attr("href") else {
            continue;
        };
        let Some(mut url) = resolve_on_origin("https://opencartforum.com/", &raw) else {
            continue;
        };
        url.set_query(None);
        url.set_fragment(None);
        let s = url.to_string();
        if s.len() < 600
            && s.starts_with("https://opencartforum.com/files/file/")
            && !s.ends_with("/files/file/")
            && !result.contains(&s)
        {
            result.push(s);
        }
        if result.len() == LIVE_BATCH_LIMIT {
            break;
        }
    }
    result
}

fn links_occom(html: &str) -> Vec<String> {
    let doc = dom_query::Document::from(html);
    let has_list = doc.select("#extension-list").length() > 0;
    let sel = if has_list {
        "#extension-list section a[href], #extension-list .extension-name a[href], #extension-list .extension-preview a[href]"
    } else {
        "a[href]"
    };
    let mut result = Vec::new();
    for link in doc.select(sel).iter() {
        let Some(raw) = link.attr("href") else {
            continue;
        };
        let Some(url) = resolve_on_origin("https://www.opencart.com/", &raw) else {
            continue;
        };
        if url.path() != "/index.php" {
            continue;
        }
        let mut is_info = false;
        let mut ext_id: Option<u64> = None;
        for (k, v) in url.query_pairs() {
            if k == "route" && (v == "marketplace/extension/info" || v == "extension/extension/info")
            {
                is_info = true;
            } else if k == "extension_id" {
                ext_id = v.parse::<u64>().ok();
            }
        }
        if let (true, Some(id)) = (is_info, ext_id) {
            let canonical_url = format!(
                "https://www.opencart.com/index.php?route=marketplace/extension/info&extension_id={id}"
            );
            if !result.contains(&canonical_url) {
                result.push(canonical_url);
            }
            if result.len() == LIVE_BATCH_LIMIT {
                break;
            }
        }
    }
    result
}

fn links_for(kind: SourceKind, html: &str, owner: &str) -> Vec<String> {
    match kind {
        SourceKind::LiveOpenCart => links(html),
        SourceKind::ProDelo => links_prodelo(html, owner),
        SourceKind::OpenCartForum => links_ocf(html),
        SourceKind::OpenCartCom => links_occom(html),
    }
}

fn listing_url_for(kind: SourceKind, owner: &str) -> String {
    match kind {
        SourceKind::OpenCartForum => format!("{owner}/content/?type=downloads_file"),
        SourceKind::LiveOpenCart | SourceKind::ProDelo | SourceKind::OpenCartCom => {
            owner.to_owned()
        }
    }
}

fn card_ocf(
    html: &str,
    owner: &str,
    source_url: &str,
    options: &[(i64, String, String)],
) -> Option<Value> {
    let doc = dom_query::Document::from(html);
    let owner_lc = owner.trim_end_matches('/').to_ascii_lowercase();
    let author_sel = if doc
        .select("#elFileAuthor, .ipsPhotoPanel, .cFileInfo, .ipsPageHeader, [data-role='author']")
        .length()
        > 0
    {
        "#elFileAuthor a[href], .ipsPhotoPanel a[href], .cFileInfo a[href], .ipsPageHeader a[href], [data-role='author'] a[href]"
    } else {
        "a[href]"
    };
    let owns = doc.select(author_sel).iter().any(|a| {
        a.attr("href")
            .and_then(|href| normalize_owner_href("https://opencartforum.com/", &href))
            .is_some_and(|n| n == owner_lc)
    });
    if !owns {
        return None;
    }
    let slug_part = source_url
        .strip_prefix("https://opencartforum.com/files/file/")?
        .trim_end_matches('/');
    let id = slug_part.split('-').next()?.parse::<u64>().ok()?;
    let slug_tail = slug_part
        .split_once('-')
        .map(|(_, rest)| slugify_segment(rest))
        .filter(|s| s.len() >= 3 && !s.bytes().all(|b| b.is_ascii_digit()))
        .unwrap_or_else(|| format!("ocf-{id}"));
    let raw_title = decode_basic_entities(
        &doc.select("h1.ipsType_pageTitle, h1")
            .iter()
            .next()?
            .text(),
    );
    let (title, title_truncated) = trim_title_to_limit(&raw_title, 160);
    let trial = is_trial(&raw_title);
    let summary = doc
        .select("meta[property='og:description'], meta[name='description']")
        .attr("content")
        .map(|s| decode_basic_entities(&s).chars().take(400).collect::<String>())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| title.chars().take(400).collect());
    let price_text = doc
        .select(".cFilePrice, .ipsDataItem_main .ipsType_large")
        .text()
        .to_string();
    let price = parse_rub_digits(&price_text)
        .filter(|p| super::seller_products::amount(p).is_some_and(|v| v > 0));
    let free = !trial && price.is_none() && price_text.to_lowercase().contains("бесплат");
    let images = collect_high_res_images(&doc, "https://opencartforum.com/", 8);
    let mut video_urls =
        extract_all_video_urls(&doc, "[data-role='commentContent'], .ipsType_richText, article");
    doc.select("article script, article style, .ipsRichText img, .ipsType_richText img")
        .remove();
    let raw_html = doc
        .select("[data-role='commentContent'], .ipsType_richText, article")
        .iter()
        .next()
        .map(|n| n.inner_html().to_string())
        .unwrap_or_default();
    let (marked_html, inline_videos) = crate::services::video_embed::description(&raw_html);
    for v in inline_videos {
        if !video_urls.iter().any(|existing| existing == &v) && video_urls.len() < 12 {
            video_urls.push(v);
        }
    }
    let video_url = video_urls.first().cloned();
    let content = clean_editor_html(&marked_html);
    if title.is_empty() || content.trim().is_empty() || content.len() > 60000 {
        return None;
    }
    let (mut ids, mut php_values, mut cms_values, mut unknown, legacy_specs) =
        extract_structured_specs(&doc, ".ipsDataList .ipsDataItem_main, .ipsDataList li", options);
    if ids.is_empty() && cms_values.is_empty() && php_values.is_empty() {
        let spec_source = format!("{title} {summary} {}", doc.select(".ipsDataList").text());
        let (fb_ids, fb_php, fb_cms, fb_unknown) = match_text_specs(&spec_source, options);
        ids.extend(fb_ids);
        php_values.extend(fb_php);
        cms_values.extend(fb_cms);
        unknown.extend(fb_unknown);
        ids.sort_unstable();
        ids.dedup();
    }
    let (changelog_entries, changelog_md, changes) =
        extract_changelog(&doc, "#elFileChangelog, .cFileChangelog, #tab-whatsnew, #tab-changelog");
    let faq_pairs = extract_faq_pairs(&doc);
    let faq_json = (!faq_pairs.is_empty())
        .then(|| serde_json::to_string(&faq_pairs).ok())
        .flatten();
    let review = trial || price.is_none();
    let suggested_category = suggest_category_hint(&title, &summary);
    Some(json!({
        "title": title,
        "title_truncated": title_truncated,
        "original_title": title_truncated.then_some(&raw_title),
        "summary": summary,
        "price": price,
        "effective": price,
        "trial": trial,
        "free": free,
        "review_only": review,
        "special": false,
        "php": php_values,
        "cms": cms_values,
        "images": images,
        "video_url": video_url,
        "video_urls": video_urls,
        "videos_count": video_urls.len(),
        "suggested_category": suggested_category,
        "changes": changes,
        "changelog_entries": changelog_entries,
        "changelog_md": changelog_md,
        "faq": faq_json,
        "faq_pairs": faq_pairs,
        "content": content,
        "slug": slug_tail,
        "external_id": format!("ocf:{id}"),
        "source_kind": "opencartforum",
        "source_label": SourceKind::OpenCartForum.label(),
        "lang": "ru",
        "specs": ids,
        "unmatched": unknown,
        "legacy_specs": legacy_specs,
    }))
}

fn parse_usd_price(raw: &str) -> Option<String> {
    let cleaned = raw.replace([',', ' ', '\u{00a0}'], "");
    let pos = cleaned.find('$')?;
    let mut out = String::new();
    let mut dot_seen = false;
    for ch in cleaned[pos + 1..].chars() {
        if ch.is_ascii_digit() {
            out.push(ch);
        } else if ch == '.' && !dot_seen && !out.is_empty() {
            out.push('.');
            dot_seen = true;
        } else if !out.is_empty() {
            break;
        }
    }
    let trimmed = out.trim_end_matches('.');
    if trimmed.is_empty() {
        return None;
    }
    super::seller_products::amount(trimmed)
        .filter(|v| *v > 0)
        .map(|_| trimmed.to_owned())
}

fn card_occom(
    html: &str,
    owner: &str,
    source_url: &str,
    options: &[(i64, String, String)],
) -> Option<Value> {
    let doc = dom_query::Document::from(html);
    let member = owner.strip_prefix(OCCOM_MEMBER_ROOT)?;
    let member_decoded = decode_occom_member(member);
    let owns = doc
        .select("#marketplace-extension-info .col-md-4 a[href], a[href*='filter_member=']")
        .iter()
        .filter_map(|a| a.attr("href"))
        .filter_map(|href| resolve_on_origin("https://www.opencart.com/", &href))
        .any(|u| {
            u.path() == "/index.php"
                && u.query_pairs().any(|(k, v)| {
                    k == "filter_member"
                        && (v.eq_ignore_ascii_case(&member_decoded)
                            || v.eq_ignore_ascii_case(member))
                })
        });
    if !owns {
        return None;
    }
    let id = source_url
        .split("extension_id=")
        .nth(1)?
        .split('&')
        .next()?
        .parse::<u64>()
        .ok()?;
    let raw_title = decode_basic_entities(
        &doc.select("#extension-detail h1, #marketplace-extension-info .container > h3, #marketplace-extension-info h3, h1")
            .iter()
            .find(|n| {
                let t = n.text().trim().to_lowercase();
                !t.is_empty() && !t.starts_with("what customers say")
            })?
            .text(),
    );
    let (title, title_truncated) = trim_title_to_limit(&raw_title, 160);

    // Extract images before stripping <img> tags from description
    let images = collect_high_res_images(&doc, "https://www.opencart.com/", 8);

    // Extract Compatibility row from #buy .row (real OpenCart.com layout) + fallback selectors
    let mut compat_raw = String::new();
    for row in doc.select("#buy .row").iter() {
        let label = row.select(".col-xs-5").text().to_lowercase();
        if label.contains("compatibility") {
            compat_raw.push(' ');
            compat_raw.push_str(&row.select(".col-xs-7").text());
        }
    }
    let compat_fallback = doc
        .select("#compatibility, #extension-specification")
        .text()
        .to_string();
    if !compat_fallback.trim().is_empty() {
        compat_raw.push(' ');
        compat_raw.push_str(&compat_fallback);
    }

    // Price (USD hint) & Free detection
    let price_text = doc.select("#price").text().to_string();
    let source_price_usd = parse_usd_price(&price_text);
    let free = source_price_usd.is_none()
        && (price_text.to_lowercase().contains("free")
            || doc
                .select("#buy a[href*='marketplace/download']")
                .length()
                > 0);

    // Videos & Description: support both #tab-description and live #marketplace-extension-info .col-md-8
    let (raw_desc, mut video_urls) = if doc.select("#tab-description").length() > 0 {
        let vids = extract_all_video_urls(&doc, "#tab-description");
        doc.select("#tab-description script, #tab-description style, #tab-description img")
            .remove();
        (doc.select("#tab-description").inner_html().to_string(), vids)
    } else {
        // Real live OpenCart.com: #marketplace-extension-info > .container > .row > .col-md-8
        // Strip cover .well, thumbnail .row grids, reviews, comment box, and scripts/styles/imgs
        let mut vids = Vec::new();
        let main_col = doc
            .select("#marketplace-extension-info .container > .row > .col-md-8, #marketplace-extension-info .col-md-8")
            .iter()
            .find(|n| n.select(".breadcrumb").length() == 0);
        if let Some(col) = main_col {
            for node in col.select("iframe").iter() {
                if let Some(raw) = node.attr("src").or_else(|| node.attr("data-src")) {
                    push_unique_video(&mut vids, &raw);
                }
            }
            for node in col.select("a[href]").iter() {
                if let Some(raw) = node.attr("href") {
                    push_unique_video(&mut vids, &raw);
                }
            }
            // Remove cover .well, gallery thumbnail .row blocks (preserving author Bootstrap .row content),
            // customer reviews, comment login/input box (#comment-input-box), comments, scripts, styles, imgs
            for row in col.select(".row").iter() {
                if row
                    .select("a[data-lightbox], a.thumbnail, .extension-review, #comment-input-box")
                    .length()
                    > 0
                {
                    row.remove();
                }
            }
            col.select(
                ".well, .extension-review, #comment, #comment-input-box, #comment-box, .login-layer, script, style, img",
            )
            .remove();
            (col.inner_html().to_string(), vids)
        } else {
            (String::new(), vids)
        }
    };

    let (marked_desc, inline_videos) = crate::services::video_embed::description(&raw_desc);
    for v in inline_videos {
        if !video_urls.iter().any(|existing| existing == &v) && video_urls.len() < 12 {
            video_urls.push(v);
        }
    }
    let video_url = video_urls.first().cloned();
    let content = clean_editor_html(&marked_desc);
    if title.is_empty() || content.trim().is_empty() || content.len() > 60000 {
        return None;
    }
    let summary = doc
        .select("meta[name='description'], meta[property='og:description']")
        .attr("content")
        .map(|s| decode_basic_entities(&s).chars().take(400).collect::<String>())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            let preview = plain_preview(&content, 360);
            if preview.is_empty() {
                title.chars().take(400).collect()
            } else {
                preview
            }
        });

    let (mut ids, mut cms_values, mut unknown, legacy_specs) =
        parse_occom_compatibility_versions(&compat_raw, options);
    let (text_ids, mut php_values, text_cms, text_unknown) =
        match_text_specs(&format!("{title} {compat_raw} {summary}"), options);
    for tid in text_ids {
        if !ids.contains(&tid) {
            ids.push(tid);
        }
    }
    for c in text_cms {
        if !cms_values.iter().any(|x| x.eq_ignore_ascii_case(&c)) {
            cms_values.push(c);
        }
    }
    // OpenCart.com sidebar has no PHP row; if PHP wasn't in title/summary, scan description text
    if php_values.is_empty() {
        let desc_preview = plain_preview(&content, 4000);
        let (desc_ids, desc_php, _, _) = match_text_specs(&desc_preview, options);
        for p in desc_php {
            if !php_values.iter().any(|x| x == &p) {
                php_values.push(p);
            }
        }
        for did in desc_ids {
            if options.iter().any(|(oid, k, _)| *oid == did && k == "php") && !ids.contains(&did) {
                ids.push(did);
            }
        }
    }
    if cms_values.is_empty() {
        for u in text_unknown {
            if !unknown.iter().any(|x| x == &u) {
                unknown.push(u);
            }
        }
    }
    ids.sort_unstable();
    ids.dedup();

    let (changelog_entries, changelog_md, changes) =
        extract_changelog(&doc, "#tab-changelog, #tab-whatsnew, .changelog");
    let faq_pairs = extract_faq_pairs(&doc);
    let faq_json = (!faq_pairs.is_empty())
        .then(|| serde_json::to_string(&faq_pairs).ok())
        .flatten();
    let suggested_category = suggest_category_hint(&title, &summary);
    let slug = slugify_ascii_title(&title, &format!("occom-{id}"));
    Some(json!({
        "title": title,
        "title_truncated": title_truncated,
        "original_title": title_truncated.then_some(&raw_title),
        "summary": summary,
        "price": Value::Null,
        "effective": Value::Null,
        "source_price_usd": source_price_usd,
        "trial": is_trial(&raw_title),
        "free": free,
        "review_only": true,
        "special": false,
        "php": php_values,
        "cms": cms_values,
        "images": images,
        "video_url": video_url,
        "video_urls": video_urls,
        "videos_count": video_urls.len(),
        "suggested_category": suggested_category,
        "changes": changes,
        "changelog_entries": changelog_entries,
        "changelog_md": changelog_md,
        "faq": faq_json,
        "faq_pairs": faq_pairs,
        "content": content,
        "slug": slug,
        "external_id": format!("occom:{id}"),
        "source_kind": "opencartcom",
        "source_label": SourceKind::OpenCartCom.label(),
        "lang": "en",
        "specs": ids,
        "unmatched": unknown,
        "legacy_specs": legacy_specs,
    }))
}

fn card_for(
    kind: SourceKind,
    html: &str,
    owner: &str,
    source_url: &str,
    options: &[(i64, String, String)],
) -> Option<Value> {
    match kind {
        SourceKind::LiveOpenCart => card_with_url(html, owner, source_url, options),
        SourceKind::ProDelo => card_prodelo(html, owner, source_url, options),
        SourceKind::OpenCartForum => card_ocf(html, owner, source_url, options),
        SourceKind::OpenCartCom => card_occom(html, owner, source_url, options),
    }
}

// Candidates are advisory only. Names, including near matches, never authorise updates.
fn words(title: &str) -> Vec<String> {
    title
        .to_lowercase()
        .replace('ё', "е")
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| {
            !matches!(
                *s,
                "" | "модуль"
                    | "модуля"
                    | "для"
                    | "opencart"
                    | "ocstore"
                    | "в"
                    | "на"
                    | "и"
                    | "по"
                    | "через"
                    | "от"
                    | "без"
                    | "с"
                    | "к"
            )
        })
        .map(str::to_owned)
        .collect()
}

pub(super) fn similarity(source: &str, local: &str) -> u8 {
    title_matcher(source)(local)
}

pub(super) fn title_matcher(source: &str) -> impl Fn(&str) -> u8 + use<> {
    let a = words(source);
    move |local| title_score(&a, &words(local))
}

fn title_score(a: &[String], b: &[String]) -> u8 {
    if a.is_empty() || b.is_empty() {
        return 0;
    }
    if a == b {
        return 100;
    }
    if ["lite", "pro", "premium"]
        .iter()
        .any(|tier| a.iter().any(|w| w == tier) != b.iter().any(|w| w == tier))
    {
        return 0;
    }
    let same_prefix = a.iter().zip(b).take_while(|(l, r)| l == r).count();
    let distinctive = |w: &String| {
        w.chars().count() >= 5
            && !matches!(
                w.as_str(),
                "быстрый"
                    | "вход"
                    | "модули"
                    | "редактор"
                    | "массовый"
                    | "товаров"
                    | "оплата"
                    | "менеджер"
                    | "поиск"
                    | "индексация"
                    | "склад"
                    | "google"
                    | "авторизация"
                    | "заказов"
                    | "каталог"
                    | "доставка"
                    | "установка"
            )
    };
    if same_prefix >= 2 && (same_prefix >= 3 || a[0].chars().count() + a[1].chars().count() >= 8) {
        return 90;
    }
    if distinctive(&b[0]) && a.contains(&b[0]) {
        return 80;
    }
    if distinctive(&a[0]) && b.contains(&a[0]) {
        return 70;
    }
    0
}

fn format_rub_kopecks(kopecks: i64) -> String {
    if kopecks <= 0 {
        return "Бесплатно".into();
    }
    let rub = kopecks / 100;
    let kop = kopecks % 100;
    if kop == 0 {
        format!("{rub} ₽")
    } else {
        format!("{rub}.{kop:02} ₽")
    }
}

fn plain_preview(html: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => {
                in_tag = true;
                out.push(' ');
            }
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(max_chars)
        .collect()
}

fn sorted_string_list(val: &Value) -> Vec<String> {
    let mut items: Vec<String> = val
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect();
    items.sort_by_key(|s| s.to_lowercase());
    items.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    items
}

fn build_diff_entries(item: &Value, local: &Value) -> Vec<Value> {
    let mut diffs = Vec::new();

    if let Some(src_price_str) = item["price"].as_str() {
        if let Some(src_kopecks) = super::seller_products::amount(src_price_str) {
            let local_kopecks = local["price"].as_i64().unwrap_or(0);
            diffs.push(json!({
                "field": "price",
                "label": "Цена",
                "local": format_rub_kopecks(local_kopecks),
                "source": format_rub_kopecks(src_kopecks),
                "changed": local_kopecks != src_kopecks,
            }));
        }
    }

    let local_summary = local["summary"].as_str().unwrap_or_default().trim();
    let src_summary = item["summary"].as_str().unwrap_or_default().trim();
    if !src_summary.is_empty() {
        diffs.push(json!({
            "field": "summary",
            "label": "Краткое описание",
            "local": local_summary,
            "source": src_summary,
            "changed": local_summary != src_summary,
        }));
    }

    let local_cms = sorted_string_list(&local["cms"]);
    let src_cms = sorted_string_list(&item["cms"]);
    let local_php = sorted_string_list(&local["php"]);
    let src_php = sorted_string_list(&item["php"]);
    if !src_cms.is_empty() || !src_php.is_empty() {
        let local_compat = format!(
            "CMS: {} | PHP: {}",
            if local_cms.is_empty() { "—".into() } else { local_cms.join(", ") },
            if local_php.is_empty() { "—".into() } else { local_php.join(", ") },
        );
        let src_compat = format!(
            "CMS: {} | PHP: {}",
            if src_cms.is_empty() { "—".into() } else { src_cms.join(", ") },
            if src_php.is_empty() { "—".into() } else { src_php.join(", ") },
        );
        diffs.push(json!({
            "field": "specs",
            "label": "Совместимость CMS / PHP",
            "local": local_compat,
            "source": src_compat,
            "changed": local_compat.to_lowercase() != src_compat.to_lowercase(),
        }));
    }

    let local_content = local["content_preview"].as_str().unwrap_or_default().trim();
    let src_content = plain_preview(item["content"].as_str().unwrap_or_default(), 280);
    if !src_content.is_empty() {
        diffs.push(json!({
            "field": "content",
            "label": "Полное описание",
            "local": local_content,
            "source": src_content,
            "changed": local_content != src_content,
        }));
    }

    let local_changelog = local["changelog_md"].as_str().unwrap_or_default().trim();
    let src_changelog = item["changelog_md"].as_str().unwrap_or_default().trim();
    if !src_changelog.is_empty() {
        let local_cl_short: String = local_changelog.chars().take(240).collect();
        let src_cl_short: String = src_changelog.chars().take(240).collect();
        diffs.push(json!({
            "field": "changelog_md",
            "label": "История версий",
            "local": if local_cl_short.is_empty() { "Не заполнена".into() } else { local_cl_short.clone() },
            "source": src_cl_short.clone(),
            "changed": local_cl_short != src_cl_short,
        }));
    }

    diffs
}

fn latin_tech_tokens(text: &str) -> Vec<String> {
    let mut tokens: Vec<String> = text
        .to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| {
            t.len() >= 3
                && !matches!(
                    *t,
                    "the"
                        | "and"
                        | "for"
                        | "with"
                        | "from"
                        | "opencart"
                        | "ocstore"
                        | "oc3"
                        | "oc4"
                        | "module"
                        | "extension"
                        | "plugin"
                        | "pro"
                        | "lite"
                        | "free"
                        | "auto"
                        | "php"
                        | "com"
                        | "new"
                        | "store"
                        | "shop"
                )
        })
        .map(str::to_owned)
        .collect();
    tokens.sort();
    tokens.dedup();
    tokens
}

fn bilingual_score(en_title: &str, en_summary: &str, local: &Value, ext_id: &str) -> (u8, &'static str) {
    if !ext_id.is_empty()
        && local["en_external_id"]
            .as_str()
            .is_some_and(|existing| existing == ext_id)
    {
        return (120, "Уже привязана по внешнему ID");
    }
    let ru_title = local["title"].as_str().unwrap_or_default();
    let ru_summary = local["summary"].as_str().unwrap_or_default();
    let base_sim = similarity(en_title, ru_title);
    if base_sim >= 70 {
        return (base_sim, "Совпадение названия");
    }
    let en_tokens = latin_tech_tokens(&format!("{en_title} {en_summary}"));
    let ru_tokens = latin_tech_tokens(&format!("{ru_title} {ru_summary}"));
    let shared = en_tokens
        .iter()
        .filter(|tok| ru_tokens.contains(tok))
        .count();
    if shared >= 2 {
        (85, "Общие ключевые термины")
    } else if shared == 1 {
        (65, "Совпадение бренда / технологии")
    } else {
        (0, "")
    }
}

fn compare(item: &mut Value, own: &[Value]) {
    let title = item["title"].as_str().unwrap_or_default();
    let summary = item["summary"].as_str().unwrap_or_default();
    let ext_id = item["external_id"].as_str().unwrap_or_default();
    let trial = item["trial"] == true;
    let is_en = item["lang"].as_str() == Some("en");

    if is_en {
        let mut bi_hits = own
            .iter()
            .filter_map(|m| {
                let (score, reason) = bilingual_score(title, summary, m, ext_id);
                if score == 0 {
                    return None;
                }
                let mut v = json!({
                    "id": m["id"],
                    "slug": m["slug"],
                    "title": m["title"],
                    "has_en": m["has_en"],
                    "score": score,
                    "reason": reason,
                });
                if m["en_external_id"].as_str() == Some(ext_id) {
                    v["already_linked"] = json!(true);
                }
                Some((score, v))
            })
            .collect::<Vec<_>>();
        bi_hits.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
        let candidates: Vec<Value> = bi_hits.into_iter().take(5).map(|(_, v)| v).collect();
        if !candidates.is_empty() {
            item["bilingual_candidates"] = Value::Array(candidates);
        }
        return;
    }

    let score_title = title_matcher(title);
    let mut hits = own
        .iter()
        .filter_map(|m| {
            let name = m["title"].as_str()?;
            let linked_row = m["external_id"].is_string() && m["external_id"] == item["external_id"];
            let linked_ext = m["external_ids"]
                .as_array()
                .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some(ext_id)));
            let linked = linked_row || linked_ext;
            let score = if linked { 110 } else { score_title(name) };
            if score == 0 {
                return None;
            }
            let mut v = m.clone();
            v["reason"] = json!(match score {
                110 => "Идентификатор источника",
                100 => "Название",
                _ if trial => "Возможная основная версия",
                _ => "Сходное название",
            });
            let diffs = build_diff_entries(item, m);
            let changed_count = diffs.iter().filter(|d| d["changed"] == true).count();
            v["diff"] = Value::Array(diffs);
            v["diff_changed_count"] = json!(changed_count);
            Some((score, v))
        })
        .collect::<Vec<_>>();
    hits.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    if let Some((best, _)) = hits.first() {
        let best = *best;
        let candidates = hits
            .into_iter()
            .take_while(|(rank, _)| *rank == best)
            .take(4)
            .map(|(_, m)| m)
            .collect::<Vec<_>>();
        item["matches"] = Value::Array(candidates.iter().map(|m| m["slug"].clone()).collect());
        item["candidates"] = Value::Array(candidates);
    }
}

const CATALOG: &str = r#"
SELECT jsonb_build_object('id',m.id,'slug',m.slug,'title',m.title,'version',m.current_version,
 'status',m.status,'price',m.price_kopecks,'effective',module_public_unit_price(m.id,m.price_kopecks),
 'summary',m.short_summary,
 'content_preview',left(btrim(regexp_replace(m.description_html, '<[^>]+>', ' ', 'g')), 280),
 'changelog_md',left(m.changelog_md, 600),
 'has_en',EXISTS(SELECT 1 FROM module_translations t WHERE t.module_id=m.id AND t.lang='en'),
 'en_external_id',(SELECT l.external_id FROM module_external_links l WHERE l.module_id=m.id AND l.seller_id=m.seller_id AND l.lang='en' LIMIT 1),
 'external_ids',ARRAY(SELECT l.external_id FROM module_external_links l WHERE l.module_id=m.id AND l.seller_id=m.seller_id),
 'cover',m.cover_url,'gallery',jsonb_array_length(m.gallery_media),'php',m.compatible_php,
 'cms',ARRAY(SELECT coalesce((SELECT b.label FROM cms_builds b WHERE b.code=build LIMIT 1),build)
    FROM unnest(m.compatible_builds) build),'external_id',r.external_id,
 'docs',ARRAY(SELECT d.title FROM module_docs_pages d WHERE d.module_id=m.id ORDER BY d.sort_order LIMIT 50),
 'releases',files.approved,'check_versions',files.check_versions)
FROM modules m CROSS JOIN LATERAL (
 SELECT count(*) AS approved,array_agg(f.version ORDER BY f.version)
   FILTER(WHERE f.security_scan_status IS DISTINCT FROM 'clean') AS check_versions
 FROM module_releases f WHERE f.module_id=m.id AND f.release_status='approved'
) files LEFT JOIN import_rows r ON r.seller=m.seller_id AND r.module_id=m.id AND r.source_id=$2 AND r.phase='saved'
WHERE m.seller_id=$1 ORDER BY m.id
"#;

enum FetchError {
    NotFound,
    DisallowedByRobots,
    Paused(u64),
    RateLimited(Option<u64>),
    AntiBot(u64),
    Blocked,
    Timeout,
    InvalidContent,
    Network,
}

impl From<crate::services::polite_http::PoliteError> for FetchError {
    fn from(err: crate::services::polite_http::PoliteError) -> Self {
        use crate::services::polite_http::PoliteError as PE;
        match err {
            PE::DisallowedByRobots => Self::DisallowedByRobots,
            PE::Paused(s) => Self::Paused(s),
            PE::RateLimited(s) => Self::RateLimited(s),
            PE::AntiBot(s) => Self::AntiBot(s),
            PE::Blocked => Self::Blocked,
            PE::NotFound => Self::NotFound,
            PE::Timeout => Self::Timeout,
            PE::InvalidContent => Self::InvalidContent,
            PE::Network => Self::Network,
        }
    }
}

impl FetchError {
    fn is_halt_signal(&self) -> bool {
        matches!(
            self,
            Self::Paused(_) | Self::RateLimited(_) | Self::AntiBot(_)
        )
    }

    fn pause_secs(&self) -> Option<u64> {
        match self {
            Self::Paused(s) | Self::AntiBot(s) => Some(*s),
            Self::RateLimited(s) => *s,
            _ => None,
        }
    }

    fn user_message(self, source_label: &str) -> String {
        match self {
            Self::NotFound => format!(
                "Профиль на {source_label} не найден (HTTP 404). Проверьте написание имени автора в ссылке."
            ),
            Self::DisallowedByRobots => format!(
                "Правила robots.txt на {source_label} запрещают автоматическое чтение этой страницы. Загрузите сохранённый .html, .ocmod.zip или используйте букмарклет."
            ),
            Self::Paused(secs) => format!(
                "Пауза для бережной работы с {source_label}: повторите через {secs} сек. Прогресс сохранён — можно продолжить с места остановки."
            ),
            Self::RateLimited(Some(secs)) => format!(
                "{source_label} попросил снизить частоту запросов (пауза {secs} сек). Прогресс сохранён — продолжите позже или загрузите .html / .ocmod.zip."
            ),
            Self::RateLimited(None) => format!(
                "{source_label} временно ограничил частоту запросов. Повторите через 2 минуты или нажмите «Перенесите за меня (Консьерж)»."
            ),
            Self::AntiBot(secs) => format!(
                "{source_label} показал страницу проверки доступа (пауза {secs} сек). Используйте букмарклет в своём браузере, загрузку сохранённого .html, .ocmod.zip или бесплатного «Консьержа»."
            ),
            Self::Blocked => format!(
                "{source_label} отклонил запрос. Повторите позже или воспользуйтесь букмарклетом / сохранённым .html / .ocmod.zip."
            ),
            Self::Timeout => format!(
                "{source_label} отвечает слишком долго (таймаут). Повторите попытку через минуту."
            ),
            Self::InvalidContent => format!(
                "Страница {source_label} вернула неподдерживаемый формат или превысила лимит 1.5 МБ."
            ),
            Self::Network => format!(
                "Не удалось подключиться к {source_label}. Проверьте адрес профиля или повторите через минуту."
            ),
        }
    }

    fn card_reason(self) -> &'static str {
        match self {
            Self::NotFound => "Страница удалена или перемещена (404)",
            Self::DisallowedByRobots => "Чтение ограничено правилами robots.txt площадки",
            Self::Paused(_) => "Пауза для бережной загрузки (прогресс сохранён)",
            Self::RateLimited(_) => "Площадка попросила снизить частоту (429/503)",
            Self::AntiBot(_) => "Страница проверки доступа площадки",
            Self::Blocked => "Доступ к карточке ограничен площадкой (403)",
            Self::Timeout => "Таймаут загрузки карточки",
            Self::InvalidContent => "Некорректный HTML или размер > 1.5 МБ",
            Self::Network => "Сетевая ошибка при чтении карточки",
        }
    }
}

fn is_antibot_challenge(body: &str) -> bool {
    let head = body.get(..4096).unwrap_or(body).to_ascii_lowercase();
    head.contains("<title>just a moment")
        || head.contains("cf-browser-verification")
        || head.contains("/cdn-cgi/challenge-platform")
        || head.contains("ddos-guard")
}

fn sha256_hex(raw: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(raw.as_bytes());
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

#[derive(serde::Deserialize)]
pub struct Source {
    id: Uuid,
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    resume: bool,
}

#[derive(serde::Deserialize)]
pub struct CheckpointQuery {
    source: Uuid,
}

#[derive(sqlx::FromRow)]
struct PageCacheRow {
    etag: Option<String>,
    last_modified: Option<String>,
    parsed_card: Option<Value>,
    is_fresh: bool,
}

#[derive(sqlx::FromRow)]
struct ScanCheckpointRow {
    mode: String,
    status: String,
    discovered_urls: Value,
    parsed_modules: Value,
    error_details: Value,
    pages_scanned: i16,
    next_index: i32,
    truncated: bool,
    pause_reason: String,
    retry_after_secs: i64,
}

pub async fn checkpoint_status(
    State(s): State<AppState>,
    h: HeaderMap,
    axum::extract::Query(q): axum::extract::Query<CheckpointQuery>,
) -> Result<axum::response::Response, AppError> {
    let seller = seller_id(&s, &h).await?;
    let row: Option<ScanCheckpointRow> = sqlx::query_as(
        "SELECT
            mode,
            status,
            discovered_urls,
            parsed_modules,
            error_details,
            pages_scanned,
            next_index,
            truncated,
            pause_reason,
            CASE
                WHEN retry_after_at IS NULL THEN 0::bigint
                ELSE greatest(0, ceil(extract(epoch FROM (retry_after_at - now())))::bigint)
            END AS retry_after_secs
         FROM import_scan_checkpoints
         WHERE seller_id = $1
           AND source_id = $2
           AND status IN ('paused_rate_limit', 'paused_user')
           AND updated_at > now() - interval '24 hours'",
    )
    .bind(seller)
    .bind(q.source)
    .fetch_optional(&s.db)
    .await?;
    let payload = match row {
        Some(r) => {
            let total = r
                .discovered_urls
                .as_array()
                .map(|a| a.len())
                .unwrap_or(0);
            if total == 0 || (r.next_index as usize) >= total {
                json!({ "checkpoint": Value::Null })
            } else {
                json!({
                    "checkpoint": {
                        "mode": r.mode,
                        "status": r.status,
                        "total": total,
                        "next_index": r.next_index,
                        "parsed_count": r.parsed_modules.as_array().map(|a| a.len()).unwrap_or(0),
                        "pages_scanned": r.pages_scanned,
                        "pause_reason": r.pause_reason,
                        "retry_after_secs": r.retry_after_secs,
                    }
                })
            }
        }
        None => json!({ "checkpoint": Value::Null }),
    };
    Ok(super::session::no_store(Json(payload)))
}

async fn load_page_cache(pool: &sqlx::PgPool, url: &str) -> Option<PageCacheRow> {
    sqlx::query_as(
        "SELECT
            etag,
            last_modified,
            parsed_card,
            (expires_at > now()) AS is_fresh
         FROM import_page_cache
         WHERE url = $1",
    )
    .bind(url)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
}

async fn save_page_cache(
    pool: &sqlx::PgPool,
    url: &str,
    etag: Option<&str>,
    last_modified: Option<&str>,
    content_hash: &str,
    parsed_card: Option<&Value>,
    ttl_hours: i32,
) {
    let host = url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .unwrap_or_default();
    if host.is_empty() || url.len() > 600 {
        return;
    }
    let _ = sqlx::query(
        "INSERT INTO import_page_cache (url, host, etag, last_modified, content_hash, parsed_card, status_code, fetched_at, expires_at)
         VALUES ($1, $2, $3, $4, $5, $6, 200, now(), now() + make_interval(hours => $7))
         ON CONFLICT (url) DO UPDATE
         SET etag = coalesce(EXCLUDED.etag, import_page_cache.etag),
             last_modified = coalesce(EXCLUDED.last_modified, import_page_cache.last_modified),
             content_hash = EXCLUDED.content_hash,
             parsed_card = coalesce(EXCLUDED.parsed_card, import_page_cache.parsed_card),
             status_code = 200,
             fetched_at = now(),
             expires_at = EXCLUDED.expires_at",
    )
    .bind(url)
    .bind(host)
    .bind(etag)
    .bind(last_modified)
    .bind(content_hash)
    .bind(parsed_card)
    .bind(ttl_hours.clamp(1, 72))
    .execute(pool)
    .await;
}

async fn touch_page_cache(pool: &sqlx::PgPool, url: &str, ttl_hours: i32) {
    let _ = sqlx::query(
        "UPDATE import_page_cache
         SET fetched_at = now(), expires_at = now() + make_interval(hours => $2)
         WHERE url = $1",
    )
    .bind(url)
    .bind(ttl_hours.clamp(1, 72))
    .execute(pool)
    .await;
}

#[allow(clippy::too_many_arguments)]
async fn save_scan_checkpoint(
    pool: &sqlx::PgPool,
    seller_id: Uuid,
    source_id: Uuid,
    mode: &str,
    status: &str,
    discovered_urls: &[String],
    parsed_modules: &[Value],
    error_details: &[Value],
    pages_scanned: u8,
    next_index: usize,
    truncated: bool,
    pause_reason: &str,
    retry_after_secs: Option<u64>,
) {
    let urls_val = json!(discovered_urls);
    let mods_val = json!(parsed_modules);
    let errs_val = json!(error_details);
    let retry_secs_i64 = retry_after_secs.map(|s| s as i64).unwrap_or(0);
    let _ = sqlx::query(
        "INSERT INTO import_scan_checkpoints (
            seller_id, source_id, mode, status, discovered_urls, parsed_modules, error_details,
            pages_scanned, next_index, truncated, pause_reason, retry_after_at, updated_at
         )
         VALUES (
            $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11,
            CASE WHEN $12 > 0 THEN now() + make_interval(secs => $12) ELSE NULL END,
            now()
         )
         ON CONFLICT (seller_id, source_id) DO UPDATE
         SET mode = EXCLUDED.mode,
             status = EXCLUDED.status,
             discovered_urls = EXCLUDED.discovered_urls,
             parsed_modules = EXCLUDED.parsed_modules,
             error_details = EXCLUDED.error_details,
             pages_scanned = EXCLUDED.pages_scanned,
             next_index = EXCLUDED.next_index,
             truncated = EXCLUDED.truncated,
             pause_reason = EXCLUDED.pause_reason,
             retry_after_at = EXCLUDED.retry_after_at,
             updated_at = now()",
    )
    .bind(seller_id)
    .bind(source_id)
    .bind(mode)
    .bind(status)
    .bind(urls_val)
    .bind(mods_val)
    .bind(errs_val)
    .bind(pages_scanned as i16)
    .bind(next_index as i32)
    .bind(truncated)
    .bind(pause_reason.chars().take(240).collect::<String>())
    .bind(retry_secs_i64)
    .execute(pool)
    .await;
}

struct PreparedScan {
    seller: Uuid,
    source_id: Uuid,
    owner: String,
    kind: SourceKind,
    mode: &'static str,
    batch_limit: usize,
    max_pages: u8,
    resume: bool,
    seller_guard: SellerGuard,
    permit: tokio::sync::SemaphorePermit<'static>,
}

async fn prepare_scan(
    s: &AppState,
    h: &HeaderMap,
    input: &Source,
) -> Result<PreparedScan, AppError> {
    require_same_origin(s, h)?;
    let seller = seller_id(s, h).await?;
    let seller_guard = SellerGuard::acquire(seller)
        .ok_or_else(|| AppError::BadRequest("Ваш перенос уже выполняется.".into()))?;
    let permit = LIMIT
        .try_acquire()
        .map_err(|_| AppError::BadRequest("Очередь переносов занята. Повторите через минуту.".into()))?;
    let source_row = sqlx::query_as::<_, (String, i64)>(
        "SELECT address,
                greatest(0, ceil(extract(epoch FROM (last_preview + interval '2 minutes' - now())))::bigint) AS wait_secs
         FROM import_sources
         WHERE id=$1 AND seller=$2 AND phase='verified'",
    )
    .bind(input.id)
    .bind(seller)
    .fetch_optional(&s.db)
    .await?
    .filter(|(addr, _)| profile(addr))
    .ok_or(AppError::Forbidden)?;

    // Allow immediate resume when a previous checkpoint is waiting after a brief pause/abort.
    let can_bypass_cooldown = if input.resume {
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(
                SELECT 1 FROM import_scan_checkpoints
                WHERE seller_id = $1 AND source_id = $2
                  AND status IN ('paused_rate_limit', 'paused_user')
                  AND updated_at > now() - interval '24 hours'
                  AND (retry_after_at IS NULL OR retry_after_at <= now())
             )",
        )
        .bind(seller)
        .bind(input.id)
        .fetch_one(&s.db)
        .await
        .unwrap_or(false)
    } else {
        false
    };

    if source_row.1 > 0 && !can_bypass_cooldown {
        return Err(AppError::BadRequest(format!(
            "Повторное чтение профиля доступно через {} сек.",
            source_row.1
        )));
    }
    let owner = if can_bypass_cooldown {
        sqlx::query_scalar::<_, String>(
            "UPDATE import_sources SET last_preview=now() WHERE id=$1 AND seller=$2 AND phase='verified' RETURNING address",
        )
        .bind(input.id)
        .bind(seller)
        .fetch_optional(&s.db)
        .await?
    } else {
        sqlx::query_scalar::<_, String>(
            "UPDATE import_sources SET last_preview=now() WHERE id=$1 AND seller=$2 AND phase='verified' AND (last_preview IS NULL OR last_preview<now()-interval '2 minutes') RETURNING address",
        )
        .bind(input.id)
        .bind(seller)
        .fetch_optional(&s.db)
        .await?
    }
    .filter(|v| profile(v))
    .ok_or_else(|| AppError::BadRequest("Повторное чтение профиля доступно через 2 минуты.".into()))?;
    let kind = detect_profile(&owner).ok_or(AppError::Forbidden)?;
    let host = url::Url::parse(&owner)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .unwrap_or_default();
    if let Some(pause_secs) = s.polite_http.remaining_pause_secs(&host) {
        return Err(AppError::BadRequest(format!(
            "Пауза для бережной работы с {}: повторите через {pause_secs} сек.",
            kind.label()
        )));
    }
    let is_quick = input.mode.as_deref() == Some("quick");
    Ok(PreparedScan {
        seller,
        source_id: input.id,
        owner,
        kind,
        mode: if is_quick { "quick" } else { "careful" },
        batch_limit: if is_quick { LIVE_QUICK_LIMIT } else { LIVE_BATCH_LIMIT },
        max_pages: if is_quick { LIVE_QUICK_PAGES } else { LIVE_MAX_PAGES },
        resume: input.resume,
        seller_guard,
        permit,
    })
}

async fn emit_event(
    tx: &Option<tokio::sync::mpsc::Sender<Result<Event, Infallible>>>,
    name: &'static str,
    data: Value,
) -> bool {
    let Some(sender) = tx else {
        return true;
    };
    let ev = Event::default()
        .event(name)
        .retry(std::time::Duration::from_secs(3))
        .data(data.to_string());
    sender.send(Ok(ev)).await.is_ok()
}

async fn execute_profile_scan(
    s: AppState,
    prep: PreparedScan,
    sse_tx: Option<tokio::sync::mpsc::Sender<Result<Event, Infallible>>>,
) -> Result<Value, AppError> {
    let _seller_guard = prep.seller_guard;
    let _permit = prep.permit;
    let kind = prep.kind;
    let owner = prep.owner;
    let seller = prep.seller;
    let source_id = prep.source_id;
    let batch_limit = prep.batch_limit;
    let max_pages = prep.max_pages;
    let mode = prep.mode;
    let listing_url = listing_url_for(kind, &owner);
    let cache_ttl_hours = if mode == "quick" { 2 } else { 24 };

    let options_key = format!("specs:cms_php:v{}", s.cache.catalog_epoch());
    let db_opts = s.db.clone();
    let (options, own) = tokio::try_join!(
        s.cache.get_or_load(
            options_key,
            |rows: &Vec<(i64, String, String)>| (rows.len() * 64).min(u32::MAX as usize) as u32,
            move || async move {
                Ok(sqlx::query_as::<_, (i64, String, String)>(
                    "SELECT o.id,g.kind,o.label FROM spec_options o JOIN spec_groups g ON g.id=o.group_id WHERE g.kind IN ('cms','php')",
                )
                .fetch_all(&db_opts)
                .await?)
            },
        ),
        async {
            Ok::<Vec<Value>, AppError>(
                sqlx::query_scalar::<_, Value>(CATALOG)
                    .bind(seller)
                    .bind(source_id)
                    .fetch_all(&s.db)
                    .await?,
            )
        }
    )?;

    let mut urls: Vec<String> = Vec::new();
    let mut rows: Vec<Value> = Vec::new();
    let mut error_details: Vec<Value> = Vec::new();
    let mut pages_scanned: u8 = 0;
    let mut truncated = false;
    let mut start_idx: usize = 0;
    let mut resumed_from: usize = 0;
    let mut cache_hits: usize = 0;
    let mut paused_early = false;
    let mut pause_reason = String::new();
    let mut pause_retry_secs: Option<u64> = None;

    if prep.resume {
        if let Ok(Some(cp)) = sqlx::query_as::<_, ScanCheckpointRow>(
            "SELECT
                mode, status, discovered_urls, parsed_modules, error_details,
                pages_scanned, next_index, truncated, pause_reason,
                CASE
                    WHEN retry_after_at IS NULL THEN 0::bigint
                    ELSE greatest(0, ceil(extract(epoch FROM (retry_after_at - now())))::bigint)
                END AS retry_after_secs
             FROM import_scan_checkpoints
             WHERE seller_id = $1 AND source_id = $2
               AND status IN ('paused_rate_limit', 'paused_user')
               AND updated_at > now() - interval '24 hours'",
        )
        .bind(seller)
        .bind(source_id)
        .fetch_optional(&s.db)
        .await
        {
            if let Some(arr) = cp.discovered_urls.as_array() {
                urls = arr
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect();
            }
            if let Some(arr) = cp.parsed_modules.as_array() {
                rows = arr.clone();
            }
            if let Some(arr) = cp.error_details.as_array() {
                error_details = arr.clone();
            }
            pages_scanned = cp.pages_scanned.max(0) as u8;
            truncated = cp.truncated;
            start_idx = (cp.next_index.max(0) as usize).min(urls.len());
            resumed_from = start_idx;
        }
    }

    if urls.is_empty() {
        if !emit_event(
            &sse_tx,
            "stage",
            json!({
                "stage": "listing",
                "source_label": kind.label(),
                "page": 1,
                "found": 0,
                "mode": mode,
            }),
        )
        .await
        {
            return Err(AppError::BadRequest("Отменено".into()));
        }

        let first_html = match s
            .polite_http
            .fetch_html(
                &listing_url,
                crate::services::polite_http::RequestKind::Listing,
                None,
                None,
                None,
                MAX_HTML_BYTES,
                is_antibot_challenge,
            )
            .await
        {
            Ok((crate::services::polite_http::PoliteFetchResult::Fresh { body, .. }, waited_ms)) => {
                if waited_ms >= 450 {
                    let _ = emit_event(
                        &sse_tx,
                        "wait",
                        json!({ "ms": waited_ms, "secs": (waited_ms as f64 / 1000.0).ceil() as u64, "reason": "pacing" }),
                    )
                    .await;
                }
                body
            }
            Ok((crate::services::polite_http::PoliteFetchResult::NotModified { .. }, _)) => {
                String::new()
            }
            Err(pe) => {
                let fe: FetchError = pe.into();
                return Err(AppError::BadRequest(fe.user_message(kind.label())));
            }
        };

        let first_page_raw = if matches!(kind, SourceKind::LiveOpenCart) {
            links_raw(&first_html, batch_limit + 10)
        } else {
            links_for(kind, &first_html, &owner)
        };
        truncated = first_page_raw.len() > batch_limit;
        urls = first_page_raw.into_iter().take(batch_limit).collect();
        pages_scanned = 1;
        if !emit_event(
            &sse_tx,
            "stage",
            json!({
                "stage": "listing",
                "source_label": kind.label(),
                "page": pages_scanned,
                "found": urls.len(),
                "mode": mode,
            }),
        )
        .await
        {
            return Err(AppError::BadRequest("Отменено".into()));
        }

        let next_pages: Vec<String> = pagination_pages(kind, &first_html, &owner)
            .into_iter()
            .take(max_pages.saturating_sub(1) as usize)
            .collect();
        if !next_pages.is_empty() && urls.len() >= batch_limit {
            truncated = true;
        }
        let mut prev_page_url = listing_url.clone();
        for next_page in next_pages {
            if urls.len() >= batch_limit {
                truncated = true;
                break;
            }
            if sse_tx.as_ref().is_some_and(|tx| tx.is_closed()) {
                save_scan_checkpoint(
                    &s.db,
                    seller,
                    source_id,
                    mode,
                    "paused_user",
                    &urls,
                    &rows,
                    &error_details,
                    pages_scanned,
                    0,
                    truncated,
                    "Сканирование остановлено автором",
                    None,
                )
                .await;
                return Err(AppError::BadRequest("Сканирование остановлено.".into()));
            }
            match s
                .polite_http
                .fetch_html(
                    &next_page,
                    crate::services::polite_http::RequestKind::Listing,
                    Some(&prev_page_url),
                    None,
                    None,
                    MAX_HTML_BYTES,
                    is_antibot_challenge,
                )
                .await
            {
                Ok((
                    crate::services::polite_http::PoliteFetchResult::Fresh { body: page_html, .. },
                    waited_ms,
                )) => {
                    if waited_ms >= 450 {
                        let _ = emit_event(
                            &sse_tx,
                            "wait",
                            json!({ "ms": waited_ms, "secs": (waited_ms as f64 / 1000.0).ceil() as u64, "reason": "pacing" }),
                        )
                        .await;
                    }
                    pages_scanned += 1;
                    prev_page_url = next_page;
                    let page_links = if matches!(kind, SourceKind::LiveOpenCart) {
                        links_raw(&page_html, batch_limit + 10)
                    } else {
                        links_for(kind, &page_html, &owner)
                    };
                    for link in page_links {
                        if !urls.contains(&link) {
                            if urls.len() == batch_limit {
                                truncated = true;
                                break;
                            }
                            urls.push(link);
                        }
                    }
                    if !emit_event(
                        &sse_tx,
                        "stage",
                        json!({
                            "stage": "listing",
                            "source_label": kind.label(),
                            "page": pages_scanned,
                            "found": urls.len(),
                            "mode": mode,
                        }),
                    )
                    .await
                    {
                        return Err(AppError::BadRequest("Отменено".into()));
                    }
                }
                Ok((crate::services::polite_http::PoliteFetchResult::NotModified { .. }, _)) => {
                    prev_page_url = next_page;
                }
                Err(pe) => {
                    let fe: FetchError = pe.into();
                    if fe.is_halt_signal() {
                        // Do NOT silently swallow 429/503/AntiBot/Paused — stop pagination immediately and save checkpoint!
                        paused_early = true;
                        pause_retry_secs = fe.pause_secs();
                        pause_reason = fe.user_message(kind.label());
                        save_scan_checkpoint(
                            &s.db,
                            seller,
                            source_id,
                            mode,
                            "paused_rate_limit",
                            &urls,
                            &rows,
                            &error_details,
                            pages_scanned,
                            0,
                            true,
                            &pause_reason,
                            pause_retry_secs,
                        )
                        .await;
                        let _ = emit_event(
                            &sse_tx,
                            "paused",
                            json!({
                                "reason": pause_reason,
                                "retry_after_secs": pause_retry_secs,
                                "saved_count": 0,
                                "remaining": urls.len(),
                                "checkpoint": true,
                            }),
                        )
                        .await;
                        break;
                    }
                    tracing::debug!(url = %next_page, reason = fe.card_reason(), "Listing pagination page skipped");
                }
            }
        }
    }

    let total = urls.len();
    if !emit_event(
        &sse_tx,
        "discovered",
        json!({
            "total": total,
            "pages_scanned": pages_scanned,
            "truncated": truncated,
            "source_label": kind.label(),
            "mode": mode,
            "resumed_from": resumed_from,
        }),
    )
    .await
    {
        return Err(AppError::BadRequest("Отменено".into()));
    }

    if !paused_early {
        for idx in start_idx..total {
            let url = &urls[idx];
            if sse_tx.as_ref().is_some_and(|tx| tx.is_closed()) {
                save_scan_checkpoint(
                    &s.db,
                    seller,
                    source_id,
                    mode,
                    "paused_user",
                    &urls,
                    &rows,
                    &error_details,
                    pages_scanned,
                    idx,
                    truncated,
                    "Сканирование остановлено автором",
                    None,
                )
                .await;
                return Err(AppError::BadRequest("Сканирование остановлено.".into()));
            }

            let cached = load_page_cache(&s.db, url).await;
            let (status, title) = if let Some(ref c) = cached
                && c.is_fresh
                && let Some(ref cached_card) = c.parsed_card
            {
                let mut item = cached_card.clone();
                let t = item
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .chars()
                    .take(90)
                    .collect::<String>();
                item["source_url"] = json!(url);
                compare(&mut item, &own);
                rows.push(item);
                cache_hits += 1;
                ("cache", t)
            } else {
                let req_etag = cached.as_ref().and_then(|c| c.etag.as_deref());
                let req_lm = cached.as_ref().and_then(|c| c.last_modified.as_deref());
                match s
                    .polite_http
                    .fetch_html(
                        url,
                        crate::services::polite_http::RequestKind::Card,
                        Some(&listing_url),
                        req_etag,
                        req_lm,
                        MAX_HTML_BYTES,
                        is_antibot_challenge,
                    )
                    .await
                {
                    Ok((
                        crate::services::polite_http::PoliteFetchResult::NotModified { .. },
                        waited_ms,
                    )) => {
                        if waited_ms >= 450 {
                            let _ = emit_event(
                                &sse_tx,
                                "wait",
                                json!({ "ms": waited_ms, "secs": (waited_ms as f64 / 1000.0).ceil() as u64, "reason": "pacing" }),
                            )
                            .await;
                        }
                        touch_page_cache(&s.db, url, cache_ttl_hours).await;
                        if let Some(mut item) = cached.and_then(|c| c.parsed_card) {
                            let t = item
                                .get("title")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .chars()
                                .take(90)
                                .collect::<String>();
                            item["source_url"] = json!(url);
                            compare(&mut item, &own);
                            rows.push(item);
                            cache_hits += 1;
                            ("cache_304", t)
                        } else {
                            error_details.push(json!({
                                "url": url,
                                "reason": "Сервер вернул 304 Not Modified, но кэш карточки пуст",
                            }));
                            ("error", String::new())
                        }
                    }
                    Ok((
                        crate::services::polite_http::PoliteFetchResult::Fresh {
                            body: card_html,
                            etag,
                            last_modified,
                            ..
                        },
                        waited_ms,
                    )) => {
                        if waited_ms >= 450 {
                            let _ = emit_event(
                                &sse_tx,
                                "wait",
                                json!({ "ms": waited_ms, "secs": (waited_ms as f64 / 1000.0).ceil() as u64, "reason": "pacing" }),
                            )
                            .await;
                        }
                        let content_hash = sha256_hex(&card_html);
                        if let Some(mut item) =
                            card_for(kind, &card_html, &owner, url, options.as_slice())
                        {
                            save_page_cache(
                                &s.db,
                                url,
                                etag.as_deref(),
                                last_modified.as_deref(),
                                &content_hash,
                                Some(&item),
                                cache_ttl_hours,
                            )
                            .await;
                            let t = item
                                .get("title")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .chars()
                                .take(90)
                                .collect::<String>();
                            item["source_url"] = json!(url);
                            compare(&mut item, &own);
                            rows.push(item);
                            ("ok", t)
                        } else {
                            error_details.push(json!({
                                "url": url,
                                "reason": "Не удалось подтвердить автора или разобрать описание карточки",
                            }));
                            ("error", String::new())
                        }
                    }
                    Err(pe) => {
                        let fe: FetchError = pe.into();
                        if fe.is_halt_signal() {
                            paused_early = true;
                            pause_retry_secs = fe.pause_secs();
                            pause_reason = fe.user_message(kind.label());
                            save_scan_checkpoint(
                                &s.db,
                                seller,
                                source_id,
                                mode,
                                "paused_rate_limit",
                                &urls,
                                &rows,
                                &error_details,
                                pages_scanned,
                                idx,
                                truncated,
                                &pause_reason,
                                pause_retry_secs,
                            )
                            .await;
                            let _ = emit_event(
                                &sse_tx,
                                "paused",
                                json!({
                                    "reason": pause_reason,
                                    "retry_after_secs": pause_retry_secs,
                                    "saved_count": rows.len(),
                                    "remaining": total.saturating_sub(idx),
                                    "checkpoint": true,
                                }),
                            )
                            .await;
                            break;
                        }
                        error_details.push(json!({
                            "url": url,
                            "reason": fe.card_reason(),
                        }));
                        ("error", String::new())
                    }
                }
            };

            let done = idx + 1;
            if done % 5 == 0 && done < total {
                save_scan_checkpoint(
                    &s.db,
                    seller,
                    source_id,
                    mode,
                    "running",
                    &urls,
                    &rows,
                    &error_details,
                    pages_scanned,
                    done,
                    truncated,
                    "",
                    None,
                )
                .await;
            }
            if matches!(status, "cache" | "cache_304" | "ok")
                && let Some(latest_card) = rows.last()
            {
                let _ = emit_event(
                    &sse_tx,
                    "card",
                    json!({
                        "index": rows.len(),
                        "total": total,
                        "status": status,
                        "item": latest_card,
                    }),
                )
                .await;
            }
            if !emit_event(
                &sse_tx,
                "card_progress",
                json!({
                    "done": done,
                    "total": total,
                    "ok": rows.len(),
                    "errors": error_details.len(),
                    "cache_hits": cache_hits,
                    "title": title,
                    "status": status,
                }),
            )
            .await
            {
                save_scan_checkpoint(
                    &s.db,
                    seller,
                    source_id,
                    mode,
                    "paused_user",
                    &urls,
                    &rows,
                    &error_details,
                    pages_scanned,
                    done,
                    truncated,
                    "Сканирование остановлено автором",
                    None,
                )
                .await;
                return Err(AppError::BadRequest("Сканирование остановлено.".into()));
            }
        }
    }

    if !paused_early {
        let _ = sqlx::query(
            "UPDATE import_scan_checkpoints SET status = 'done', next_index = $3, pause_reason = '', retry_after_at = NULL, updated_at = now()
             WHERE seller_id = $1 AND source_id = $2",
        )
        .bind(seller)
        .bind(source_id)
        .bind(total as i32)
        .execute(&s.db)
        .await;
    }

    let valid = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM import_sources i JOIN users u ON u.id=i.seller WHERE i.id=$1 AND i.seller=$2 AND i.phase='verified' AND u.is_seller AND u.seller_status='approved' AND NOT u.is_anonymized)",
    )
    .bind(source_id)
    .bind(seller)
    .fetch_one(&s.db)
    .await?;
    if !valid {
        return Err(AppError::Forbidden);
    }

    let errors: Vec<String> = error_details
        .iter()
        .filter_map(|e| e.get("url").and_then(Value::as_str).map(str::to_owned))
        .collect();
    let own_modules: Vec<Value> = own
        .iter()
        .map(|m| {
            json!({
                "id": m["id"],
                "slug": m["slug"],
                "title": m["title"],
                "has_en": m["has_en"],
            })
        })
        .collect();

    Ok(json!({
        "modules": rows,
        "own_modules": own_modules,
        "total": total,
        "batch_limit": batch_limit,
        "mode": mode,
        "pages_scanned": pages_scanned,
        "truncated": truncated,
        "cache_hits": cache_hits,
        "resumed_from": resumed_from,
        "paused_early": paused_early,
        "pause_reason": pause_reason,
        "retry_after_secs": pause_retry_secs,
        "errors": errors,
        "error_details": error_details,
        "skipped": total.saturating_sub(rows.len() + errors.len()),
        "source_label": kind.label(),
    }))
}

pub async fn preview(
    State(s): State<AppState>,
    h: HeaderMap,
    Json(input): Json<Source>,
) -> Result<axum::response::Response, AppError> {
    let prep = prepare_scan(&s, &h, &input).await?;
    let payload = execute_profile_scan(s, prep, None).await?;
    Ok(super::session::no_store(Json(payload)))
}

pub async fn preview_stream(
    State(s): State<AppState>,
    h: HeaderMap,
    Json(input): Json<Source>,
) -> Result<axum::response::Response, AppError> {
    let prep = prepare_scan(&s, &h, &input).await?;
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Event, Infallible>>(64);
    tokio::spawn(async move {
        match execute_profile_scan(s, prep, Some(tx.clone())).await {
            Ok(payload) => {
                let _ = emit_event(&Some(tx), "result", payload).await;
            }
            Err(err) => {
                let msg = match err {
                    AppError::BadRequest(m) => m,
                    AppError::Forbidden => "Источник был отозван или недоступен.".into(),
                    _ => "Не удалось прочитать каталог профиля.".into(),
                };
                let _ = emit_event(&Some(tx), "fail", json!({ "error": msg })).await;
            }
        }
    });
    let events = stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    });
    let mut response = super::session::no_store(Sse::new(events).keep_alive(KeepAlive::default()));
    response
        .headers_mut()
        .insert("x-accel-buffering", HeaderValue::from_static("no"));
    Ok(response)
}

#[derive(serde::Deserialize)]
pub struct Proof {
    id: Uuid,
    issue: bool,
}

fn text_contains_token(text: &str, needle: &str) -> bool {
    text.split_whitespace().any(|word| {
        word.trim_matches(|c: char| {
            matches!(c, '.' | ',' | ';' | ':' | ')' | '(' | ']' | '[' | '"' | '\'')
        }) == needle
    })
}

fn contains_proof_for(kind: SourceKind, html: &str, token: Uuid) -> bool {
    let doc = dom_query::Document::from(html);
    let needle = format!("miro-verify-{token}");
    let (primary_selector, max_primary, fallback_selector, max_fallback): (
        &str,
        usize,
        Option<&str>,
        usize,
    ) = match kind {
        SourceKind::LiveOpenCart => (
            ".manufacturer-description .manufacturer-desc-full, .manufacturer-description, .author-description, .seller-description",
            4,
            None,
            0,
        ),
        // ProDelo auto-generates .manufacturer_block for most authors; also allow placing
        // miro-verify-… at the top of any of the author's own module descriptions on their listing page.
        SourceKind::ProDelo => (
            ".manufacturer_block .description, .manufacturer-description, .manufacturer-info, .author-description, .developer-description, .brand-description",
            4,
            Some(".product-thumb .caption .description"),
            30,
        ),
        SourceKind::OpenCartForum => (
            "[data-role='profileAboutMe'], #elProfileInfoColumn .ipsType_richText, .cProfileFields .ipsType_richText",
            6,
            None,
            0,
        ),
        // OpenCart.com filter_member listing has no separate author bio; each .extension-description belongs strictly to that member.
        SourceKind::OpenCartCom => (
            "#extension-member-bio, .member-description, .author-bio",
            4,
            Some("#extension-list .extension-preview .extension-description"),
            30,
        ),
    };
    let bio = doc.select(primary_selector);
    if bio.length() >= 1 && bio.length() <= max_primary && bio.iter().any(|node| text_contains_token(&node.text(), &needle))
    {
        return true;
    }
    if let Some(fb_sel) = fallback_selector {
        let cards = doc.select(fb_sel);
        if cards.length() >= 1
            && cards.length() <= max_fallback
            && cards.iter().any(|node| text_contains_token(&node.text(), &needle))
        {
            return true;
        }
    }
    false
}

fn contains_proof(html: &str, token: Uuid) -> bool {
    contains_proof_for(SourceKind::LiveOpenCart, html, token)
}

pub async fn proof(
    State(s): State<AppState>,
    h: HeaderMap,
    Json(input): Json<Proof>,
) -> Result<Json<Value>, AppError> {
    require_same_origin(&s, &h)?;
    let seller = seller_id(&s, &h).await?;
    let addr = sqlx::query_scalar::<_, String>(
        "SELECT address FROM import_sources WHERE id=$1 AND seller=$2 AND phase='pending' AND proved_at IS NULL",
    )
    .bind(input.id)
    .bind(seller)
    .fetch_optional(&s.db)
    .await?
    .filter(|v| profile(v))
    .ok_or(AppError::Forbidden)?;
    let kind = detect_profile(&addr).ok_or(AppError::Forbidden)?;
    if input.issue {
        sqlx::query("UPDATE import_sources SET challenge=gen_random_uuid(),expires=now()+interval '20 minutes' WHERE id=$1 AND seller=$2 AND phase='pending' AND (challenge IS NULL OR expires<=now())")
            .bind(input.id)
            .bind(seller)
            .execute(&s.db)
            .await?;
        return Ok(Json(json!({"ok":true})));
    }
    let _seller_guard = SellerGuard::acquire(seller)
        .ok_or_else(|| AppError::BadRequest("Проверка уже выполняется.".into()))?;
    let _permit = LIMIT
        .try_acquire()
        .map_err(|_| AppError::BadRequest("Повторите через минуту.".into()))?;
    let token = sqlx::query_scalar::<_, Uuid>(
        "UPDATE import_sources SET last_preview=now() WHERE id=$1 AND seller=$2 AND phase='pending' AND challenge IS NOT NULL AND expires>now() AND (last_preview IS NULL OR last_preview<now()-interval '20 seconds') RETURNING challenge",
    )
    .bind(input.id)
    .bind(seller)
    .fetch_optional(&s.db)
    .await?
    .ok_or_else(|| AppError::BadRequest("Повторная проверка кода доступна через 20 секунд (или срок кода 20 минут истёк).".into()))?;
    let page = match s
        .polite_http
        .fetch_html(
            &addr,
            crate::services::polite_http::RequestKind::Listing,
            None,
            None,
            None,
            MAX_HTML_BYTES,
            is_antibot_challenge,
        )
        .await
    {
        Ok((crate::services::polite_http::PoliteFetchResult::Fresh { body, .. }, _)) => body,
        Ok((crate::services::polite_http::PoliteFetchResult::NotModified { .. }, _)) => String::new(),
        Err(pe) => {
            let fe: FetchError = pe.into();
            return Err(AppError::BadRequest(fe.user_message(kind.label())));
        }
    };
    if !contains_proof_for(kind, &page, token) {
        return Err(AppError::BadRequest(format!(
            "Код miro-verify-… не найден в описании профиля {}. Сохраните описание профиля и повторите через 20 секунд.",
            kind.label()
        )));
    }
    let count = sqlx::query("UPDATE import_sources SET proved_at=now(),expires=NULL,challenge=NULL,last_preview=NULL WHERE id=$1 AND seller=$2 AND challenge=$3 AND expires>now() AND phase='pending'")
        .bind(input.id)
        .bind(seller)
        .bind(token)
        .execute(&s.db)
        .await?
        .rows_affected();
    if count != 1 {
        return Err(AppError::Forbidden);
    }
    s.chat_hub.publish_user_live(
        seller,
        crate::services::chat_hub::UserLiveEvent::ImportSourceUpdated {
            id: input.id.to_string(),
            address: addr,
            phase: "pending".to_owned(),
            proved: true,
            reason: String::new(),
        },
    );
    Ok(Json(json!({"ok":true})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restricted() {
        assert!(profile("https://liveopencart.ru/varyagnord"));
        assert!(!profile("https://liveopencart.ru.example.org/varyagnord"));
        assert_eq!(
            links(
                r#"<div class="product-thumb"><div class="name"><a href="https://liveopencart.ru/opencart-moduli-shablony/uslugi/x">x</a><a href="https://example.org/a">x</a><a href="https://liveopencart.ru/opencart-moduli-shablony/moduli/x?comment=1">x</a><a href="/opencart-moduli-shablony/shablony/theme-1">t</a></div></div>"#
            ),
            vec![
                "https://liveopencart.ru/opencart-moduli-shablony/moduli/x",
                "https://liveopencart.ru/opencart-moduli-shablony/shablony/theme-1",
            ]
        );
    }

    #[test]
    fn live_pagination_and_free_or_video_card() {
        let owner = "https://liveopencart.ru/varyagnord";
        let listing = r#"<div class="pagination"><a href="https://liveopencart.ru/varyagnord?page=2">2</a><a href="https://liveopencart.ru/varyagnord?page=9&evil=1">9</a></div>"#;
        assert_eq!(
            pagination_pages(SourceKind::LiveOpenCart, listing, owner),
            vec!["https://liveopencart.ru/varyagnord?page=2"]
        );
        let html = r#"
            <h1>СДЭК Виджет ПВЗ</h1>
            <a title="Все товары автора" href="/varyagnord/">Автор</a>
            <input name="product_id" value="4421">
            <div class="price">Бесплатно</div>
            <div id="tab-description"><p>Удобный виджет доставки СДЭК.</p><iframe src="https://rutube.ru/play/embed/0c4eedeadebaf64bc65afc19aeb83431/"></iframe></div>
            <div id="tab-attribute"><div class="attribute"><span>OpenCart 4.*</span><span>PHP 8.2</span></div></div>
        "#;
        let item = card(
            html,
            owner,
            &[
                (1, "cms".into(), "OpenCart 4.0.x".into()),
                (2, "php".into(), "8.2".into()),
            ],
        )
        .expect("free card parses without .price panic");
        assert_eq!(item["external_id"], "live:4421");
        assert_eq!(item["review_only"], true);
        assert_eq!(item["video_url"], "https://rutube.ru/video/0c4eedeadebaf64bc65afc19aeb83431/");
        assert_eq!(item["suggested_category"], "Доставка и СДЭК");
        assert_eq!(item["specs"], json!([1, 2]));
    }

    #[test]
    fn prodelo_allowlist_card_and_proof() {
        assert_eq!(
            detect_profile("https://prodelo.biz/strizh-dev"),
            Some(SourceKind::ProDelo)
        );
        assert_eq!(
            detect_profile("https://prodelo.biz/developers/strizh-dev"),
            Some(SourceKind::ProDelo)
        );
        assert_eq!(detect_profile("https://prodelo.biz/cart"), None);
        assert_eq!(detect_profile("https://prodelo.biz/developers/.."), None);
        assert_eq!(detect_profile("http://prodelo.biz/strizh-dev"), None);

        let token = Uuid::now_v7();
        let bio = format!("<div class='developer-description'>miro-verify-{token}</div>");
        assert!(contains_proof_for(SourceKind::ProDelo, &bio, token));
        assert!(!contains_proof_for(
            SourceKind::ProDelo,
            &format!("<div class='review'>miro-verify-{token}</div>"),
            token
        ));

        let owner = "https://prodelo.biz/developers/strizh-dev";
        let html = r#"
            <h1>ЮKassa 54-ФЗ Про</h1>
            <div class="manufacturer"><a href="/developers/strizh-dev/">Стриж</a></div>
            <input name="product_id" value="771">
            <div class="price"><span class="price-old">2 900 ₽</span><span class="price-new">2 400 ₽</span></div>
            <div id="tab-description"><p>Приём платежей и чеки 54-ФЗ для ocStore 3.0 и PHP 8.2.</p></div>
        "#;
        let item = card_prodelo(
            html,
            owner,
            "https://prodelo.biz/yukassa-54fz-pro",
            &[
                (10, "cms".into(), "ocStore 3.0.x".into()),
                (11, "php".into(), "8.2".into()),
            ],
        )
        .expect("prodelo card parses");
        assert_eq!(item["external_id"], "prodelo:771");
        assert_eq!(item["source_label"], "ProDelo");
        assert_eq!(item["price"], "2900");
        assert_eq!(item["effective"], "2400");
        assert_eq!(item["special"], true);
        assert_eq!(item["suggested_category"], "Оплата и 54-ФЗ");
        assert_eq!(item["specs"], json!([10, 11]));
    }

    #[test]
    fn live_extracts_faq_changelog_breadcrumbs_and_highres_images() {
        let owner = "https://liveopencart.ru/varyagnord";
        let html = r#"
            <ul class="breadcrumb"><li><a href="/">Главная</a></li><li><a href="/seo">SEO и индексация</a></li></ul>
            <h1>Сапсан Pro</h1>
            <a title="Все товары автора" href="/varyagnord">Автор</a>
            <input name="product_id" value="9100">
            <meta property="og:description" content="Быстрый &laquo;Сапсан&raquo; &mdash; индексация без задержек">
            <div class="price">2 490 ₽</div>
            <div class="thumbnails">
                <a class="thumbnail" href="/image/data/products/sapsan-cover.png"><img src="/image/cache/data/products/sapsan-cover-500x500.png"></a>
                <a class="thumbnail" href="/image/catalog/sapsan/screen-2.jpg"><img data-src="/image/cache/catalog/sapsan/screen-2-800x600.jpg"></a>
            </div>
            <div id="tab-description">
                <p>Индексация страниц магазина в реальном времени.</p>
                <details><summary>Нужен ли ionCube Loader?</summary>Нет, модуль полностью с открытым кодом под PHP 8.2 и 8.3.</details>
            </div>
            <div id="tab-whatsnew">
                <h4>v3.2.1 (14.10.2026)</h4>
                <ul><li>Добавлена поддержка OpenCart 4.1</li><li>Ускорен экспорт карты сайта</li></ul>
                <h4>Версия 3.1.0 — 2026-06-01</h4>
                <p>Исправлен крон для больших каталогов.</p>
            </div>
        "#;
        let item = card(html, owner, &[]).expect("rich live card parses");
        assert_eq!(item["summary"], "Быстрый «Сапсан» — индексация без задержек");
        assert_eq!(item["suggested_category"], "SEO и индексация");
        assert_eq!(
            item["images"],
            json!([
                "https://liveopencart.ru/image/data/products/sapsan-cover.png",
                "https://liveopencart.ru/image/catalog/sapsan/screen-2.jpg",
            ])
        );
        assert_eq!(item["faq_pairs"].as_array().unwrap().len(), 1);
        assert_eq!(item["faq_pairs"][0][0], "Нужен ли ionCube Loader?");
        assert!(item["changelog_md"].as_str().unwrap().contains("## v3.2.1 (14.10.2026)"));
        assert_eq!(item["changelog_entries"].as_array().unwrap().len(), 2);

        assert!(is_allowed_image_url("https://liveopencart.ru/image/data/products/a.png"));
        assert!(is_allowed_image_url("https://liveopencart.ru/image/data/strizh/cover.webp"));
        assert!(is_allowed_image_url("https://prodelo.biz/image/catalog/b.webp"));
        assert!(!is_allowed_image_url("https://evil.example/image/data/products/a.png"));
        assert!(!is_allowed_image_url("https://liveopencart.ru/image/data/products/a.php"));
        assert!(!is_allowed_image_url("https://liveopencart.ru/image/data/products/a.png?x=1"));
    }

    #[test]
    fn live_best_practices_specs_slugs_www_and_proof() {
        assert_eq!(detect_profile("https://liveopencart.ru/login"), None);
        assert_eq!(detect_profile("https://liveopencart.ru/opencart-moduli-shablony"), None);

        let owner = "https://liveopencart.ru/strizh-dev";
        let listing = r#"
            <div class="product-thumb">
                <div class="caption">
                    <h4><a href="http://www.liveopencart.ru/opencart-moduli-shablony/moduli/dostavka/cdek-2-0-pvz/?ref=1">СДЭК 2.0</a></h4>
                </div>
            </div>
            <div class="pagination">
                <a href="https://www.liveopencart.ru/strizh-dev?page=2">2</a>
                <a href="https://liveopencart.ru/strizh-dev?page=4">4</a>
                <a href="https://liveopencart.ru/other-author?page=3">3</a>
            </div>
        "#;
        assert_eq!(
            links(listing),
            vec!["https://liveopencart.ru/opencart-moduli-shablony/moduli/dostavka/cdek-2-0-pvz"]
        );
        assert_eq!(
            pagination_pages(SourceKind::LiveOpenCart, listing, owner),
            vec![
                "https://liveopencart.ru/strizh-dev?page=2",
                "https://liveopencart.ru/strizh-dev?page=4",
            ]
        );

        let html = r#"
            <h1>СДЭК &laquo;2.0&raquo; &mdash; ПВЗ</h1>
            <div class="product-info"><a href="https://www.liveopencart.ru/strizh-dev/">Все модули автора</a></div>
            <input type="hidden" name="product_id" value="5512">
            <meta property="product:price:amount" content="2 900.00">
            <div id="tab-description"><p>Интеграция СДЭК с автоматическими накладными.</p></div>
            <div id="tab-attribute">
                <table>
                    <tr><td>Совместимость</td><td>ocStore 3.0.3.7, OpenCart 4.1.0.0</td></tr>
                    <tr><td>PHP</td><td>PHP 8.1–8.3</td></tr>
                </table>
            </div>
        "#;
        let opts = vec![
            (1, "cms".into(), "ocStore 3.0.x".into()),
            (2, "cms".into(), "OpenCart 4.1.x".into()),
            (3, "php".into(), "8.1".into()),
            (4, "php".into(), "8.2".into()),
            (5, "php".into(), "8.3".into()),
        ];
        let item = card_with_url(
            html,
            owner,
            "https://liveopencart.ru/opencart-moduli-shablony/moduli/dostavka/cdek-2-0-pvz",
            &opts,
        )
        .expect("live card with www author link, comma CMS and PHP range parses");
        assert_eq!(item["slug"], "cdek-2-0-pvz");
        assert_eq!(item["external_id"], "live:5512");
        assert_eq!(item["price"], "2900.00");
        assert_eq!(item["specs"], json!([1, 2, 3, 4, 5]));

        let token = Uuid::now_v7();
        let punctuated = format!(
            "<div class='manufacturer-description'><div class='manufacturer-desc-full'>Код проверки: (miro-verify-{token}).</div></div>"
        );
        assert!(contains_proof(&punctuated, token));
    }

    #[test]
    #[ignore = "local public snapshots"]
    fn live_example() {
        let owner = "https://liveopencart.ru/varyagnord";
        let html = std::fs::read_to_string(std::env::var("GR04_CARD").unwrap()).unwrap();
        let items =
            links(&std::fs::read_to_string(std::env::var("GR04_PROFILE").unwrap()).unwrap());
        assert_eq!(items.len(), 7);
        let item = card(
            &html,
            owner,
            &[
                (1, "php".into(), "8.2".into()),
                (2, "php".into(), "8.3".into()),
            ],
        )
        .unwrap();
        assert_eq!(item["specs"], json!([1]));
        assert_eq!(item["price"], "4900");
        assert_eq!(item["external_id"], "live:3200");
        assert!(card(&html, "https://liveopencart.ru/someone", &[]).is_none());
    }

    #[test]
    fn computes_field_diffs_and_bilingual_matches() {
        let own = vec![
            json!({
                "id": "00000000-0000-0000-0000-000000000001",
                "slug": "turbocache-avif",
                "title": "ТурбоКэш Pro + Автоконвертация WebP и AVIF",
                "price": 249_000,
                "summary": "Старое краткое описание",
                "content_preview": "Старый текст описания",
                "cms": ["OpenCart 3.0.x"],
                "php": ["8.1"],
                "changelog_md": "## v2.0.0",
                "has_en": false,
                "en_external_id": null,
                "external_id": "live:101",
                "external_ids": ["live:101"],
            }),
        ];
        let mut ru_item = json!({
            "title": "ТурбоКэш Pro + Автоконвертация WebP и AVIF",
            "summary": "Новое краткое описание",
            "price": "2990",
            "cms": ["OpenCart 3.0.x", "OpenCart 4.1.x"],
            "php": ["8.1", "8.3"],
            "content": "<p>Новый текст описания</p>",
            "changelog_md": "## v2.4.0\n- Поддержка OC 4.1",
            "external_id": "live:101",
            "lang": "ru",
        });
        compare(&mut ru_item, &own);
        let cand = &ru_item["candidates"][0];
        assert!(cand["diff_changed_count"].as_u64().unwrap() >= 4);

        let mut en_item = json!({
            "title": "AVIF & WebP Auto Optimizer for OpenCart 4",
            "summary": "Instant WebP and AVIF image conversion",
            "external_id": "occom:55412",
            "lang": "en",
        });
        compare(&mut en_item, &own);
        assert_eq!(en_item["bilingual_candidates"][0]["slug"], "turbocache-avif");
    }
}

#[test]
fn proof_is_scoped() {
    let token = Uuid::now_v7();
    let html = format!(
        "<div class='manufacturer-description'><div class='manufacturer-desc-full'>miro-verify-{token}</div></div>"
    );
    assert!(contains_proof(&html, token));
    assert!(!contains_proof(&html, Uuid::now_v7()));
    assert!(!contains_proof(
        &format!("<div class='review'>miro-verify-{token}</div>"),
        token
    ));
    let ocf_bio = format!("<div data-role='profileAboutMe'>miro-verify-{token}</div>");
    assert!(contains_proof_for(SourceKind::OpenCartForum, &ocf_bio, token));
    assert!(!contains_proof_for(
        SourceKind::OpenCartForum,
        &format!("<div class='comment'>miro-verify-{token}</div>"),
        token
    ));
}

#[test]
fn multi_origin_allowlist_and_rejection() {
    assert_eq!(
        detect_profile("https://liveopencart.ru/varyagnord"),
        Some(SourceKind::LiveOpenCart)
    );
    assert_eq!(
        detect_profile("https://prodelo.biz/strizh-dev"),
        Some(SourceKind::ProDelo)
    );
    assert_eq!(
        detect_profile("https://prodelo.biz/developers/strizh-dev"),
        Some(SourceKind::ProDelo)
    );
    assert_eq!(
        detect_profile("https://opencartforum.com/profile/12345-strizh"),
        Some(SourceKind::OpenCartForum)
    );
    assert_eq!(
        detect_profile(
            "https://www.opencart.com/index.php?route=marketplace/extension&filter_member=strizhdev"
        ),
        Some(SourceKind::OpenCartCom)
    );
    for rejected in [
        "http://liveopencart.ru/varyagnord",
        "http://prodelo.biz/strizh-dev",
        "https://prodelo.biz.evil.org/strizh-dev",
        "https://opencartforum.com.evil.org/profile/12345-strizh",
        "https://127.0.0.1/profile/1",
        "https://opencartforum.com/profile/..",
        "https://www.opencart.com/index.php?route=marketplace/extension&filter_member=a&extra=1",
    ] {
        assert_eq!(detect_profile(rejected), None, "must reject {rejected}");
    }
}

#[test]
fn per_seller_guard_allows_distinct_sellers_and_releases_on_drop() {
    let a = Uuid::now_v7();
    let b = Uuid::now_v7();
    let guard_a = SellerGuard::acquire(a).expect("first seller acquires");
    assert!(SellerGuard::acquire(a).is_none());
    let guard_b = SellerGuard::acquire(b).expect("distinct seller acquires concurrently");
    drop(guard_a);
    assert!(SellerGuard::acquire(a).is_some());
    drop(guard_b);
}

#[test]
fn separates_editions_and_product_names() {
    assert_eq!(
        similarity("Стриж 3 [Бесплатно 30 дней]", "Стриж Lite — Яндекс ID"),
        0
    );
    assert!(similarity("Т-Банк Эквайринг для OpenCart", "Т‑Банк Эквайринг") > 0);
    assert!(
        similarity(
            "Массовый редактор-индексатор «Сапсан»",
            "Сапсан — массовый редактор"
        ) > 0
    );
    assert_eq!(similarity("Сапсан — Pro", "Стриж — Pro"), 0);
    assert_eq!(similarity(" — ", " — "), 0);
    assert_eq!(similarity("Сапсан — Pro", "Сапсан Pro"), 100);
    assert_eq!(similarity("Google Shopping", "Google Indexing API"), 0);
}

#[test]
fn live_mass_test_v14_fixes_templates_chrome_ids_slugs_changelogs_and_specs() {
    // 1. Real LiveOpenCart templates use /shablonyi/ (with trailing 'i')
    let profile_html = r#"
        <div class="product-thumb"><div class="caption"><h4>
          <a href="/opencart-moduli-shablony/shablonyi/aero-adaptivny-shablon">Aero</a>
        </h4></div></div>
        <div class="product-thumb"><div class="caption"><h4>
          <a href="/opencart-moduli-shablony/moduli/keshirovanie-redis">Redis</a>
        </h4></div></div>
        <div class="product-thumb"><div class="caption"><h4>
          <a href="/opencart-moduli-shablony/uslugi/ustanovka-modulia">Service</a>
        </h4></div></div>
    "#;
    let found = links(profile_html);
    assert_eq!(found.len(), 2);
    assert!(found[0].ends_with("/shablonyi/aero-adaptivny-shablon"));
    assert!(found[1].ends_with("/moduli/keshirovanie-redis"));

    // 2. Site chrome (logo, payment icons, stickers, tiny cache thumbs) rejected; #image-additional extracted
    assert!(!is_allowed_image_url("https://liveopencart.ru/image/data/logoruwintersm.png"));
    assert!(!is_allowed_image_url("https://liveopencart.ru/image/cache/data/paymetod/visa-50x30.png"));
    assert!(!is_allowed_image_url("https://liveopencart.ru/image/data/stickers/red2.png"));
    assert!(is_allowed_image_url("https://liveopencart.ru/image/data/products/cover.png"));
    assert!(is_tiny_cache_thumbnail("https://liveopencart.ru/image/cache/data/products/seo13-74x74.png"));
    assert!(!is_tiny_cache_thumbnail("https://liveopencart.ru/image/cache/data/products/seo13-500x500.png"));

    // 3. Percent-encoded em-dash and >72-char URLs preserve clean SEO slugs
    assert_eq!(
        seo_slug_from_live_url(
            "https://liveopencart.ru/opencart-moduli-shablony/moduli/seo/module%E2%80%94seo-pro",
            42
        ),
        "module-seo-pro"
    );
    let long_slug = seo_slug_from_live_url(
        "https://liveopencart.ru/opencart-moduli-shablony/moduli/seo/very-long-real-liveopencart-seo-url-that-exceeds-seventy-two-characters-easily-here",
        42,
    );
    assert!(long_slug.len() <= 72 && long_slug.starts_with("very-long-real-liveopencart"));

    // 4. Exact DB cms_builds & PHP 8.5/8.6 matching
    assert_eq!(normalize_cms_attr("OpenCart 2.3"), "opencart 2.3");
    assert_eq!(normalize_cms_attr("ocStore 2.3"), "ocstore 2.3");
    assert_eq!(normalize_cms_attr("OpenCart 2.1"), "opencart 2.1");
    assert_eq!(normalize_cms_attr("ocStore 2.1"), "ocstore 2.1");
    assert_eq!(normalize_cms_attr("OpenCart.PRO 2.3"), "opencart.pro 2.3");
    assert_eq!(expand_php_tokens("PHP 8.1-8.5"), vec!["8.1", "8.2", "8.3", "8.4", "8.5"]);

    // 5. Fallback product_id (no input[name=product_id]), <br /> date-first changelog, and clean gallery
    let card_html = r#"
        <html><head><meta name="description" content="Быстрый онлайн чат для OpenCart"></head><body>
        <header><img src="/image/data/logoruwintersm.png"></header>
        <div class="product-info">
          <div class="image"><a href="/image/data/chat/main.png"><img src="/image/cache/data/chat/main-228x228.png"></a></div>
          <div id="image-additional"><a href="/image/data/chat/screen2.png"><img src="/image/cache/data/chat/screen2-74x74.png"></a></div>
          <a title="Все товары автора" href="https://liveopencart.ru/kompman">kompman</a>
          <button data-reaction-type="product" data-reaction-id="2796">Like</button>
          <div class="price">1 500 р.</div>
        </div>
        <h1>Онлайн-чат для OpenCart</h1>
        <div id="tab-description"><p>Удобный онлайн-чат на сайте без сторонних подписок.</p></div>
        <div id="tab-whatsnew">10.07.2025:<br />Исправления ошибок;<br />Улучшена скорость.<br />v5<br />Обновлён интерфейс.</div>
        <div id="tab-attribute"><span class="attribute__item">ocStore 2.3</span><span class="attribute__item">PHP 8.5</span></div>
        <div class="product-thumb"><div class="image"><a href="/opencart-moduli-shablony/moduli/other"><img src="/image/cache/data/products/unrelated-other-module-315x315.png"></a></div></div>
        <div class="image blog-image"><img src="/image/cache/data/Articles/2026/05/aiopencart-315x315.png"></div>
        <footer><img src="/image/cache/data/paymetod/visa-50x30.png"><img src="/image/data/stickers/red2.png"></footer>
        </body></html>
    "#;
    let options = vec![
        (10, "cms".into(), "ocStore 2.3".into()),
        (20, "php".into(), "8.5".into()),
    ];
    let parsed = card_with_url(
        card_html,
        "https://liveopencart.ru/kompman",
        "https://liveopencart.ru/opencart-moduli-shablony/moduli/prochee/online-chat",
        &options,
    )
    .expect("card parsed via data-reaction-id fallback");
    assert_eq!(parsed["external_id"], "live:2796");
    assert_eq!(parsed["slug"], "online-chat");
    assert_eq!(parsed["specs"], json!([10, 20]));
    assert_eq!(parsed["unmatched"], json!([]));
    assert_eq!(
        parsed["images"],
        json!([
            "https://liveopencart.ru/image/data/chat/main.png",
            "https://liveopencart.ru/image/data/chat/screen2.png"
        ])
    );
    let cl = parsed["changelog_entries"].as_array().expect("changelog entries");
    assert_eq!(cl.len(), 2);
    assert_eq!(cl[0]["version"], "10.07.2025");
    assert_eq!(cl[1]["version"], "5");
}

#[test]
fn live_scale120_media_v15_videos_logo_covers_legacy_specs_and_long_titles() {
    // 1. Real author product covers named logo-*.png and space-containing filenames pass allowlist
    assert!(is_allowed_image_url("https://liveopencart.ru/image/data/products/logo-rus-v3.png"));
    assert!(is_allowed_image_url("https://liveopencart.ru/image/data/products/logo-chat-square2.png"));
    assert!(is_allowed_image_url("https://liveopencart.ru/image/data/products/logoaction%20%201.png"));
    assert!(!is_allowed_image_url("https://liveopencart.ru/image/data/logoruwintersm.png"));

    // 2. Pagination up to 8 pages and batch cap = 120
    let owner = "https://liveopencart.ru/ashap";
    let pag = r#"<div class="pagination"><a href="/ashap?page=2">2</a><a href="/ashap?page=8">8</a><a href="/ashap?page=9">9</a></div>"#;
    assert_eq!(
        pagination_pages(SourceKind::LiveOpenCart, pag, owner),
        vec![
            "https://liveopencart.ru/ashap?page=2",
            "https://liveopencart.ru/ashap?page=8",
        ]
    );
    let mut big_listing = String::new();
    for i in 1..=125 {
        big_listing.push_str(&format!(
            r#"<div class="product-thumb"><div class="name"><a href="/opencart-moduli-shablony/moduli/seo/mod-{i}">M{i}</a></div></div>"#
        ));
    }
    assert_eq!(links(&big_listing).len(), 120);

    // 3. Multi-video extraction (YouTube, Rutube, VK Video video_ext.php, protocol-relative Vimeo) preserved in description
    let long_title = "«Мультитул» для OpenCart — универсальный конструктор SEO-фильтров, автоматических стикеров, мета-тегов, sitemap, микроразметки Schema.org, кэширования и массового редактирования товаров";
    assert!(long_title.chars().count() > 160);
    let html = format!(
        r#"
        <html><body>
        <h1>{long_title}</h1>
        <div class="product-info">
          <div class="image"><a class="lightbox-image" href="/image/data/products/logo-rus-v3.png"><img src="/image/cache/data/products/logo-rus-v3-228x228.png"></a></div>
          <a title="Все товары автора" href="https://liveopencart.ru/dimedrol">dimedrol</a>
          <input name="product_id" value="8812">
          <div class="price">3 400 р.</div>
        </div>
        <div id="tab-description">
          <p>Обзор возможностей модуля:</p>
          <p><iframe src="https://www.youtube.com/embed/dQw4w9WgXcQ"></iframe></p>
          <p><iframe src="https://vk.com/video_ext.php?oid=-145212982&amp;id=456239097"></iframe></p>
          <p><iframe src="//player.vimeo.com/video/998294847"></iframe></p>
          <p><a href="https://rutube.ru/video/0c4eedeadebaf64bc65afc19aeb83431/">Rutube обзор</a></p>
          <p><a href="https://www.youtube.com/@somechannel">Канал автора (не видео)</a></p>
        </div>
        <div id="tab-attribute">
          <span class="attribute__item">OpenCart 1.5.5.1</span>
          <span class="attribute__item">LiveStore 3.0</span>
          <span class="attribute__item">PHP 5.4</span>
          <span class="attribute__item">PHP 8.2</span>
        </div>
        </body></html>
        "#
    );
    let opts = vec![
        (1, "cms".into(), "ocStore 3.0.x".into()),
        (2, "php".into(), "8.2".into()),
    ];
    let item = card_with_url(
        &html,
        "https://liveopencart.ru/dimedrol",
        "https://liveopencart.ru/opencart-moduli-shablony/moduli/seo/multitool-oc",
        &opts,
    )
    .expect("card with >160 title, logo-* cover, legacy specs and 4 videos parses cleanly");
    assert_eq!(item["review_only"], false);
    assert_eq!(item["title_truncated"], true);
    assert!(item["title"].as_str().unwrap().chars().count() <= 160);
    assert_eq!(
        item["images"],
        json!(["https://liveopencart.ru/image/data/products/logo-rus-v3.png"])
    );
    assert_eq!(item["video_url"], "https://www.youtube.com/watch?v=dQw4w9WgXcQ");
    assert_eq!(item["videos_count"], 4);
    assert_eq!(
        item["video_urls"],
        json!([
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            "https://vkvideo.ru/video-145212982_456239097",
            "https://vimeo.com/998294847",
            "https://rutube.ru/video/0c4eedeadebaf64bc65afc19aeb83431/"
        ])
    );
    let content = item["content"].as_str().unwrap();
    assert!(content.contains("title=\"module-video\""));
    assert!(content.contains("https://vkvideo.ru/video-145212982_456239097"));
    assert!(content.contains("https://vimeo.com/998294847"));
    assert_eq!(item["specs"], json!([1, 2]));
    assert_eq!(item["unmatched"], json!([]));
    assert_eq!(item["legacy_specs"], json!(["opencart 1.5.5.1", "php 5.4"]));
}

#[test]
fn multiplatform_v17_prodelo_occom_ocf_and_antibot() {
    // 1. ProDelo real listing (modules + templates allowed; services & turnkey shops excluded; pagination 2..8)
    let prodelo_owner = "https://prodelo.biz/artem-serbulenko";
    let prodelo_listing = r#"
        <div class="manufacturer_block row"><div class="col-xs-12"><div class="description">Автор модулей OpenCart</div></div></div>
        <div class="product-thumb"><div class="caption"><a href="https://prodelo.biz/moduli-opencart/seo/indexnow-pro">IndexNow Pro</a><div class="description">Описание модуля</div></div></div>
        <div class="product-thumb"><div class="caption"><a href="https://prodelo.biz/shabloni-opencart/puls-shablon">Пульс шаблон</a></div></div>
        <div class="product-thumb"><div class="caption"><a href="https://prodelo.biz/uslugi-opencart/ustanovka">Установка</a></div></div>
        <div class="product-thumb"><div class="caption"><a href="https://prodelo.biz/gotoviy-internet-magazin-opencart/shop-1">Магазин</a></div></div>
        <ul class="pagination"><li><a href="https://prodelo.biz/artem-serbulenko?page=2">2</a></li><li><a href="https://prodelo.biz/artem-serbulenko?page=8">8</a></li><li><a href="https://prodelo.biz/artem-serbulenko?page=9">9</a></li></ul>
    "#;
    assert_eq!(
        links_prodelo(prodelo_listing, prodelo_owner),
        vec![
            "https://prodelo.biz/moduli-opencart/seo/indexnow-pro",
            "https://prodelo.biz/shabloni-opencart/puls-shablon",
        ]
    );
    assert_eq!(
        pagination_pages(SourceKind::ProDelo, prodelo_listing, prodelo_owner),
        vec![
            "https://prodelo.biz/artem-serbulenko?page=2",
            "https://prodelo.biz/artem-serbulenko?page=8",
        ]
    );
    assert_eq!(detect_profile("https://prodelo.biz/moduli-opencart"), None);
    assert_eq!(detect_profile("https://prodelo.biz/specials"), None);

    // ProDelo proof in .manufacturer_block .description OR author's own .product-thumb .caption .description
    let token = Uuid::now_v7();
    let prodelo_bio_proof = format!(
        r#"<div class="manufacturer_block row"><div class="description">Код: miro-verify-{token}</div></div>"#
    );
    assert!(contains_proof_for(SourceKind::ProDelo, &prodelo_bio_proof, token));
    let prodelo_card_proof = format!(
        r#"<div class="manufacturer_block"><div class="description">Автотекст</div></div>
           <div class="product-thumb"><div class="caption"><div class="description">miro-verify-{token} Модуль доставки</div></div></div>"#
    );
    assert!(contains_proof_for(SourceKind::ProDelo, &prodelo_card_proof, token));

    // 2. ProDelo real card: discounted price, zero-width space in PHP spec, #tab-modification changelog, #tab-additional_tab boilerplate stripped, WebP thumb dedup
    let prodelo_card_html = r#"
        <html><body>
        <h1 class="heading">Экспорт пользователей OpenCart</h1>
        <div class="product-author-main">Автор: <a href="https://prodelo.biz/artem-serbulenko"><span data-ip="brand">Artem</span></a></div>
        <input type="hidden" name="product_id" value="1986">
        <div class="product-buy-price">
            <div data-ip="offers"><meta data-ip="priceCurrency" content="RUB"><span data-ip="price">490</span></div>
            <div class="product-price-row">
                <ul class="list-unstyled price">
                    <li><span class="old_price"><span class='autocalc-product-price'>900 руб.</span></span><span><span class='autocalc-product-special'>490 руб.</span></span></li>
                </ul>
            </div>
        </div>
        <div class="thumbnails">
            <a class="thumbnail" data-fancybox="gallery" href="https://prodelo.biz/image/catalog/uploads/export-cover.png">
                <img src="https://prodelo.biz/image/cache/catalog/uploads/export-cover-160x160-png9-alpha-v2-png-q90-alpha-v3.webp">
            </a>
        </div>
        <div id="tab-description">
            <p>Быстрый экспорт клиентов в Excel и CSV с фильтрами.</p>
            <iframe src="https://rutube.ru/play/embed/0c4eedeadebaf64bc65afc19aeb83431/"></iframe>
        </div>
        <div id="tab-specification">
            <div class="attribute">
                <div data-attribute-id="1"><span>Совместимость:</span><span>ocStore 3.0.3.7, OpenCart 1.5.6.4</span></div>
                <div data-attribute-id="2"><span>Версия PHP:</span><span>PHP 7.4&#8203;, PHP 8.2&#8203;</span></div>
            </div>
        </div>
        <div id="tab-modification">
            <div class="update-text"><div class="update-text--date">Обновление от 28.12.2022</div><p>Добавлена выгрузка телефонов.</p></div>
            <div>[2.6] - 2023-06-15<br/>Поддержка PHP 8.2.</div>
        </div>
        <div id="tab-additional_tab">
            <h1>FAQ</h1>
            <details><summary>Как купить на ProDelo?</summary>Общий текст площадки <a href="https://www.youtube.com/watch?v=lXPNiVOMD9s">Промо</a></details>
        </div>
        </body></html>
    "#;
    let opts = vec![
        (1, "cms".into(), "ocStore 3.0.x".into()),
        (2, "cms".into(), "OpenCart 3.0.x".into()),
        (3, "cms".into(), "OpenCart 4.1.x".into()),
        (4, "cms".into(), "OpenCart 2.3".into()),
        (10, "php".into(), "7.4".into()),
        (11, "php".into(), "8.2".into()),
    ];
    let pcard = card_prodelo(
        prodelo_card_html,
        prodelo_owner,
        "https://prodelo.biz/moduli-opencart/obmen-dannymi/eksport-polzovateley",
        &opts,
    )
    .expect("real prodelo card parses");
    assert_eq!(pcard["external_id"], "prodelo:1986");
    assert_eq!(pcard["slug"], "eksport-polzovateley");
    assert_eq!(pcard["price"], "900");
    assert_eq!(pcard["effective"], "490");
    assert_eq!(pcard["special"], true);
    assert_eq!(pcard["free"], false);
    assert_eq!(pcard["specs"], json!([1, 10, 11]));
    assert_eq!(pcard["legacy_specs"], json!(["opencart 1.5.6.4"]));
    assert_eq!(
        pcard["images"],
        json!(["https://prodelo.biz/image/catalog/uploads/export-cover.png"])
    );
    assert_eq!(
        pcard["video_urls"],
        json!(["https://rutube.ru/video/0c4eedeadebaf64bc65afc19aeb83431/"])
    );
    assert_eq!(pcard["faq_pairs"], json!([]));
    assert_eq!(pcard["changelog_entries"].as_array().unwrap().len(), 2);

    // Free ProDelo card must NOT inherit price from related products' <meta itemprop="price">
    let prodelo_free_html = r#"
        <html><body>
        <h1 class="heading">Jivo онлайн чат</h1>
        <div class="product-author-main"><a href="https://prodelo.biz/artem-serbulenko">Artem</a></div>
        <input name="product_id" value="2641">
        <div class="product-buy-price"><span data-ip="price">0</span><div class="product-price-row"><ul class="price"><li><span>Бесплатно</span></li></ul></div></div>
        <div id="tab-description"><p>Бесплатный онлайн-чат для магазина OpenCart.</p></div>
        <div class="related-products"><meta itemprop="price" content="1500"></div>
        </body></html>
    "#;
    let pfree = card_prodelo(
        prodelo_free_html,
        prodelo_owner,
        "https://prodelo.biz/moduli-opencart/chat/jivo-chat",
        &opts,
    )
    .expect("free prodelo card parses without related price leak");
    assert_eq!(pfree["free"], true);
    assert!(pfree["price"].is_null());
    assert!(pfree["effective"].is_null());

    // 3. OpenCart.com real #marketplace-extension-info DOM, exact member check, bare compat, USD price, image normalization
    let oc_owner = "https://www.opencart.com/index.php?route=marketplace/extension&filter_member=GeekoDev";
    let oc_listing = r#"
        <div id="promo-banner"><a href="/index.php?route=marketplace/extension/info&amp;extension_id=99999">Promo</a></div>
        <div id="extension-list">
            <section><div class="extension-preview"><a href="/index.php?route=marketplace/extension/info&amp;extension_id=17196&amp;filter_member=GeekoDev">SEO Pack</a><div class="extension-description">miro-verify-placeholder</div></div></section>
        </div>
        <ul class="pagination"><li><a href="https://www.opencart.com/index.php?route=marketplace/extension&amp;filter_member=GeekoDev&amp;page=2">2</a></li></ul>
    "#;
    assert_eq!(
        links_occom(oc_listing),
        vec!["https://www.opencart.com/index.php?route=marketplace/extension/info&extension_id=17196"]
    );
    assert_eq!(
        pagination_pages(SourceKind::OpenCartCom, oc_listing, oc_owner),
        vec!["https://www.opencart.com/index.php?route=marketplace/extension&filter_member=GeekoDev&page=2"]
    );
    let oc_proof_html = format!(
        r#"<div id="extension-list"><div class="extension-preview"><div class="extension-description">miro-verify-{token} SEO tools</div></div></div>"#
    );
    assert!(contains_proof_for(SourceKind::OpenCartCom, &oc_proof_html, token));

    let oc_card_html = r#"
        <html><body>
        <div id="marketplace-extension-info">
            <div class="container">
                <h3>Complete SEO Package</h3>
                <div class="row">
                    <div class="col-md-8">
                        <div class="well"><img src="https://image.opencart.com/cache/5f10a-resize-710x380.jpg"></div>
                        <div class="row"><img src="https:////image.opencart.com/cache/avatar-resize-60x60.jpg"></div>
                        <p>Full SEO automation suite for OpenCart stores with friendly URLs and sitemaps.</p>
                        <div class="extension-review"><p>Great module!</p></div>
                    </div>
                    <div class="col-md-4">
                        <div id="buy" class="well">
                            <div id="price" class="row"><div class="col-xs-5"><strong>Price</strong></div><div class="col-xs-7 text-right">$99.00</div></div>
                            <div class="row"><div class="col-xs-5"><strong>Compatibility</strong></div><div class="col-xs-7">1.5.6.4, 2.3.0.2, 3.0.3.8, 4.1.0.4</div></div>
                        </div>
                        <a href="https://www.opencart.com/index.php?route=marketplace/extension&amp;filter_member=GeekoDev">GeekoDev</a>
                    </div>
                </div>
            </div>
        </div>
        </body></html>
    "#;
    let oc_card = card_occom(
        oc_card_html,
        oc_owner,
        "https://www.opencart.com/index.php?route=marketplace/extension/info&extension_id=17196",
        &opts,
    )
    .expect("real opencart.com card parses");
    assert_eq!(oc_card["external_id"], "occom:17196");
    assert_eq!(oc_card["slug"], "complete-seo-package");
    assert_eq!(oc_card["source_price_usd"], "99.00");
    assert_eq!(oc_card["free"], false);
    assert_eq!(oc_card["specs"], json!([2, 3, 4]));
    assert_eq!(oc_card["legacy_specs"], json!(["opencart 1.5.6.4"]));
    assert_eq!(
        oc_card["images"],
        json!(["https://image.opencart.com/cache/5f10a-resize-710x380.jpg"])
    );
    // Security: prefix-spoofed member name must NOT pass ownership check
    assert!(
        card_occom(
            oc_card_html,
            "https://www.opencart.com/index.php?route=marketplace/extension&filter_member=Geeko",
            "https://www.opencart.com/index.php?route=marketplace/extension/info&extension_id=17196",
            &opts,
        )
        .is_none()
    );

    // 4. OpenCartForum IPS4 pagination, image allowlist, and Cloudflare anti-bot detection
    let ocf_owner = "https://opencartforum.com/profile/12345-strizh";
    let ocf_pag = r#"<ul class="ipsPagination"><li><a href="https://opencartforum.com/profile/12345-strizh/content/page/2/?type=downloads_file">2</a></li></ul>"#;
    assert_eq!(
        pagination_pages(SourceKind::OpenCartForum, ocf_pag, ocf_owner),
        vec!["https://opencartforum.com/profile/12345-strizh/content/page/2/?type=downloads_file"]
    );
    assert!(is_allowed_image_url("https://opencartforum.com/uploads/monthly_2025_03/screen.png"));
    assert!(!is_allowed_image_url("https://opencartforum.com/uploads/avatars/user.jpg"));
    assert!(!is_allowed_image_url("https://prodelo.biz/image/catalog/adaptive/logo_ny.png"));
    assert!(is_antibot_challenge("<!DOCTYPE html><html><head><title>Just a moment...</title></head></html>"));
    assert!(is_antibot_challenge("<script src='/cdn-cgi/challenge-platform/h/b/orchestrate'></script>"));
    assert!(!is_antibot_challenge("<html><head><title>ProDelo OpenCart</title></head></html>"));
}

#[test]
fn mass_audit_v18_occom_spaces_comment_box_and_image_dedupe() {
    let opts = vec![
        (1, "cms".into(), "OpenCart 4.1.x".into()),
        (2, "cms".into(), "OpenCart 3.0.x".into()),
        (10, "php".into(), "7.4".into()),
        (11, "php".into(), "8.3".into()),
    ];

    // 1. OpenCart.com author handles with spaces (%20) like HuntBee%20Services
    let hb_owner =
        "https://www.opencart.com/index.php?route=marketplace/extension&filter_member=HuntBee%20Services";
    assert_eq!(detect_profile(hb_owner), Some(SourceKind::OpenCartCom));
    assert_eq!(
        detect_profile("https://www.opencart.com/index.php?route=marketplace/extension&filter_member=%20Bad"),
        None
    );
    assert_eq!(
        detect_profile("https://www.opencart.com/index.php?route=marketplace/extension&filter_member=Bad%2FPath"),
        None
    );
    let hb_pag = r#"<ul class="pagination"><li><a href="https://www.opencart.com/index.php?route=marketplace/extension&amp;filter_member=HuntBee%20Services&amp;page=2">2</a></li></ul>"#;
    assert_eq!(
        pagination_pages(SourceKind::OpenCartCom, hb_pag, hb_owner),
        vec![format!("{hb_owner}&page=2")]
    );

    // 2. OpenCart.com card: strip #comment-input-box, preserve author .row content, drop thumbnail .row, extract PHP from description
    let hb_card = r#"<html><head><title>FAQ Manager PRO</title></head><body>
      <div id="marketplace-extension-info">
        <div class="container">
          <h3>FAQ Manager PRO</h3>
          <div class="row">
            <div class="col-md-8">
              <div class="well"><img src="https://image.opencart.com/cache/6b26e6c71e46b-resize-710x380.jpg"/></div>
              <div class="row"><div class="col-xs-4"><a href="https://image.opencart.com/cache/abc-resize-500x500.jpg" class="thumbnail" data-lightbox="lightbox-thumbnail"><img src="https://image.opencart.com/cache/abc-resize-100x100.jpg"/></a></div></div>
              <div class="row"><div class="col-md-6"><p>Author feature table inside Bootstrap row tested on PHP 7.4 and PHP 8.3.</p></div></div>
              <div class="extension-review"><h3>What customers say</h3><p>5 stars!</p></div>
              <div id="comment-input-box"><div class="login-layer"><p>Login and write down your comment.</p></div><textarea>Leave your comment</textarea></div>
              <div id="comment-box"></div>
            </div>
            <div class="col-md-4"><div id="buy">
              <div id="price" class="row"><div class="col-xs-5">Price</div><div class="col-xs-7 text-right">$20.00</div></div>
              <div class="row"><div class="col-xs-5">Compatibility</div><div class="col-xs-7">3.0.3.8, 4.1.0.3</div></div>
              <a href="https://www.opencart.com/index.php?route=marketplace/extension&amp;filter_member=HuntBee%20Services">HuntBee Services</a>
            </div></div>
          </div>
        </div>
      </div>
    </body></html>"#;
    let parsed = card_occom(
        hb_card,
        hb_owner,
        "https://www.opencart.com/index.php?route=marketplace/extension/info&extension_id=47219",
        &opts,
    )
    .expect("HuntBee%20Services card must parse cleanly");
    let content = parsed["content"].as_str().unwrap_or("");
    assert!(content.contains("Author feature table inside Bootstrap row"));
    assert!(!content.contains("Login and write down your comment"));
    assert!(!content.contains("Leave your comment"));
    assert!(!content.contains("What customers say"));
    assert_eq!(parsed["source_price_usd"], "20.00");
    assert_eq!(parsed["php"], json!(["7.4", "8.3"]));

    // 3. LiveOpenCart -800x800no-webp image dedupe & category guard, ProDelo 3-segment module guard
    assert_eq!(
        image_dedupe_key("https://liveopencart.ru/image/cache/data/products/mmlivesearchlogo6-800x800no-webp.png"),
        image_dedupe_key("https://liveopencart.ru/image/cache/data/products/mmlivesearchlogo6-650x650.png")
    );
    assert_eq!(
        extract_cache_dimensions("https://liveopencart.ru/image/cache/data/products/logo510-800x800no-webp.jpg"),
        Some((800, 800))
    );
    let pd_cat_html = r#"<div class="product-thumb"><div class="caption"><a href="https://prodelo.biz/moduli-opencart/seo">SEO Category</a><a href="https://prodelo.biz/moduli-opencart/seo/real-mod">Real Mod</a></div></div>"#;
    assert_eq!(
        links_prodelo(pd_cat_html, "https://prodelo.biz/author"),
        vec!["https://prodelo.biz/moduli-opencart/seo/real-mod"]
    );
    let lo_cat_html = r#"<div class="product-thumb"><div class="name"><a href="https://liveopencart.ru/opencart-moduli-shablony/moduli/oplata/">Category</a><a href="https://liveopencart.ru/opencart-moduli-shablony/moduli/oplata/real-pay">Real Pay</a></div></div>"#;
    assert_eq!(
        links(lo_cat_html),
        vec!["https://liveopencart.ru/opencart-moduli-shablony/moduli/oplata/real-pay"]
    );
}

#[tokio::test]
#[ignore = "Prepared seven-card snapshots and isolated seeded database"]
async fn seven_card_preview() {
    let root = std::path::PathBuf::from(std::env::var("GR7_SNAPSHOTS").unwrap());
    let pool = sqlx::PgPool::connect(&std::env::var("GR04_TEST_DATABASE").unwrap())
        .await
        .unwrap();
    let own = sqlx::query_scalar::<_, Value>(CATALOG)
        .bind(
            sqlx::query_scalar::<_, Uuid>(
                "SELECT seller_id FROM modules WHERE slug='shelf-manager'",
            )
            .fetch_one(&pool)
            .await
            .unwrap(),
        )
        .bind(Uuid::nil())
        .fetch_all(&pool)
        .await
        .unwrap();
    let options = sqlx::query_as::<_, (i64, String, String)>(
        "SELECT o.id,g.kind,o.label FROM spec_options o JOIN spec_groups g ON g.id=o.group_id WHERE g.kind IN ('cms','php')",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    let mut out = vec![];
    let urls = links(&std::fs::read_to_string(root.join("profile")).unwrap());
    assert_eq!(urls.len(), 7);
    for (i, (name, base)) in [
        ("indexnow", 1899),
        ("strizh", 4900),
        ("google-indexing-api", 1990),
        ("sapsan", 1450),
        ("shelf-manager", 1200),
        ("strizh", 0),
        ("tbank-acquiring", 900),
    ]
    .iter()
    .enumerate()
    {
        let mut item = card(
            &std::fs::read_to_string(root.join(format!("live{i}"))).unwrap(),
            "https://liveopencart.ru/varyagnord",
            &options,
        )
        .unwrap();
        compare(&mut item, &own);
        assert_eq!(item["matches"], json!([name]), "index {i}");
        assert!(item["cms"].as_array().is_some_and(|v| !v.is_empty()));
        if i == 5 {
            assert!(item["price"].is_null() && item["review_only"] == true && item["trial"] == true)
        } else {
            assert_eq!(item["price"], base.to_string())
        }
        item["source_url"] = json!(urls[i]);
        out.push(item)
    }
    if let Ok(path) = std::env::var("GR7_RESULT") {
        std::fs::write(path, serde_json::to_vec(&out).unwrap()).unwrap()
    }
}

#[test]
#[ignore = "Read-only comparison of selected local distribution archives"]
fn inspect_local_packages() {
    for path in std::env::split_paths(&std::env::var_os("GR7_PACKAGES").unwrap()) {
        let bytes = std::fs::read(path).unwrap();
        let report = crate::services::release_scanner::scan_zip_bytes(&bytes);
        println!(
            "{} {} {} {:?}",
            report.ocmod_summary.version,
            report.package_format,
            report.status,
            report
                .findings
                .iter()
                .map(|finding| &finding.code)
                .collect::<Vec<_>>()
        );
    }
}
