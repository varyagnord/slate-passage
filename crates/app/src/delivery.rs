use std::{
    future::Future,
    io,
    path::{Path, PathBuf},
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::{SystemTime, UNIX_EPOCH},
};

use axum::{
    body::Body,
    extract::{OriginalUri, Request, State},
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use http_body_util::BodyExt;
use sha2::{Digest, Sha256};

const MAX_ETAG_HTML_BYTES: usize = 2 * 1024 * 1024;

pub async fn readiness(State(state): State<crate::state::AppState>) -> impl IntoResponse {
    let healthy = tokio::time::timeout(std::time::Duration::from_secs(2),
        sqlx::query_scalar::<_, i32>("SELECT 1").fetch_one(&state.db)).await.is_ok_and(|result| result.is_ok());
    let status = if healthy { StatusCode::OK } else { StatusCode::SERVICE_UNAVAILABLE };
    (status, [(header::CACHE_CONTROL, "no-store")])
}

pub async fn static_cache(uri: OriginalUri, request: Request, next: Next) -> Response {
    let path = uri.0.path();
    if path.split('/').any(|part| part.starts_with('.')) || path.contains('%') {
        return StatusCode::NOT_FOUND.into_response();
    }
    if let Some(url) = crate::asset_links::static_alias(path) {
        return axum::response::Redirect::permanent(&url).into_response();
    }
    let mut response = next.run(request).await;
    if response.status().is_success() || response.status() == StatusCode::NOT_MODIFIED {
        if path.ends_with("/image-editor/media-avif.js") || path.ends_with("/image-editor/avif-thread.js") {
            response.headers_mut().insert("cross-origin-embedder-policy", HeaderValue::from_static("require-corp"));
        }
        let versioned = path.strip_prefix("/static/v/").and_then(|path| path.split_once('/'))
            .is_some_and(|(digest, _)| digest.len() == 24 && digest.bytes().all(|byte| byte.is_ascii_hexdigit()));
        response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static(if versioned {
            "public, max-age=31536000, immutable"
        } else { "public, no-cache" }));
    }
    response
}

/// HTMX 4 sends a CSS target such as "section#author-report"; older clients sent only the id.
pub fn hx_target_is(headers: &axum::http::HeaderMap, tag: &str, id: &str) -> bool {
    if headers.contains_key("hx-history-restore-request") || headers.get("hx-request").is_none_or(|v| v!="true") {
        return false;
    }
    let Some(target)=headers.get("hx-target").and_then(|v|v.to_str().ok()) else {return false};
    target==id || target.strip_prefix('#')==Some(id)
        || target.strip_prefix(tag).and_then(|v|v.strip_prefix('#'))==Some(id)
}

#[test]
fn htmx_target_is_exact_and_history_is_a_document() {
    let mut headers=axum::http::HeaderMap::new();
    headers.insert("hx-request","true".parse().unwrap());
    for (target,expected) in [("forum-feed",true),("#forum-feed",true),("div#forum-feed",true),("div#forum-feed-other",false),("body",false)] {
        headers.insert("hx-target",target.parse().unwrap());
        assert_eq!(hx_target_is(&headers,"div","forum-feed"),expected);
    }
    headers.insert("hx-target","section#author-report".parse().unwrap());
    assert!(hx_target_is(&headers,"section","author-report"));
    headers.insert("hx-history-restore-request","true".parse().unwrap());
    assert!(!hx_target_is(&headers,"section","author-report"));
}

pub fn vary_hx_request(response: &mut Response) {
    let headers = response.headers_mut();
    let already = headers
        .get_all(header::VARY)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|v| v.split(',').any(|token| token.trim().eq_ignore_ascii_case("hx-request")));
    if !already {
        headers.append(header::VARY, HeaderValue::from_static("HX-Request"));
    }
}

pub fn compute_weak_etag(bytes: &[u8]) -> String {
    let digest = URL_SAFE_NO_PAD.encode(Sha256::digest(bytes));
    format!("W/\"{}\"", &digest[..24.min(digest.len())])
}

