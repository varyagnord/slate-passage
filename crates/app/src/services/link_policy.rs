//! High-performance, allowlist-first outbound link policy guard (v55).
//!
//! Designed for zero extra DB queries on the hot path:
//! - Static domain tables and one lazily compiled URL matcher.
//! - Exact subdomain boundary matching (`blog.liveopencart.ru` matches `liveopencart.ru`,
//!   while `myopencart.example` never false-positives on `opencart.com`).
//! - Guards against userinfo `@` spoofing, protocol-relative `//`, bare domains without scheme,
//!   obfuscated spellings (`site[.]ru`, `site (dot) ru`), URL shorteners, cloud drives,
//!   and direct external archive downloads (`.ocmod.zip`, `.zip`, `.rar`, `.7z`, `.tar.gz`).
//! - Provides SSRF-safe host validation for the async HEAD redirect probe worker backed by
//!   `outbound_link_probe_cache` (migration 218, 7-day TTL).

use crate::state::AppState;
use regex_automata::meta::Regex;
use sha2::{Digest, Sha256};
use std::{net::IpAddr, sync::LazyLock, time::Duration};
use url::Url;

/// Policy category assigned to a flagged link or text mention.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkCategory {
    Competitor,
    FileHost,
    Shortener,
    ExternalArchive,
}

/// Enforcement action produced by the classifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkAction {
    Allow,
    StripHrefKeepText,
    Block,
}

/// Classification result for a single URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UrlPolicyDecision {
    pub host: String,
    pub action: LinkAction,
    pub category: Option<LinkCategory>,
}

/// Output of `strip_disallowed_links`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StripResult {
    pub cleaned: String,
    pub removed_count: usize,
}

const COMPETITOR_DOMAINS: &[&str] = &[
    "liveopencart.ru",
    "liveopencart.com",
    "prodelo.biz",
    "opencartforum.com",
    "opencartforum.ru",
    "opencart-russia.ru",
    "ocstore.com",
    "opencart.com",
    "opencart.club",
    "opencartmaster.ru",
    "feofan.club",
    "feofan.net",
    "nulled.cc",
    "nulled.in",
    "slivup.ru",
    "sharewood.biz",
];

const FILE_HOST_DOMAINS: &[&str] = &[
    "disk.yandex.ru",
    "disk.yandex.com",
    "yadi.sk",
    "drive.google.com",
    "dropbox.com",
    "mega.nz",
    "cloud.mail.ru",
    "mediafire.com",
    "pixeldrain.com",
    "files.fm",
    "transfiles.ru",
    "wdfiles.ru",
];

const SHORTENER_DOMAINS: &[&str] = &[
    "clck.ru",
    "vk.cc",
    "bit.ly",
    "tinyurl.com",
    "cutt.ly",
    "t.co",
    "is.gd",
    "rb.gy",
    "shorturl.at",
    "goo.gl",
    "lnkd.in",
    "u.to",
];

const ALLOWED_DOMAINS: &[&str] = &[
    "miropencart.ru",
    "github.com",
    "gitlab.com",
    "rutube.ru",
    "vkvideo.ru",
    "dzen.ru",
    "youtube-nocookie.com",
    "player.vimeo.com",
    "vimeo.com",
    "yandex.ru",
    "id.vk.com",
    "developers.sber.ru",
    "developer.tbank.ru",
    "nalog.gov.ru",
    "cbr.ru",
    "cash-ntt.kontur.ru",
    "indexnow.org",
    "webmaster.yandex.ru",
    "search.google.com",
    "developers.google.com",
    "console.cloud.google.com",
    "php.net",
];

const ARCHIVE_SUFFIXES: &[&str] = &[".ocmod.zip", ".zip", ".rar", ".7z", ".tar.gz", ".tgz"];

