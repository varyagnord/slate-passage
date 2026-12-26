//! Only public, locally managed image variants can be attached. Never fetch a submitted URL.
use super::{AppState, Failure, Url, Value, dzen};
use crate::services::{
    media, storage_hub,
    video_gateway::{VK_API, VK_API_VERSION},
};
use reqwest::{Client, RequestBuilder, multipart};
use std::path::PathBuf;

fn variant(path: &str) -> Option<String> {
    if let Some((id, _)) = media::image_location(path) {
        return Some(media::social_preview_url(id));
    }
    let product = path
        .strip_prefix("/static/products/")?
        .strip_suffix(".avif")?;
    (!product.is_empty()
        && product
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_')))
    .then(|| format!("/static/products/{product}-social.jpg"))
}

fn editorial(title: &str) -> &'static str {
    let title = title.to_lowercase();
    for (needle, i) in [
        ("достав", 4),
        ("поиск", 5),
        ("фото", 6),
        ("изображ", 6),
        ("оплат", 7),
        ("кэш", 2),
        ("кеш", 2),
        ("скорост", 1),
        ("ссылк", 8),
        ("цен", 9),
        ("уведом", 0),
    ] {
        if title.contains(needle) {
            return dzen::COVERS[i];
        }
    }
    dzen::COVERS[3]
}

pub(super) fn path(raw: &str, origin: &str, title: &str) -> String {
    let path = raw.strip_prefix(origin).unwrap_or(raw);
    if let Some(file) = variant(path) {
        return file;
    }
    let original = if dzen::COVERS.contains(&path) {
        path
    } else {
        editorial(title)
    };
    original.replace(".avif", "-social.jpg")
}

fn file(app: &AppState, path: &str) -> Option<PathBuf> {
    if media::social_preview_location(path).is_some() {
        return Some(app.config.media_dir.join(path.strip_prefix("/media/")?));
    }
    let original = path.strip_suffix("-social.jpg")?.to_owned() + ".avif";
    if dzen::COVERS.contains(&original.as_str()) || variant(&original).as_deref() == Some(path) {
        return Some(app.config.static_dir.join(path.strip_prefix("/static/")?));
    }
    None
}

const MAX_SOCIAL_COVER_BYTES: usize = 5_000_000;

fn is_valid_jpeg(bytes: &[u8]) -> bool {
    (1..=MAX_SOCIAL_COVER_BYTES).contains(&bytes.len()) && bytes.starts_with(&[0xFF, 0xD8, 0xFF])
}

/// Fetches a canonical social preview JPEG from synced S3 targets when the local
/// media disk does not retain a copy (e.g. S3-only storage mode) and caches it
/// atomically under `media_dir` for both RSS enclosure sizing and VK uploads.
async fn hydrate_media_cover_from_s3(app: &AppState, candidate: &str, dest: &std::path::Path) -> Option<Vec<u8>> {
    if media::social_preview_location(candidate).is_none() {
        return None;
    }
    let rel = candidate.strip_prefix("/media/")?;
    let targets = storage_hub::synced_media_targets(app, rel).await;
    for (target, object_key) in targets {
        if let Ok((bytes, _)) = storage_hub::s3_get_bytes(&target, &object_key).await
            && is_valid_jpeg(&bytes)
        {
            if let Some(parent) = dest.parent() {
                let _ = tokio::fs::create_dir_all(parent).await;
            }
            let tmp = dest.with_extension(format!("tmp-{}", uuid::Uuid::now_v7().simple()));
            if tokio::fs::write(&tmp, &bytes).await.is_ok() {
                let _ = tokio::fs::rename(&tmp, dest).await;
            }
            return Some(bytes);
        }
    }
    None
}

pub(super) async fn resolve(app: &AppState, raw: &str, title: &str) -> Option<(String, u64)> {
    let origin = app.config.primary_origin.as_str().trim_end_matches('/');
    for candidate in [path(raw, origin, title), path("", origin, title)] {
        if let Some(f) = file(app, &candidate) {
            if let Ok(meta) = tokio::fs::metadata(&f).await
                && meta.is_file()
                && (1..=MAX_SOCIAL_COVER_BYTES as u64).contains(&meta.len())
            {
                return Some((format!("{origin}{candidate}"), meta.len()));
            }
            if let Some(bytes) = hydrate_media_cover_from_s3(app, &candidate, &f).await {
                return Some((format!("{origin}{candidate}"), bytes.len() as u64));
            }
        }
    }
    None
}

fn upload_host(url: &str) -> bool {
    Url::parse(url).is_ok_and(|u| {
        u.scheme() == "https"
            && u.port().is_none()
            && u.username().is_empty()
            && u.password().is_none()
            && u.host_str().is_some_and(|h| {
                [
                    "vk.ru",
                    "vk.com",
                    "vkuserphoto.ru",
                    "userapi.com",
                    "vk-cdn.net",
                ]
                .iter()
                .any(|d| h.ends_with(&format!(".{d}")))
            })
    })
}

fn invalid() -> Failure {
    Failure::Rejected("VK не принял изображение. Проверьте права «Фотографии» и «Стена».".into())
}