pub fn etag_matches_if_none_match(etag: &str, headers: &HeaderMap) -> bool {
    let target = etag.trim();
    let target_norm = target.strip_prefix("W/").unwrap_or(target);
    headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(|token| {
            let trimmed = token.trim();
            trimmed.strip_prefix("W/").unwrap_or(trimmed)
        })
        .any(|candidate| candidate == "*" || candidate == target_norm)
}

pub fn speculation_rules_json() -> &'static str {
    r#"{"prefetch":[{"source":"document","where":{"and":[{"href_matches":["/","/catalog","/catalog/*","/integrations/*","/module/*","/exchange","/exchange/tasks/*","/authors","/authors/*","/blog","/blog/*","/news","/news/*","/forum","/forum/*","/en/*","/de/*","/fr/*","/es/*","/pt-br/*","/zh-cn/*","/uk/*"]},{"not":{"href_matches":["/admin","/admin/*","/account","/account/*","/seller","/seller/*","/auth/*","/checkout/*","/messages/*","/chat/*","/exchange/deals/*","/api/*","/webhooks/*","/lang/*","/offline","/sw.js","/manifest.webmanifest","*/download/*","*/_assistant/*","/forum/new","/forum/preview","*/join","*/solution","*/report","/*?q=*"]}},{"not":{"selector_matches":"[rel~=nofollow], [download], [target=_blank], [data-no-prefetch]"}}]},"eagerness":"moderate"}],"prerender":[{"source":"document","where":{"and":[{"href_matches":["/module/*","/catalog","/catalog/*","/integrations/*","/exchange","/authors/*","/blog/*","/news/*"]},{"not":{"href_matches":["/admin","/admin/*","/account","/account/*","/seller","/seller/*","/auth/*","/checkout/*","/messages/*","/chat/*","/exchange/deals/*","/api/*","/webhooks/*","/lang/*","/offline","/sw.js","/manifest.webmanifest","*/download/*","*/_assistant/*","/forum/new","/forum/preview","*/join","*/solution","*/report","/*?q=*"]}},{"not":{"selector_matches":"[rel~=nofollow], [download], [target=_blank], [data-no-prefetch]"}}]},"eagerness":"conservative"}]}"#
}

pub async fn speculation_rules(headers: HeaderMap) -> Response {
    let body = speculation_rules_json();
    let etag = compute_weak_etag(body.as_bytes());
    let unchanged = etag_matches_if_none_match(&etag, &headers);
    let mut response = if unchanged {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        (
            [(header::CONTENT_TYPE, "application/speculationrules+json; charset=utf-8")],
            body,
        )
            .into_response()
    };
    if let Ok(value) = HeaderValue::from_str(&etag) {
        response.headers_mut().insert(header::ETAG, value);
    }
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=3600, stale-while-revalidate=86400"),
    );
    response.headers_mut().insert(
        header::VARY,
        HeaderValue::from_static("Accept-Encoding"),
    );
    response
}

pub fn early_hints_link_header() -> Option<HeaderValue> {
    let css = miropencart_templates::asset_url("/static/css/app.generated.css");
    let font_ru = miropencart_templates::asset_url("/static/fonts/onest-cyrillic-ruble.woff2");
    let font_latin = miropencart_templates::asset_url("/static/fonts/onest-latin.woff2");
    let value = format!(
        "<{css}>; rel=preload; as=style, <{font_ru}>; rel=preload; as=font; type=\"font/woff2\"; crossorigin, <{font_latin}>; rel=preload; as=font; type=\"font/woff2\"; crossorigin"
    );
    HeaderValue::from_str(&value).ok()
}

fn is_html_response(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|ct| ct.to_ascii_lowercase().starts_with("text/html"))
}

pub fn public_document(
    headers: &HeaderMap,
    content_type: &'static str,
    body: String,
) -> Response {
    // Weak validators identify the document across gzip, Brotli and Zstandard.
    let etag = compute_weak_etag(body.as_bytes());
    let unchanged = etag_matches_if_none_match(&etag, headers);
    let mut response = if unchanged {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        ([(header::CONTENT_TYPE, content_type)], body).into_response()
    };
    if let Ok(value) = HeaderValue::from_str(&etag) {
        response.headers_mut().insert(header::ETAG, value);
    }
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=0, must-revalidate"),
    );
    response.headers_mut().insert(
        header::VARY,
        HeaderValue::from_static("Accept-Encoding"),
    );
    response
}