#[inline]
fn matches_domain(host: &str, domain: &str) -> bool {
    let h = host.trim_end_matches('.');
    if h.eq_ignore_ascii_case(domain) {
        return true;
    }
    if h.len() > domain.len() + 1
        && h.as_bytes()[h.len() - domain.len()..].eq_ignore_ascii_case(domain.as_bytes())
    {
        return h.as_bytes()[h.len() - domain.len() - 1] == b'.';
    }
    false
}

/// Extract normalized lowercase hostname from full (`https://`), protocol-relative (`//`),
/// or bare (`blog.liveopencart.ru/post`) URLs. Resists userinfo `@` spoofing.
pub fn extract_url_host(raw: &str) -> String {
    let trimmed = raw
        .trim()
        .trim_start_matches(|c: char| matches!(c, '(' | '[' | '<' | '"' | '\'' | '«'))
        .trim_end_matches(|c: char| {
            matches!(
                c,
                ')' | ']' | '>' | '"' | '\'' | '»' | '.' | ',' | ';' | '!' | '?'
            )
        });
    if trimmed.is_empty() {
        return String::new();
    }
    let after_scheme = if let Some(rest) = trimmed.strip_prefix("//") {
        rest
    } else if let Some(pos) = trimmed.find("://") {
        &trimmed[pos + 3..]
    } else {
        trimmed
    };
    let authority = after_scheme
        .split(|c| matches!(c, '/' | '?' | '#'))
        .next()
        .unwrap_or("");
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let host = if host_port.starts_with('[') {
        host_port
            .trim_start_matches('[')
            .split(']')
            .next()
            .unwrap_or("")
    } else {
        host_port.split(':').next().unwrap_or("")
    };
    host.trim_end_matches('.').to_ascii_lowercase()
}

fn has_archive_extension(raw_url: &str) -> bool {
    let path_only = raw_url
        .split(['?', '#'])
        .next()
        .unwrap_or(raw_url)
        .to_ascii_lowercase();
    ARCHIVE_SUFFIXES.iter().any(|ext| path_only.ends_with(ext))
}

