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
    extract::{OriginalUri, Request, State},
    http::{HeaderValue, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};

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
    let mut response = next.run(request).await;
    if response.status().is_success() || response.status() == StatusCode::NOT_MODIFIED {
        let versioned = path.strip_prefix("/static/v/").and_then(|path| path.split_once('/'))
            .is_some_and(|(digest, _)| digest.len() == 24 && digest.bytes().all(|byte| byte.is_ascii_hexdigit()));
        response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static(if versioned {
            "public, max-age=31536000, immutable"
        } else { "public, no-cache" }));
    }
    response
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

pub fn public_document(
    headers: &axum::http::HeaderMap,
    content_type: &'static str,
    body: String,
) -> Response {
    use axum::{http::{StatusCode, header}, response::IntoResponse};
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use sha2::{Digest, Sha256};

    // Weak validators identify the XML across gzip, Brotli and Zstandard.
    let etag = format!("W/\"{}\"", URL_SAFE_NO_PAD.encode(Sha256::digest(body.as_bytes())));
    let unchanged = headers.get_all(header::IF_NONE_MATCH).iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(str::trim)
        .any(|value| value == "*" || value.strip_prefix("W/").unwrap_or(value) == &etag[2..]);
    let mut response = if unchanged {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        ([(header::CONTENT_TYPE, content_type)], body).into_response()
    };
    if let Ok(value) = header::HeaderValue::from_str(&etag) {
        response.headers_mut().insert(header::ETAG, value);
    }
    response.headers_mut().insert(header::CACHE_CONTROL,
        header::HeaderValue::from_static("public, max-age=0, must-revalidate"));
    response.headers_mut().insert(header::VARY, header::HeaderValue::from_static("Accept-Encoding"));
    response
}

pub fn page_cache(path: &str, response: &mut Response) {
    let headers = response.headers_mut();
    if !headers.contains_key(header::CACHE_CONTROL) {
        let revalidate = matches!(path, "/" | "/catalog" | "/authors" | "/blog" | "/news");
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(if revalidate {
            "private, no-cache"
        } else { "private, no-store" }));
    }
    if path == "/catalog" || path.starts_with("/catalog/") || path.starts_with("/forum/") {
        vary_hx_request(response);
    }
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