pub fn is_public_cacheable_path(on_docs: bool, path: &str) -> bool {
    if on_docs {
        return !path.starts_with("/api/") && !path.contains("/_assistant/");
    }
    if path.starts_with("/admin")
        || path.starts_with("/auth/")
        || path.starts_with("/account")
        || path.starts_with("/seller")
        || path.starts_with("/checkout")
        || path.starts_with("/messages")
        || path.starts_with("/chat")
        || path.starts_with("/exchange/deals")
        || path.starts_with("/api/")
        || path.starts_with("/webhooks/")
        || path == "/forum/new"
        || path == "/forum/preview"
    {
        return false;
    }
    matches!(
        path,
        "/" | "/catalog" | "/exchange" | "/authors" | "/blog" | "/news" | "/forum" | "/contact-admin"
    ) || path.starts_with("/catalog/")
        || path.starts_with("/integrations/")
        || path.starts_with("/module/")
        || path.starts_with("/exchange/tasks/")
        || path.starts_with("/authors/")
        || path.starts_with("/blog/")
        || path.starts_with("/news/")
        || path.starts_with("/forum/")
        || path.starts_with("/legal/")
}

pub fn page_cache(on_docs: bool, path: &str, signed_in: bool, response: &mut Response) {
    let public_ok =
        !signed_in && response.status().is_success() && is_public_cacheable_path(on_docs, path);
    let html = is_html_response(response.headers());
    let headers = response.headers_mut();
    if !public_ok {
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, no-store"),
        );
    } else {
        if !headers.contains_key(header::CACHE_CONTROL) {
            headers.insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static("public, max-age=0, must-revalidate"),
            );
        }
        if html {
            if !headers.contains_key(header::LINK)
                && let Some(link) = early_hints_link_header()
            {
                headers.insert(header::LINK, link);
            }
            if !headers.contains_key("speculation-rules") {
                headers.insert(
                    HeaderName::from_static("speculation-rules"),
                    HeaderValue::from_static("\"/speculation-rules.json\""),
                );
            }
        }
    }
    if path == "/catalog"
        || path.starts_with("/catalog/")
        || path.starts_with("/integrations/")
        || path == "/forum"
        || path.starts_with("/forum/")
        || path == "/exchange"
    {
        vary_hx_request(response);
    }
}

pub async fn apply_public_html_etag(
    req_headers: &HeaderMap,
    is_head: bool,
    response: Response,
) -> Response {
    if response.status() != StatusCode::OK {
        return response;
    }
    let headers = response.headers();
    if headers.contains_key(header::ETAG)
        || headers.contains_key(header::SET_COOKIE)
        || !is_html_response(headers)
    {
        return response;
    }
    if let Some(cc) = headers.get(header::CACHE_CONTROL).and_then(|v| v.to_str().ok()) {
        let lower = cc.to_ascii_lowercase();
        if lower.contains("private") || lower.contains("no-store") {
            return response;
        }
    }
    let (mut parts, body) = response.into_parts();
    let Ok(collected) = body.collect().await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let bytes = collected.to_bytes();
    if bytes.len() > MAX_ETAG_HTML_BYTES {
        return Response::from_parts(parts, Body::from(bytes));
    }
    let etag = compute_weak_etag(&bytes);
    if let Ok(value) = HeaderValue::from_str(&etag) {
        parts.headers.insert(header::ETAG, value);
    }
    if !parts.headers.contains_key(header::VARY) {
        parts.headers.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    }
    if etag_matches_if_none_match(&etag, req_headers) {
        parts.status = StatusCode::NOT_MODIFIED;
        parts.headers.remove(header::CONTENT_LENGTH);
        parts.headers.insert(
            HeaderName::from_static("x-miro-cache"),
            HeaderValue::from_static("BYPASS-304"),
        );
        return Response::from_parts(parts, Body::empty());
    }
    if is_head {
        if let Ok(len) = HeaderValue::from_str(&bytes.len().to_string()) {
            parts.headers.insert(header::CONTENT_LENGTH, len);
        }
        return Response::from_parts(parts, Body::empty());
    }
    Response::from_parts(parts, Body::from(bytes))
}
use tokio::io::{AsyncRead, AsyncSeek, ReadBuf};
use tower_http::{
    compression::{
        CompressionLayer, CompressionLevel, Predicate,
        predicate::{DefaultPredicate, SizeAbove},
    },
    services::fs::{Backend, DefaultServeDirFallback, File, ServeDir, TokioBackend},
};