fn is_allowed_release_archive(host: &str, raw_url: &str) -> bool {
    if matches_domain(host, "miropencart.ru") {
        return true;
    }
    let lower = raw_url
        .split(['?', '#'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if matches_domain(host, "github.com")
        && (lower.contains("/releases/download/") || lower.contains("/archive/"))
    {
        return true;
    }
    if matches_domain(host, "gitlab.com")
        && (lower.contains("/-/archive/") || lower.contains("/-/releases/"))
    {
        return true;
    }
    false
}

/// Normalize obfuscated domain patterns like `prodelo[.]biz`, `site (dot) ru`, `clck . ru`.
pub fn normalize_obfuscated_dots(text: &str) -> String {
    let mut s = text.to_owned();
    for marker in [
        " (dot) ", " [dot] ", " . ", "[.]", "[dot]", "(dot)", "(.)", "{.}",
    ] {
        if s.contains(marker) {
            s = s.replace(marker, ".");
        }
    }
    s
}

/// Fast single-URL policy classifier (disallowed categories checked before allowlist).
pub fn classify_url(raw_url: &str) -> UrlPolicyDecision {
    let normalized = normalize_obfuscated_dots(raw_url);
    let absolute = if normalized.starts_with("//") {
        format!("https:{normalized}")
    } else {
        normalized.clone()
    };
    let parsed = Url::parse(&absolute).ok();
    let host = parsed
        .as_ref()
        .and_then(Url::host_str)
        .map(str::to_owned)
        .unwrap_or_else(|| extract_url_host(&normalized));
    if host == "docs.opencart.com" && !has_archive_extension(raw_url) {
        return UrlPolicyDecision {
            host,
            action: LinkAction::Allow,
            category: None,
        };
    }
    if host.is_empty() {
        return UrlPolicyDecision {
            host,
            action: LinkAction::Allow,
            category: None,
        };
    }

    if COMPETITOR_DOMAINS.iter().any(|d| matches_domain(&host, d)) {
        return UrlPolicyDecision {
            host,
            action: LinkAction::StripHrefKeepText,
            category: Some(LinkCategory::Competitor),
        };
    }
    if FILE_HOST_DOMAINS.iter().any(|d| matches_domain(&host, d)) {
        return UrlPolicyDecision {
            host,
            action: LinkAction::Block,
            category: Some(LinkCategory::FileHost),
        };
    }
    if SHORTENER_DOMAINS.iter().any(|d| matches_domain(&host, d)) {
        return UrlPolicyDecision {
            host,
            action: LinkAction::Block,
            category: Some(LinkCategory::Shortener),
        };
    }
    if has_archive_extension(raw_url) && !is_allowed_release_archive(&host, raw_url) {
        return UrlPolicyDecision {
            host,
            action: LinkAction::Block,
            category: Some(LinkCategory::ExternalArchive),
        };
    }

    UrlPolicyDecision {
        host,
        action: LinkAction::Allow,
        category: None,
    }
}

/// SSRF guard for the async HEAD redirect probe worker.
/// Rejects loopback, private RFC1918, link-local, CGNAT, ULA IPv6, and local TLDs.
pub fn is_safe_public_probe_host(host: &str) -> bool {
    let h = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if h.is_empty()
        || h == "localhost"
        || h.ends_with(".localhost")
        || h.ends_with(".local")
        || h.ends_with(".internal")
        || h.ends_with(".lan")
    {
        return false;
    }
    if let Ok(ip) = h.trim_matches(['[', ']']).parse::<IpAddr>() {
        return probe_address(ip);
    }
    h.contains('.')
        && h.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
}

fn probe_address(ip: IpAddr) -> bool {
    if !super::ai_provider::is_public_ip(ip) {
        return false;
    }
    match ip {
        IpAddr::V4(v) => {
            v.octets()[0] < 224 && !matches!(v.octets(), [192, 0, 0, _] | [192, 88, 99, _])
        }
        IpAddr::V6(v) => {
            let [a, b, ..] = v.segments();
            (0x2000..=0x3fff).contains(&a)
                && a != 0x2002
                && !(a == 0x2001 && (b <= 0x01ff || b == 0xdb8))
        }
    }
}

/// Work on DOM nodes, never split serialized HTML or rewrite whitespace in examples.
pub fn strip_disallowed_links(text: &str) -> StripResult {
    let (cleaned, removed_count, _) = inspect(text, &[], false);
    StripResult {
        cleaned,
        removed_count,
    }
}

pub fn sanitize_html_outbound_links(html: &str) -> String {
    render_with_policy(html, &[])
}

pub fn render_with_policy(html: &str, blocked: &[Vec<u8>]) -> String {
    // Sanitize markup even for historical rows. The DOM pass only removes
    // destinations or sets static rel/target values on sanitized anchors.
    let safe = ammonia::clean(html);
    inspect(&safe, blocked, true).0
}

fn hash_url(u: &Url) -> Vec<u8> {
    Sha256::digest(u.as_str().as_bytes()).to_vec()
}

fn inspect(text: &str, blocked: &[Vec<u8>], render: bool) -> (String, usize, Vec<Url>) {
    if !text.contains('.') && !text.contains('<') && !text.contains("dot") {
        return (text.into(), 0, vec![]);
    }
    let doc = dom_query::Document::fragment(text);
    let mut changed = false;
    let mut count = 0;
    let mut urls = Vec::new();
    for node in doc.root().descendants() {
        if node.node_name().as_deref() == Some("a") {
            let Some(href) = node.attr("href") else {
                continue;
            };
            let raw = href.trim();
            if raw.starts_with('#')
                || raw.starts_with('?')
                || (raw.starts_with('/') && !raw.starts_with("//") && !raw.contains('\\'))
            {
                continue;
            }
            let url = if raw.starts_with("//") {
                Url::parse(&format!("https:{raw}"))
            } else {
                Url::parse(raw)
            };
            let Ok(mut url) = url else {
                if classify_url(raw).action != LinkAction::Allow || raw.contains('\\') {
                    node.remove_attr("href");
                    node.rename("span");
                    count += 1;
                }
                continue;
            };
            if matches!(url.scheme(), "mailto" | "tel") {
                continue;
            }
            url.set_fragment(None);
            let decision = classify_url(url.as_str());
            if !matches!(url.scheme(), "http" | "https")
                || !url.username().is_empty()
                || url.password().is_some()
                || decision.action != LinkAction::Allow
                || !is_safe_public_probe_host(&decision.host)
                || (!blocked.is_empty() && blocked.contains(&hash_url(&url)))
            {
                node.remove_attrs(&["href", "rel", "target"]);
                node.rename("span");
                count += 1;
            } else if !matches_domain(&decision.host, "miropencart.ru") {
                if render {
                    node.set_attr("rel", "noopener noreferrer ugc nofollow");
                    node.set_attr("target", "_blank");
                    changed = true;
                } else if urls.len() < 12
                    && !ALLOWED_DOMAINS
                        .iter()
                        .any(|d| matches_domain(&decision.host, d))
                    && !urls.contains(&url)
                {
                    urls.push(url);
                }
            }
        } else if node.is_text() {
            let content = node.text();
            if !content.contains('.') && !content.contains("dot") {
                continue;
            }
            if node.ancestors_it(None).any(|p| {
                matches!(
                    p.node_name().as_deref(),
                    Some("pre" | "code" | "textarea" | "script" | "style")
                )
            }) {
                continue;
            }
            static LINKS: LazyLock<Regex> = LazyLock::new(|| {
                Regex::new(r#"(?i)(?:https?://|//)?(?:[\w-]+(?:\.| \. | \(dot\) | \[dot\] |\[\.\]|\[dot\]|\(dot\)|\(\.\)|\{\.\}))+[a-z]{2,}(?:/[^\s<>"'\)\]]*)?"#).unwrap()
            });
            let mut out = String::new();
            let mut last = 0;
            for m in LINKS.find_iter(content.as_bytes()) {
                let tok = &content[m.start()..m.end()];
                let d = classify_url(tok);
                if d.action == LinkAction::Allow
                    || (d.category == Some(LinkCategory::ExternalArchive) && !tok.contains('/'))
                {
                    continue;
                }
                out.push_str(&content[last..m.start()]);
                last = m.end();
                count += 1;
            }
            if last != 0 {
                out.push_str(&content[last..]);
                node.set_text(out);
            }
        }
    }
    let cleaned = if changed || count > 0 {
        doc.select_single("html").inner_html().to_string()
    } else {
        text.to_owned()
    };
    (cleaned, count, urls)
}

fn probe_allowed(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url.domain().is_some_and(is_safe_public_probe_host)
        && url.as_str().len() <= 2048
}

/// Every redirect is classified and resolved again, without a proxy or cookies.
/// Only HEAD is used. Never fetch the body, even if the server rejects HEAD.
async fn head_chain(mut url: Url) -> Option<&'static str> {
    for _ in 0..4 {
        let d = classify_url(url.as_str());
        if d.action != LinkAction::Allow {
            return Some(if d.category == Some(LinkCategory::ExternalArchive) {
                "direct_archive"
            } else {
                "redirect_competitor"
            });
        }
        if !probe_allowed(&url) {
            return Some("blocked_ssrf");
        }
        let host = url.domain()?;
        let addresses = tokio::net::lookup_host((host, 443))
            .await
            .ok()?
            .collect::<Vec<_>>();
        if addresses.is_empty() {
            return None;
        }
        if addresses.iter().any(|a| !probe_address(a.ip())) {
            return Some("blocked_ssrf");
        }
        let client = reqwest::Client::builder()
            .no_proxy()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .resolve_to_addrs(host, &addresses)
            .timeout(Duration::from_secs(3))
            .build()
            .ok()?;
        let res = client.head(url.clone()).send().await.ok()?;
        if res.status().is_redirection() {
            url = url
                .join(
                    res.headers()
                        .get(reqwest::header::LOCATION)?
                        .to_str()
                        .ok()?,
                )
                .ok()?;
            continue;
        }
        if !res.status().is_success() {
            return None;
        }
        let mime = res
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        return Some(
            if matches!(
                mime.as_str(),
                "application/zip"
                    | "application/x-zip-compressed"
                    | "application/x-rar-compressed"
                    | "application/x-7z-compressed"
            ) {
                "direct_archive"
            } else {
                "ok"
            },
        );
    }
    None
}

async fn probe(db: &sqlx::PgPool, url: Url) -> Result<String, sqlx::Error> {
    let hash = hash_url(&url);
    if let Some(status) = sqlx::query_scalar(
        "SELECT status FROM outbound_link_probe_cache WHERE url_hash=$1 AND expires_at>now()",
    )
    .bind(&hash)
    .fetch_optional(db)
    .await?
    {
        return Ok(status);
    }
    let host = url.host_str().unwrap_or_default().to_owned();
    let status = tokio::time::timeout(Duration::from_secs(5), head_chain(url))
        .await
        .ok()
        .flatten()
        .unwrap_or("timeout");
    sqlx::query("INSERT INTO outbound_link_probe_cache(url_hash,url_host,status,expires_at)
      VALUES($1,$2,$3,now()+CASE WHEN $3='timeout' THEN interval '1 hour' ELSE interval '7 days' END)
      ON CONFLICT(url_hash) DO UPDATE SET status=EXCLUDED.status,checked_at=now(),expires_at=EXCLUDED.expires_at")
      .bind(hash).bind(host).bind(status).execute(db).await?;
    Ok(status.into())
}

fn listing_weight(days: i64, novelty: Option<u8>, verified: bool, hits: usize, docs: bool) -> i16 {
    let score = novelty.unwrap_or(50).max(if verified { 35 } else { 0 });
    match super::import_enrichment::compute_listing_freshness_tier(days, score, hits, docs) {
        "demoted_copy" => 70,
        "boost" => 130,
        _ => 100,
    }
}

async fn refresh(state: &AppState) -> Result<bool, sqlx::Error> {
    let db = &state.db;
    let admission = state.priority.admit().await;
    // Never hold a connection during DNS or HTTP. Writes to the listing revoke
    // the lease, so an older job cannot overwrite newer author edits.
    type Job = (
        uuid::Uuid,
        uuid::Uuid,
        String,
        Option<String>,
        bool,
        i64,
        bool,
        Vec<Vec<u8>>,
    );
    let job: Option<Job> = sqlx::query_as(
        "WITH job AS (
            UPDATE listing_policy SET lease=uuidv7(),due_at=now()+interval '3 minutes'
            WHERE module_id=(SELECT module_id FROM listing_policy WHERE due_at<=now() ORDER BY due_at,module_id LIMIT 1 FOR UPDATE SKIP LOCKED)
            RETURNING module_id,lease,blocked)
         SELECT m.id,j.lease,m.description_html,r.original,coalesce(r.verified,false),
          floor(extract(epoch FROM now()-coalesce(rel.created_at,m.created_at))/86400)::bigint,
          EXISTS(SELECT 1 FROM module_docs_pages d WHERE d.module_id=m.id AND d.is_published),j.blocked
         FROM job j JOIN modules m ON m.id=j.module_id
         LEFT JOIN LATERAL (
          SELECT ir.seo_original_snapshot->>'description_html' AS original,
                 (ir.source_id IS NULL OR s.phase='verified') AS verified
          FROM import_rows ir LEFT JOIN import_sources s ON s.id=ir.source_id AND s.seller=ir.seller
          WHERE ir.seller=m.seller_id AND ir.module_id=m.id AND ir.phase='saved'
          ORDER BY ir.id DESC LIMIT 1) r ON true
         LEFT JOIN LATERAL (
          SELECT created_at FROM module_releases
          WHERE module_id=m.id AND version=m.current_version AND release_status='approved'
          ORDER BY created_at DESC LIMIT 1) rel ON true
         WHERE m.status='published' AND NOT m.is_demo")
        .fetch_optional(db).await?;
    let Some((id, lease, html, original, verified, days, docs, previous)) = job else {
        return Ok(false);
    };
    drop(admission);
    let (_, hits, urls) = inspect(&html, &[], false);
    let mut blocked = Vec::new();
    let mut retry = false;
    for url in urls {
        if !probe_allowed(&url) {
            continue;
        }
        let hash = hash_url(&url);
        match probe(db, url).await?.as_str() {
            "ok" => {}
            "timeout" => {
                retry = true;
                if previous.contains(&hash) {
                    blocked.push(hash);
                }
            }
            _ => blocked.push(hash),
        }
    }
    // A verified self-import is never demoted for retaining its own wording.
    // Unknown originality is neutral. Avoid noisy signals from tiny snippets.
    let novelty = original
        .as_deref()
        .filter(|v| v.split_whitespace().count() >= 30 && html.split_whitespace().count() >= 30)
        .map(|v| super::import_enrichment::estimate_seo_uniqueness_pct(v, &html));
    let weight = listing_weight(days, novelty, verified, hits + blocked.len(), docs);
    let changed: Option<bool> = sqlx::query_scalar(
        "UPDATE listing_policy SET weight=$3,novelty=$4,blocked=$5,lease=NULL,
         due_at=now()+CASE WHEN $6 THEN interval '1 hour' ELSE interval '1 day' END
         WHERE module_id=$1 AND lease=$2 RETURNING OLD.weight<>NEW.weight OR OLD.blocked<>NEW.blocked")
        .bind(id).bind(lease).bind(weight).bind(novelty.map(i16::from)).bind(blocked).bind(retry).fetch_optional(db).await?;
    if changed == Some(true) {
        state.cache.bump_catalog();
    }
    Ok(true)
}

pub async fn worker(state: AppState) {
    let mut cleanup = tokio::time::Instant::now();
    loop {
        if tokio::time::Instant::now() >= cleanup {
            if let Err(e) = sqlx::query(
                "DELETE FROM outbound_link_probe_cache WHERE expires_at<now() AND url_hash IN (
                   SELECT url_hash FROM outbound_link_probe_cache WHERE expires_at<now() ORDER BY expires_at LIMIT 1000
                )"
            ).execute(&state.db).await {
                tracing::warn!(%e,"link policy cleanup");
            }
            cleanup = tokio::time::Instant::now() + Duration::from_secs(3600);
        }
        let delay = match refresh(&state).await {
            Ok(true) => 1,
            Ok(false) => 30,
            Err(e) => {
                tracing::warn!(%e,"listing policy refresh");
                60
            }
        };
        tokio::time::sleep(Duration::from_secs(delay)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verified_self_import_is_neutral_and_boost_requires_evidence() {
        assert_eq!(listing_weight(90, Some(12), true, 0, true), 100);
        assert_eq!(listing_weight(90, None, false, 0, true), 100);
        assert_eq!(listing_weight(90, Some(70), true, 0, true), 130);
        assert_eq!(listing_weight(91, Some(70), true, 0, true), 100);
        assert_eq!(listing_weight(1, Some(99), true, 1, true), 70);
        assert_eq!(listing_weight(1, Some(99), true, 0, false), 100);
    }

    #[test]
    fn rejects_private_destinations_and_nonstandard_probes() {
        for s in [
            "0.0.0.1",
            "192.0.2.4",
            "198.18.0.1",
            "240.0.0.4",
            "[::ffff:127.0.0.1]",
            "[fe80::1]",
            "[2001:db8::1]",
            "[64:ff9b::a00:1]",
        ] {
            assert!(!is_safe_public_probe_host(s), "{s}");
        }
        for u in [
            "http://example.org/a",
            "https://user@example.org/",
            "https://example.org:8080/a",
            "https://127.0.0.1/",
        ] {
            assert!(!probe_allowed(&Url::parse(u).unwrap()));
        }
    }

    #[test]
    fn clean_import_preserves_code_and_technical_docs() {
        let s = r#"<p>Модуль  для теста liveopencart (dot) ru/x</p><pre>test  liveopencart.ru  file.zip</pre><a href='https://docs.opencart.com/en/'>Help</a>"#;
        let result = strip_disallowed_links(s);
        assert_eq!(result.removed_count, 1);
        assert!(result.cleaned.contains("Модуль  для теста"));
        assert!(result.cleaned.contains("test  liveopencart.ru  file.zip"));
        assert!(result.cleaned.contains("docs.opencart.com"));
        assert_eq!(strip_disallowed_links(&result.cleaned).removed_count, 0);
    }

    #[test]
    fn cached_block_removes_destination_even_with_an_anchor_fragment() {
        let hash = hash_url(&Url::parse("https://example.org/docs").unwrap());
        let out = render_with_policy(
            "<a HREF = 'https://example.org/docs#x'>Text</a><a href='/docs'>Docs</a>",
            &[hash],
        );
        assert!(!out.contains("example.org"));
        assert!(out.contains("Text"));
        assert!(out.contains("href=\"/docs\""));
    }

    #[test]
    fn host_extractor_blocks_userinfo_spoofing() {
        assert_eq!(
            extract_url_host("https://github.com@liveopencart.ru/mod.zip"),
            "liveopencart.ru"
        );
        assert_eq!(
            extract_url_host("//blog.liveopencart.ru/post"),
            "blog.liveopencart.ru"
        );
        assert_eq!(extract_url_host("clck.ru/abc"), "clck.ru");
    }

    #[test]
    fn classifier_catches_all_bypass_categories_and_allows_legit() {
        assert_eq!(
            classify_url("https://blog.liveopencart.ru/p/1").category,
            Some(LinkCategory::Competitor)
        );
        assert_eq!(
            classify_url("https://disk.yandex.ru/d/abc").category,
            Some(LinkCategory::FileHost)
        );
        assert_eq!(
            classify_url("https://clck.ru/xyz").category,
            Some(LinkCategory::Shortener)
        );
        assert_eq!(
            classify_url("https://mirror.example/mod.ocmod.zip").category,
            Some(LinkCategory::ExternalArchive)
        );
        assert_eq!(
            classify_url("https://github.com/acme/mod/releases/download/v1.0/mod.ocmod.zip").action,
            LinkAction::Allow
        );
        assert_eq!(
            classify_url("https://myopencart.example/docs").action,
            LinkAction::Allow
        );
    }

    #[test]
    fn ssrf_guard_rejects_private_and_loopback_hosts() {
        assert!(!is_safe_public_probe_host("localhost"));
        assert!(!is_safe_public_probe_host("127.0.0.1"));
        assert!(!is_safe_public_probe_host("10.0.0.1"));
        assert!(!is_safe_public_probe_host("169.254.169.254"));
        assert!(!is_safe_public_probe_host("192.168.1.5"));
        assert!(!is_safe_public_probe_host("::1"));
        assert!(is_safe_public_probe_host("github.com"));
        assert!(is_safe_public_probe_host("example-author.ru"));
    }

    #[test]
    fn html_sanitizer_strips_forbidden_and_marks_allowed_ugc() {
        let raw = r#"<a href="https://blog.liveopencart.ru/x">Гайд</a> и <a href="https://github.com/a/b">Код</a>"#;
        let out = sanitize_html_outbound_links(raw);
        assert!(!out.contains("liveopencart.ru"));
        assert!(out.contains("Гайд"));
        assert!(out.contains("rel=\"noopener noreferrer ugc nofollow\""));
    }
}