async fn read(request: RequestBuilder) -> Result<Value, Failure> {
    let mut res = request.send().await.map_err(|_| Failure::Retry(60))?;
    if res.status().is_server_error() || res.status().as_u16() == 429 {
        return Err(Failure::Retry(60));
    }
    if !res.status().is_success() {
        return Err(invalid());
    }
    let mut buf = Vec::new();
    while let Some(c) = res.chunk().await.map_err(|_| Failure::Retry(60))? {
        if buf.len() + c.len() > 262144 {
            return Err(invalid());
        }
        buf.extend_from_slice(&c);
    }
    let json: Value = serde_json::from_slice(&buf).map_err(|_| invalid())?;
    if let Some(code) = json["error"]["error_code"].as_i64() {
        return Err(if matches!(code, 1 | 6 | 10) {
            Failure::Retry(60)
        } else {
            Failure::Rejected(format!("VK Фото, код {code}. Проверьте права приложения."))
        });
    }
    Ok(json)
}

// VK sometimes responds with HTTP 200, a server and hash, but an empty photo.
// No wall post has been attempted at this point. Let the bounded queue retry.
fn uploaded_photo(uploaded: &Value) -> Result<&str, Failure> {
    match uploaded["photo"].as_str().map(str::trim) {
        Some("" | "[]") => Err(Failure::Retry(60)),
        Some(photo) => Ok(photo),
        None => Err(invalid()),
    }
}

pub(super) async fn vk_photo(
    app: &AppState,
    client: &Client,
    token: &str,
    group: &str,
    url: &str,
) -> Result<String, Failure> {
    let origin = app.config.primary_origin.as_str().trim_end_matches('/');
    let rel_path = url.strip_prefix(origin).ok_or_else(invalid)?;
    let disk_path = file(app, rel_path).ok_or_else(invalid)?;
    let bytes = match tokio::fs::read(&disk_path).await {
        Ok(b) => b,
        Err(_) => hydrate_media_cover_from_s3(app, rel_path, &disk_path)
            .await
            .ok_or(Failure::Retry(60))?,
    };
    if !is_valid_jpeg(&bytes) {
        return Err(invalid());
    }
    let auth = [
        ("access_token", token),
        ("v", VK_API_VERSION),
        ("group_id", group),
    ];
    let server = read(
        client
            .post(format!("{VK_API}/photos.getWallUploadServer"))
            .form(&auth),
    )
    .await?;
    let upload = server["response"]["upload_url"]
        .as_str()
        .filter(|s| upload_host(s))
        .ok_or_else(invalid)?;
    let photo = multipart::Part::bytes(bytes)
        .file_name("cover.jpg")
        .mime_str("image/jpeg")
        .map_err(|_| invalid())?;
    let uploaded = read(
        client
            .post(upload)
            .multipart(multipart::Form::new().part("photo", photo)),
    )
    .await?;
    let mut save = auth.to_vec();
    let server_id = uploaded["server"]
        .as_i64()
        .or_else(|| uploaded["server"].as_str()?.parse().ok())
        .ok_or_else(invalid)?
        .to_string();
    save.push(("server", &server_id));
    save.push(("photo", uploaded_photo(&uploaded)?));
    save.push((
        "hash",
        uploaded["hash"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(invalid)?,
    ));
    let saved = read(
        client
            .post(format!("{VK_API}/photos.saveWallPhoto"))
            .form(&save),
    )
    .await?;
    let item = &saved["response"][0];
    let owner = item["owner_id"]
        .as_i64()
        .filter(|v| *v != 0)
        .ok_or_else(invalid)?;
    let id = item["id"].as_i64().filter(|v| *v > 0).ok_or_else(invalid)?;
    Ok(format!("photo{owner}_{id}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn upload_acknowledgement() {
        use serde_json::json;
        for value in ["", " ", "[]"] {
            let response = json!({"photo":value,"server":123,"hash":"test"});
            assert_eq!(uploaded_photo(&response), Err(Failure::Retry(60)));
        }
        assert_eq!(uploaded_photo(&json!({"photo":"data"})), Ok("data"));
        assert!(matches!(
            uploaded_photo(&json!({})),
            Err(Failure::Rejected(_))
        ));
        assert_eq!(Failure::Retry(60).disposition(4).0, "failed");
    }

    #[test]
    fn restrict_sources() {
        for raw in [
            "https://example.net/photo.jpg",
            "/static/products/../../file.avif",
            "/media/private/chat.avif",
            "//localhost/a",
        ] {
            assert_eq!(
                path(raw, "https://example.org", "Поиск"),
                "/static/editorial/find-social.jpg"
            );
        }
        assert_eq!(
            path(
                "https://example.org/static/products/shop.avif",
                "https://example.org",
                ""
            ),
            "/static/products/shop-social.jpg"
        );
        assert!(upload_host("https://pu.vk.ru/u"));
        for url in [
            "https://vk.ru.fake.test",
            "http://pu.vk.ru",
            "https://user@pu.vk.ru",
            "https://127.0.0.1",
        ] {
            assert!(!upload_host(url))
        }
    }
}