pub fn public_compression() -> CompressionLayer<impl Predicate> {
    CompressionLayer::new()
        .gzip(true)
        .br(true)
        .zstd(true)
        .deflate(false)
        .quality(CompressionLevel::Precise(1))
        .compress_when(DefaultPredicate::new().and(SizeAbove::new(512)))
}

pub fn assets(root: &Path) -> ServeDir<DefaultServeDirFallback, FreshSidecars> {
    encoded_files(root, FreshSidecars::default())
}

pub fn media(root: &Path) -> ServeDir<DefaultServeDirFallback, FreshSidecars> {
    encoded_files(
        root,
        FreshSidecars {
            media_root: Some(Arc::from(root)),
        },
    )
}

fn encoded_files(
    root: &Path,
    backend: FreshSidecars,
) -> ServeDir<DefaultServeDirFallback, FreshSidecars> {
    ServeDir::with_backend(root, backend)
        .append_index_html_on_directories(false)
        .precompressed_gzip()
        .precompressed_br()
        .precompressed_zstd()
}

pub async fn asset_vary(mut response: Response) -> Response {
    let headers = response.headers_mut();
    if !headers.contains_key(header::VARY) {
        headers.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    }
    response
}

pub async fn media_cache(mut response: Response) -> Response {
    if response.status().is_success() || response.status() == StatusCode::NOT_MODIFIED {
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("public, max-age=300, must-revalidate"),
        );
    }
    response
}

#[derive(Clone, Debug, Default)]
pub struct FreshSidecars {
    media_root: Option<Arc<Path>>,
}

impl FreshSidecars {
    fn source(path: &Path) -> Option<PathBuf> {
        const EXTENSIONS: &str = include_str!("../../../scripts/compressible-extensions.txt");

        if !matches!(
            path.extension().and_then(|ext| ext.to_str()),
            Some("br" | "gz" | "zst")
        ) {
            return None;
        }
        let source = path.with_extension("");
        let extension = source.extension()?.to_str()?;
        EXTENSIONS
            .lines()
            .any(|ext| ext.eq_ignore_ascii_case(extension))
            .then_some(source)
    }

    async fn resolve(&self, path: PathBuf) -> io::Result<PathBuf> {
        let Some(root) = &self.media_root else {
            return Ok(path);
        };
        let resolved = tokio::fs::canonicalize(path).await?;
        if resolved.starts_with(root) {
            Ok(resolved)
        } else {
            Err(io::Error::from(io::ErrorKind::NotFound))
        }
    }

    async fn check(&self, source: PathBuf, sidecar: &std::fs::Metadata) -> io::Result<()> {
        let original = TokioBackend.metadata(self.resolve(source).await?).await?;
        let modified_ms =
            |time: SystemTime| time.duration_since(UNIX_EPOCH).ok().map(|d| d.as_millis());
        if original.is_file()
            && modified_ms(original.modified()?)
                .is_some_and(|stamp| sidecar.modified().ok().and_then(modified_ms) == Some(stamp))
        {
            Ok(())
        } else {
            Err(io::Error::from(io::ErrorKind::NotFound))
        }
    }
}

pub struct OpenedFile {
    file: <TokioBackend as Backend>::File,
    checked_metadata: Option<std::fs::Metadata>,
}

impl AsyncRead for OpenedFile {
    fn poll_read(
        self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().file).poll_read(cx, buf)
    }
}

impl AsyncSeek for OpenedFile {
    fn start_seek(self: Pin<&mut Self>, position: io::SeekFrom) -> io::Result<()> {
        Pin::new(&mut self.get_mut().file).start_seek(position)
    }

    fn poll_complete(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<u64>> {
        Pin::new(&mut self.get_mut().file).poll_complete(cx)
    }
}

impl File for OpenedFile {
    type Metadata = std::fs::Metadata;
    type MetadataFuture<'a> = Pin<Box<dyn Future<Output = io::Result<Self::Metadata>> + Send + 'a>>;

    fn metadata(&self) -> Self::MetadataFuture<'_> {
        Box::pin(async {
            match &self.checked_metadata {
                Some(metadata) => Ok(metadata.clone()),
                None => self.file.metadata().await,
            }
        })
    }
}

impl Backend for FreshSidecars {
    type File = OpenedFile;
    type Metadata = <TokioBackend as Backend>::Metadata;
    type OpenFuture = Pin<Box<dyn Future<Output = io::Result<OpenedFile>> + Send>>;
    type MetadataFuture = <TokioBackend as Backend>::MetadataFuture;

    fn open(&self, path: PathBuf) -> Self::OpenFuture {
        let backend = self.clone();
        Box::pin(async move {
            let source = Self::source(&path);
            let file = TokioBackend.open(backend.resolve(path).await?).await?;
            // Check the opened file so a concurrent atomic replacement can't mix builds.
            let checked_metadata = if let Some(source) = source {
                let metadata = file.metadata().await?;
                backend.check(source, &metadata).await?;
                Some(metadata)
            } else {
                None
            };
            Ok(OpenedFile { file, checked_metadata })
        })
    }

    fn metadata(&self, path: PathBuf) -> Self::MetadataFuture {
        let backend = self.clone();
        Box::pin(async move {
            let source = Self::source(&path);
            let metadata = TokioBackend.metadata(backend.resolve(path).await?).await?;
            if let Some(source) = source {
                backend.check(source, &metadata).await?;
            }
            Ok(metadata)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speculation_rules_is_valid_json_and_excludes_private_routes() {
        let parsed: serde_json::Value =
            serde_json::from_str(speculation_rules_json()).expect("valid speculation rules json");
        let prefetch = parsed.get("prefetch").and_then(|v| v.as_array()).expect("prefetch rules");
        let prerender = parsed.get("prerender").and_then(|v| v.as_array()).expect("prerender rules");
        assert_eq!(prefetch.len(), 1);
        assert_eq!(prerender.len(), 1);
        assert_eq!(prefetch[0]["eagerness"], "moderate");
        assert_eq!(prerender[0]["eagerness"], "conservative");
        let raw = speculation_rules_json();
        for excluded in ["/admin/*", "/account/*", "/seller/*", "/checkout/*", "*/download/*"] {
            assert!(raw.contains(excluded), "missing exclusion {excluded}");
        }
    }

    #[test]
    fn early_hints_header_preloads_css_and_onest_fonts() {
        let header_val = early_hints_link_header().expect("link header");
        let text = header_val.to_str().expect("utf8 link header");
        assert!(text.contains("app.generated.css>; rel=preload; as=style"));
        assert!(text.contains("onest-cyrillic-ruble.woff2>; rel=preload; as=font; type=\"font/woff2\"; crossorigin"));
        assert!(text.contains("onest-latin.woff2>; rel=preload; as=font; type=\"font/woff2\"; crossorigin"));
    }

    #[test]
    fn etag_matching_supports_weak_strong_lists_and_wildcard() {
        let etag = compute_weak_etag(b"<html>hello</html>");
        assert!(etag.starts_with("W/\""));

        let mut headers = HeaderMap::new();
        headers.insert(header::IF_NONE_MATCH, HeaderValue::from_str(&etag).unwrap());
        assert!(etag_matches_if_none_match(&etag, &headers));

        let strong = etag.strip_prefix("W/").unwrap();
        headers.insert(
            header::IF_NONE_MATCH,
            HeaderValue::from_str(&format!("\"other\", {strong}")).unwrap(),
        );
        assert!(etag_matches_if_none_match(&etag, &headers));

        headers.insert(header::IF_NONE_MATCH, HeaderValue::from_static("*"));
        assert!(etag_matches_if_none_match(&etag, &headers));

        headers.insert(header::IF_NONE_MATCH, HeaderValue::from_static("W/\"different\""));
        assert!(!etag_matches_if_none_match(&etag, &headers));
    }
}
