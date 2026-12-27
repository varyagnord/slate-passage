use std::collections::{HashMap, HashSet};

use axum::extract::{FromRequest, Request};
use serde::Serialize;

use super::*;
use crate::services::{media, video_embed::parse_video_embed};

pub(crate) const MAX_GALLERY_IMAGES: usize = 12;
pub(crate) const MAX_GALLERY_VIDEOS: usize = 12;
pub(crate) const MAX_ALT_CHARS: usize = 160;
pub(crate) const MAX_VIDEO_URL_BYTES: usize = 600;
const MAX_UPLOAD_RATE_COUNT: i32 = 60;
const MAX_UPLOAD_RATE_WINDOW_SECS: i32 = 300;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct GalleryImageItem {
    pub id: Option<Uuid>,
    pub url: String,
    pub alt: String,
    pub crop: Option<[u16; 4]>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct GalleryVideoItem {
    pub source_url: String,
    pub title: String,
    pub in_gallery: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GalleryParts {
    pub images: Vec<GalleryImageItem>,
    pub card_cover: Option<String>,
    pub videos: Vec<GalleryVideoItem>,
    pub featured_video: Option<String>,
    pub other: Vec<Value>,
}

#[derive(Debug, Clone, Serialize)]
struct GalleryImageView {
    id: Option<Uuid>,
    url: String,
    alt: String,
    position: usize,
    is_cover: bool,
    crop: Option<[u16; 4]>,
}

#[derive(Debug, Clone, Serialize)]
struct GalleryVideoView {
    source_url: String,
    title: String,
    in_gallery: bool,
    is_featured: bool,
}

pub(crate) fn extract_gallery_parts(raw: &Value) -> GalleryParts {
    let mut parts = GalleryParts {
        images: Vec::new(),
        card_cover: None,
        videos: Vec::new(),
        featured_video: None,
        other: Vec::new(),
    };
    let Some(entries) = raw.as_array() else {
        return parts;
    };
    for entry in entries {
        match entry.get("type").and_then(Value::as_str) {
            Some("image") => {
                if let Some(url) = entry.get("url").and_then(Value::as_str) {
                    let alt = entry
                        .get("alt")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let crop = parse_crop_value(entry.get("crop"));
                    let id = media::image_location(url).map(|(id, _)| id);
                    parts.images.push(GalleryImageItem {
                        id,
                        url: url.to_owned(),
                        alt,
                        crop,
                    });
                }
            }
            Some("card_cover") => {
                if parts.card_cover.is_none()
                    && let Some(url) = entry.get("url").and_then(Value::as_str)
                    && !url.is_empty()
                {
                    parts.card_cover = Some(url.to_owned());
                }
            }
            Some("embed") => {
                if let Some(source_url) = entry.get("source_url").and_then(Value::as_str) {
                    let title = entry
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let in_gallery = entry
                        .get("in_gallery")
                        .and_then(Value::as_bool)
                        .unwrap_or(true);
                    parts.videos.push(GalleryVideoItem {
                        source_url: source_url.to_owned(),
                        title,
                        in_gallery,
                    });
                }
            }
            Some("featured_video") => {
                if parts.featured_video.is_none()
                    && let Some(url) = entry.get("url").and_then(Value::as_str)
                    && !url.is_empty()
                {
                    parts.featured_video = Some(url.to_owned());
                }
            }
            _ => parts.other.push(entry.clone()),
        }
    }
    parts
}

pub(crate) fn rebuild_gallery_json(parts: &GalleryParts) -> Value {
    let mut out: Vec<Value> = parts.other.clone();
    for video in &parts.videos {
        out.push(json!({
            "type": "embed",
            "source_url": video.source_url,
            "title": video.title.trim(),
            "in_gallery": video.in_gallery,
        }));
    }
    if let Some(featured) = parts.featured_video.as_deref().filter(|s| !s.is_empty()) {
        out.push(json!({
            "type": "featured_video",
            "url": featured,
        }));
    }
    if let Some(cover) = parts.card_cover.as_deref().filter(|s| !s.is_empty()) {
        out.push(json!({
            "type": "card_cover",
            "url": cover,
        }));
    }
    for img in &parts.images {
        let mut obj = json!({
            "type": "image",
            "url": img.url,
            "alt": img.alt.trim(),
        });
        if let Some([x, y, w, h]) = img.crop {
            obj["crop"] = json!([x, y, w, h]);
        }
        out.push(obj);
    }
    Value::Array(out)
}

fn parse_crop_value(val: Option<&Value>) -> Option<[u16; 4]> {
    let arr = val?.as_array()?;
    if arr.len() != 4 {
        return None;
    }
    let mut out = [0u16; 4];
    for (i, item) in arr.iter().enumerate() {
        let n = item.as_u64()?;
        out[i] = u16::try_from(n).ok()?;
    }
    validate_crop(out).then_some(out)
}

pub(crate) fn validate_crop([x, y, w, h]: [u16; 4]) -> bool {
    w > 0 && h > 0 && u32::from(x) + u32::from(w) <= 100 && u32::from(y) + u32::from(h) <= 100
}

pub(crate) fn validate_alt(raw: &str) -> std::result::Result<String, &'static str> {
    let trimmed = raw.trim();
    if trimmed.chars().count() > MAX_ALT_CHARS
        || trimmed.chars().any(|c| c.is_control() && c != '\t')
    {
        return Err("invalid_alt");
    }
    Ok(trimmed.to_owned())
}

fn build_gallery_payload(
    module_id: Uuid,
    revision: i64,
    parts: &GalleryParts,
    fallback_cover: &str,
) -> Value {
    let effective_cover = parts
        .card_cover
        .as_deref()
        .filter(|s| !s.is_empty())
        .or_else(|| parts.images.first().map(|i| i.url.as_str()))
        .or_else(|| (!fallback_cover.is_empty()).then_some(fallback_cover))
        .unwrap_or("");
    let images: Vec<GalleryImageView> = parts
        .images
        .iter()
        .enumerate()
        .map(|(position, img)| GalleryImageView {
            id: img.id,
            url: img.url.clone(),
            alt: img.alt.clone(),
            position,
            is_cover: parts.card_cover.as_deref() == Some(img.url.as_str())
                || (parts.card_cover.is_none() && position == 0),
            crop: img.crop,
        })
        .collect();
    let videos: Vec<GalleryVideoView> = parts
        .videos
        .iter()
        .map(|v| GalleryVideoView {
            source_url: v.source_url.clone(),
            title: v.title.clone(),
            in_gallery: v.in_gallery,
            is_featured: parts.featured_video.as_deref() == Some(v.source_url.as_str()),
        })
        .collect();
    json!({
        "module_id": module_id,
        "revision": revision,
        "images": images,
        "images_count": parts.images.len(),
        "card_cover": parts.card_cover.as_deref().unwrap_or(""),
        "effective_cover": effective_cover,
        "videos": videos,
        "featured_video": parts.featured_video.as_deref().unwrap_or(""),
        "limits": {
            "max_images": MAX_GALLERY_IMAGES,
            "max_videos": MAX_GALLERY_VIDEOS,
            "max_alt_chars": MAX_ALT_CHARS,
            "max_image_bytes": media::MAX_INPUT,
        }
    })
}

async fn load_gallery_row(
    tx: &mut DbTx<'_>,
    token: &Token,
    lock: bool,
) -> Result<(Value, String, i64)> {
    let base = "SELECT gallery_media, coalesce(cover_url, ''), edit_revision \
                FROM modules WHERE id=$1 AND seller_id=$2";
    let sql = if lock {
        format!("{base} FOR UPDATE")
    } else {
        base.to_owned()
    };
    sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(token.module_id)
        .bind(token.seller_id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ApiError(StatusCode::NOT_FOUND, "not_found"))
}

async fn save_gallery_row(
    tx: &mut DbTx<'_>,
    token: &Token,
    parts: &GalleryParts,
) -> Result<i64> {
    let encoded = rebuild_gallery_json(parts);
    let rev: i64 = sqlx::query_scalar(
        "UPDATE modules SET gallery_media=$2, updated_at=now() \
         WHERE id=$1 AND seller_id=$3 RETURNING edit_revision",
    )
    .bind(token.module_id)
    .bind(encoded)
    .bind(token.seller_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ApiError(StatusCode::NOT_FOUND, "not_found"))?;
    Ok(rev)
}

async fn ensure_media_url_owned(
    tx: &mut DbTx<'_>,
    seller_id: Uuid,
    existing_urls: &HashSet<&str>,
    url: &str,
) -> Result<()> {
    if existing_urls.contains(url) {
        return Ok(());
    }
    let Some((image_id, ext)) = media::image_location(url) else {
        return Err(ApiError(StatusCode::UNPROCESSABLE_ENTITY, "invalid_media_url"));
    };
    let owned: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM media_images WHERE id=$1 AND extension=$2 AND uploaded_by=$3)",
    )
    .bind(image_id)
    .bind(ext)
    .bind(seller_id)
    .fetch_one(&mut **tx)
    .await?;
    if !owned {
        return Err(ApiError(StatusCode::UNPROCESSABLE_ENTITY, "media_not_owned"));
    }
    Ok(())
}

async fn resolve_media_id_url(
    tx: &mut DbTx<'_>,
    seller_id: Uuid,
    parts: &GalleryParts,
    media_id: Uuid,
) -> Result<String> {
    if let Some(img) = parts.images.iter().find(|i| i.id == Some(media_id)) {
        return Ok(img.url.clone());
    }
    let ext: Option<String> = sqlx::query_scalar(
        "SELECT extension FROM media_images WHERE id=$1 AND uploaded_by=$2",
    )
    .bind(media_id)
    .bind(seller_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(ext) = ext else {
        return Err(ApiError(StatusCode::UNPROCESSABLE_ENTITY, "media_not_owned"));
    };
    Ok(format!("/media/images/{media_id}.{ext}"))
}

fn parse_bool_flag(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

fn parse_crop_str(raw: &str) -> std::result::Result<Option<[u16; 4]>, ApiError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let crop: [u16; 4] = serde_json::from_str(trimmed)
        .map_err(|_| ApiError(StatusCode::UNPROCESSABLE_ENTITY, "invalid_crop"))?;
    if !validate_crop(crop) {
        return Err(ApiError(StatusCode::UNPROCESSABLE_ENTITY, "invalid_crop"));
    }
    Ok(Some(crop))
}

struct UploadPayload {
    bytes: Bytes,
    alt: String,
    position: Option<usize>,
    set_as_cover: bool,
    photo: bool,
    crop: Option<[u16; 4]>,
}

async fn extract_upload_payload(state: &AppState, req: Request) -> Result<UploadPayload> {
    let content_type = req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();

    if content_type.starts_with("multipart/form-data") {
        let mut multipart = Multipart::from_request(req, state)
            .await
            .map_err(|_| ApiError(StatusCode::BAD_REQUEST, "invalid_multipart"))?;
        let mut file_bytes: Option<Bytes> = None;
        let mut alt = String::new();
        let mut position: Option<usize> = None;
        let mut set_as_cover = false;
        let mut photo = false;
        let mut crop: Option<[u16; 4]> = None;

        while let Some(field) = multipart
            .next_field()
            .await
            .map_err(|_| ApiError(StatusCode::BAD_REQUEST, "invalid_multipart"))?
        {
            match field.name().unwrap_or("") {
                "file" | "image" => {
                    let data = field
                        .bytes()
                        .await
                        .map_err(|_| ApiError(StatusCode::PAYLOAD_TOO_LARGE, "image_too_large"))?;
                    if data.len() > media::MAX_INPUT {
                        return Err(ApiError(StatusCode::PAYLOAD_TOO_LARGE, "image_too_large"));
                    }
                    file_bytes = Some(data);
                }
                "alt" => {
                    let text = field
                        .text()
                        .await
                        .map_err(|_| ApiError(StatusCode::BAD_REQUEST, "invalid_multipart"))?;
                    alt = validate_alt(&text)
                        .map_err(|e| ApiError(StatusCode::UNPROCESSABLE_ENTITY, e))?;
                }
                "position" => {
                    let text = field
                        .text()
                        .await
                        .map_err(|_| ApiError(StatusCode::BAD_REQUEST, "invalid_multipart"))?;
                    if !text.trim().is_empty() {
                        let pos = text.trim().parse::<usize>().map_err(|_| {
                            ApiError(StatusCode::UNPROCESSABLE_ENTITY, "invalid_position")
                        })?;
                        position = Some(pos);
                    }
                }
                "set_as_cover" => {
                    let text = field
                        .text()
                        .await
                        .map_err(|_| ApiError(StatusCode::BAD_REQUEST, "invalid_multipart"))?;
                    set_as_cover = parse_bool_flag(&text);
                }
                "photo" => {
                    let text = field
                        .text()
                        .await
                        .map_err(|_| ApiError(StatusCode::BAD_REQUEST, "invalid_multipart"))?;
                    photo = parse_bool_flag(&text);
                }
                "crop" => {
                    let text = field
                        .text()
                        .await
                        .map_err(|_| ApiError(StatusCode::BAD_REQUEST, "invalid_multipart"))?;
                    crop = parse_crop_str(&text)?;
                }
                _ => {}
            }
        }
        let bytes = file_bytes
            .filter(|b| !b.is_empty())
            .ok_or(ApiError(StatusCode::UNPROCESSABLE_ENTITY, "image_required"))?;
        return Ok(UploadPayload {
            bytes,
            alt,
            position,
            set_as_cover,
            photo,
            crop,
        });
    }

    if content_type.starts_with("image/") {
        let headers = req.headers().clone();
        let bytes = Bytes::from_request(req, state)
            .await
            .map_err(|_| ApiError(StatusCode::PAYLOAD_TOO_LARGE, "image_too_large"))?;
        if bytes.is_empty() {
            return Err(ApiError(StatusCode::UNPROCESSABLE_ENTITY, "image_required"));
        }
        if bytes.len() > media::MAX_INPUT {
            return Err(ApiError(StatusCode::PAYLOAD_TOO_LARGE, "image_too_large"));
        }
        let alt_raw = headers
            .get("x-image-alt")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let alt = validate_alt(alt_raw)
            .map_err(|e| ApiError(StatusCode::UNPROCESSABLE_ENTITY, e))?;
        let position = match headers.get("x-image-position").and_then(|v| v.to_str().ok()) {
            Some(s) if !s.trim().is_empty() => Some(
                s.trim()
                    .parse::<usize>()
                    .map_err(|_| ApiError(StatusCode::UNPROCESSABLE_ENTITY, "invalid_position"))?,
            ),
            _ => None,
        };
        let set_as_cover = headers
            .get("x-set-as-cover")
            .and_then(|v| v.to_str().ok())
            .is_some_and(parse_bool_flag);
        let photo = headers
            .get("x-image-photo")
            .and_then(|v| v.to_str().ok())
            .is_some_and(parse_bool_flag);
        let crop = match headers.get("x-image-crop").and_then(|v| v.to_str().ok()) {
            Some(s) => parse_crop_str(s)?,
            None => None,
        };
        return Ok(UploadPayload {
            bytes,
            alt,
            position,
            set_as_cover,
            photo,
            crop,
        });
    }

    Err(ApiError(
        StatusCode::UNSUPPORTED_MEDIA_TYPE,
        "unsupported_media_type",
    ))
}

pub(crate) fn upsert_gallery_image(
    parts: &mut GalleryParts,
    item: GalleryImageItem,
    position: Option<usize>,
    set_as_cover: bool,
) -> std::result::Result<usize, &'static str> {
    if let Some(existing_idx) = parts.images.iter().position(|i| i.url == item.url) {
        parts.images.remove(existing_idx);
    } else if parts.images.len() >= MAX_GALLERY_IMAGES {
        return Err("gallery_limit_reached");
    }
    let insert_at = match position {
        Some(pos) => pos.min(parts.images.len()),
        None => parts.images.len(),
    };
    let url = item.url.clone();
    parts.images.insert(insert_at, item);
    if set_as_cover {
        parts.card_cover = Some(url);
    }
    Ok(insert_at)
}

pub(crate) fn remove_gallery_image_by_id(
    parts: &mut GalleryParts,
    media_id: Uuid,
) -> Option<(String, bool)> {
    let idx = parts.images.iter().position(|i| i.id == Some(media_id))?;
    let removed = parts.images.remove(idx);
    let mut cover_cleared = false;
    if parts.card_cover.as_deref() == Some(removed.url.as_str()) {
        parts.card_cover = None;
        cover_cleared = true;
    }
    Some((removed.url, cover_cleared))
}

pub(crate) fn patch_gallery_image_by_id(
    parts: &mut GalleryParts,
    media_id: Uuid,
    alt: Option<String>,
    crop: Option<[u16; 4]>,
    clear_crop: bool,
    position: Option<usize>,
    set_as_cover: Option<bool>,
) -> std::result::Result<usize, &'static str> {
    let idx = parts
        .images
        .iter()
        .position(|i| i.id == Some(media_id))
        .ok_or("not_found")?;
    if let Some(new_alt) = alt {
        parts.images[idx].alt = new_alt;
    }
    if clear_crop {
        parts.images[idx].crop = None;
    } else if let Some(new_crop) = crop {
        if !validate_crop(new_crop) {
            return Err("invalid_crop");
        }
        parts.images[idx].crop = Some(new_crop);
    }
    let img_url = parts.images[idx].url.clone();
    if let Some(cover_flag) = set_as_cover {
        if cover_flag {
            parts.card_cover = Some(img_url);
        } else if parts.card_cover.as_deref() == Some(img_url.as_str()) {
            parts.card_cover = None;
        }
    }
    let final_idx = if let Some(target) = position {
        let item = parts.images.remove(idx);
        let bounded = target.min(parts.images.len());
        parts.images.insert(bounded, item);
        bounded
    } else {
        idx
    };
    Ok(final_idx)
}

// ---------------------------------------------------------------------------
// GET /api/v1/seller/modules/{id}/gallery
// ---------------------------------------------------------------------------
pub(crate) async fn get_gallery(
    State(state): State<AppState>,
    Path(module): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Response> {
    let mut tx = state.db.begin().await?;
    let token = authorize(&mut tx, &headers, module).await?;
    let (raw_gallery, fallback_cover, rev) = load_gallery_row(&mut tx, &token, false).await?;
    tx.commit().await?;
    let parts = extract_gallery_parts(&raw_gallery);
    Ok(respond(
        StatusCode::OK,
        build_gallery_payload(module, rev, &parts, &fallback_cover),
    ))
}

// ---------------------------------------------------------------------------
// POST /api/v1/seller/modules/{id}/gallery/images
// ---------------------------------------------------------------------------
pub(crate) async fn upload_image(
    State(state): State<AppState>,
    Path(module): Path<Uuid>,
    req: Request,
) -> Result<Response> {
    let headers = req.headers().clone();
    let key = request_key(&headers)?.to_owned();

    // Step 1: Verify Bearer token and edit scope BEFORE buffering up to 20 MiB body.
    let seller_id = {
        let mut tx = state.db.begin().await?;
        let token = authorize(&mut tx, &headers, module).await?;
        if !token.allow_edit {
            return Err(ApiError(StatusCode::FORBIDDEN, "edit_scope_required"));
        }
        tx.commit().await?;
        token.seller_id
    };

    let payload = extract_upload_payload(&state, req).await?;

    let mut digest = Sha256::new();
    digest.update(Sha256::digest(&payload.bytes));
    digest.update(
        json!([
            payload.alt,
            payload.position,
            payload.set_as_cover,
            payload.photo,
            payload.crop
        ])
        .to_string(),
    );
    let hash = digest.finalize();

    // Step 2: Check idempotency replay BEFORE If-Match, then pre-check revision and upload quota.
    {
        let mut tx = state.db.begin().await?;
        let token = authorize(&mut tx, &headers, module).await?;
        if !token.allow_edit {
            return Err(ApiError(StatusCode::FORBIDDEN, "edit_scope_required"));
        }
        if let Some(previous) = replay(&mut tx, &token, "gallery:upload", &key, &hash).await? {
            tx.commit().await?;
            return Ok(respond(StatusCode::CREATED, previous));
        }
        let (_, _, rev) = load_gallery_row(&mut tx, &token, false).await?;
        revision(&headers, rev)?;
        if !auth::permit(
            &mut *tx,
            "seller-api-gallery-images",
            &token.seller_id.to_string(),
            MAX_UPLOAD_RATE_COUNT,
            MAX_UPLOAD_RATE_WINDOW_SECS,
        )
        .await?
        {
            return Err(ApiError(StatusCode::TOO_MANY_REQUESTS, "rate_limit"));
        }
        tx.commit().await?;
    }

    // Step 2: Convert & store media outside DB row locks.
    let stored = media::import(&state, Some(seller_id), &payload.bytes, payload.photo)
        .await
        .map_err(|_| ApiError(StatusCode::UNPROCESSABLE_ENTITY, "invalid_image"))?;

    // Step 3: Atomic locked update of gallery_media + idempotency record.
    let mut tx = state.db.begin().await?;
    let token = authorize(&mut tx, &headers, module).await?;
    if !token.allow_edit {
        return Err(ApiError(StatusCode::FORBIDDEN, "edit_scope_required"));
    }
    if let Some(previous) = replay(&mut tx, &token, "gallery:upload", &key, &hash).await? {
        tx.commit().await?;
        return Ok(respond(StatusCode::CREATED, previous));
    }
    let (raw_gallery, fallback_cover, rev) = load_gallery_row(&mut tx, &token, true).await?;
    revision(&headers, rev)?;
    let mut parts = extract_gallery_parts(&raw_gallery);
    let item = GalleryImageItem {
        id: Some(stored.id),
        url: stored.url.clone(),
        alt: payload.alt,
        crop: payload.crop,
    };
    let pos = upsert_gallery_image(&mut parts, item, payload.position, payload.set_as_cover)
        .map_err(|code| ApiError(StatusCode::UNPROCESSABLE_ENTITY, code))?;
    let next_rev = save_gallery_row(&mut tx, &token, &parts).await?;
    let gallery_payload = build_gallery_payload(module, next_rev, &parts, &fallback_cover);
    let response = json!({
        "revision": next_rev,
        "image": {
            "id": stored.id,
            "url": stored.url,
            "alt": parts.images[pos].alt,
            "position": pos,
            "is_cover": parts.card_cover.as_deref() == Some(stored.url.as_str())
                || (parts.card_cover.is_none() && pos == 0),
            "crop": parts.images[pos].crop,
            "width": stored.width,
            "height": stored.height,
            "frames": stored.frames,
            "bytes": stored.bytes,
        },
        "gallery": gallery_payload,
    });
    save_result(&mut tx, &token, "gallery:upload", &key, &hash, &response).await?;
    tx.commit().await?;
    state.cache.bump_catalog();
    Ok(respond(StatusCode::CREATED, response))
}

// ---------------------------------------------------------------------------
// PATCH /api/v1/seller/modules/{id}/gallery/images/{media_id}
// ---------------------------------------------------------------------------
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PatchGalleryImageBody {
    alt: Option<String>,
    crop: Option<[u16; 4]>,
    clear_crop: Option<bool>,
    position: Option<usize>,
    set_as_cover: Option<bool>,
}

pub(crate) async fn patch_image(
    State(state): State<AppState>,
    Path((module, media_id)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<Response> {
    let mut tx = state.db.begin().await?;
    let token = authorize(&mut tx, &headers, module).await?;
    if !token.allow_edit {
        return Err(ApiError(StatusCode::FORBIDDEN, "edit_scope_required"));
    }
    let key = request_key(&headers)?;
    let operation = format!("gallery:patch:{media_id}");
    let hash = Sha256::digest(&bytes);
    if let Some(previous) = replay(&mut tx, &token, &operation, key, &hash).await? {
        tx.commit().await?;
        return Ok(respond(StatusCode::OK, previous));
    }
    let (raw_gallery, fallback_cover, rev) = load_gallery_row(&mut tx, &token, true).await?;
    revision(&headers, rev)?;
    let body: PatchGalleryImageBody = decode(&bytes)?;
    if body.alt.is_none()
        && body.crop.is_none()
        && !body.clear_crop.unwrap_or(false)
        && body.position.is_none()
        && body.set_as_cover.is_none()
    {
        return Err(ApiError(StatusCode::UNPROCESSABLE_ENTITY, "invalid_fields"));
    }
    let alt = match body.alt {
        Some(raw) => Some(
            validate_alt(&raw).map_err(|e| ApiError(StatusCode::UNPROCESSABLE_ENTITY, e))?,
        ),
        None => None,
    };
    let mut parts = extract_gallery_parts(&raw_gallery);
    let pos = patch_gallery_image_by_id(
        &mut parts,
        media_id,
        alt,
        body.crop,
        body.clear_crop.unwrap_or(false),
        body.position,
        body.set_as_cover,
    )
    .map_err(|code| match code {
        "not_found" => ApiError(StatusCode::NOT_FOUND, "not_found"),
        other => ApiError(StatusCode::UNPROCESSABLE_ENTITY, other),
    })?;
    let next_rev = save_gallery_row(&mut tx, &token, &parts).await?;
    let gallery_payload = build_gallery_payload(module, next_rev, &parts, &fallback_cover);
    let updated = &parts.images[pos];
    let response = json!({
        "revision": next_rev,
        "image": {
            "id": updated.id,
            "url": updated.url,
            "alt": updated.alt,
            "position": pos,
            "is_cover": parts.card_cover.as_deref() == Some(updated.url.as_str())
                || (parts.card_cover.is_none() && pos == 0),
            "crop": updated.crop,
        },
        "gallery": gallery_payload,
    });
    save_result(&mut tx, &token, &operation, key, &hash, &response).await?;
    tx.commit().await?;
    state.cache.bump_catalog();
    Ok(respond(StatusCode::OK, response))
}

// ---------------------------------------------------------------------------
// DELETE /api/v1/seller/modules/{id}/gallery/images/{media_id}
// ---------------------------------------------------------------------------
pub(crate) async fn delete_image(
    State(state): State<AppState>,
    Path((module, media_id)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
) -> Result<Response> {
    let mut tx = state.db.begin().await?;
    let token = authorize(&mut tx, &headers, module).await?;
    if !token.allow_edit {
        return Err(ApiError(StatusCode::FORBIDDEN, "edit_scope_required"));
    }
    let key = request_key(&headers)?;
    let operation = format!("gallery:delete:{media_id}");
    let hash = Sha256::digest(media_id.as_bytes());
    if let Some(previous) = replay(&mut tx, &token, &operation, key, &hash).await? {
        tx.commit().await?;
        return Ok(respond(StatusCode::OK, previous));
    }
    let (raw_gallery, fallback_cover, rev) = load_gallery_row(&mut tx, &token, true).await?;
    revision(&headers, rev)?;
    let mut parts = extract_gallery_parts(&raw_gallery);
    let (deleted_url, cover_cleared) = remove_gallery_image_by_id(&mut parts, media_id)
        .ok_or(ApiError(StatusCode::NOT_FOUND, "not_found"))?;
    let next_rev = save_gallery_row(&mut tx, &token, &parts).await?;
    let gallery_payload = build_gallery_payload(module, next_rev, &parts, &fallback_cover);
    let response = json!({
        "revision": next_rev,
        "deleted_id": media_id,
        "deleted_url": deleted_url,
        "cover_cleared": cover_cleared,
        "gallery": gallery_payload,
    });
    save_result(&mut tx, &token, &operation, key, &hash, &response).await?;
    tx.commit().await?;
    state.cache.bump_catalog();
    Ok(respond(StatusCode::OK, response))
}

// ---------------------------------------------------------------------------
// PUT /api/v1/seller/modules/{id}/gallery
// ---------------------------------------------------------------------------
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PutGalleryImageInput {
    id: Option<Uuid>,
    url: Option<String>,
    alt: Option<String>,
    crop: Option<[u16; 4]>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PutGalleryVideoInput {
    url: String,
    title: Option<String>,
    in_gallery: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PutGalleryBody {
    images: Option<Vec<PutGalleryImageInput>>,
    card_cover: Option<String>,
    videos: Option<Vec<PutGalleryVideoInput>>,
    featured_video: Option<String>,
}

pub(crate) async fn put_gallery(
    State(state): State<AppState>,
    Path(module): Path<Uuid>,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<Response> {
    let mut tx = state.db.begin().await?;
    let token = authorize(&mut tx, &headers, module).await?;
    if !token.allow_edit {
        return Err(ApiError(StatusCode::FORBIDDEN, "edit_scope_required"));
    }
    let key = request_key(&headers)?;
    let hash = Sha256::digest(&bytes);
    if let Some(previous) = replay(&mut tx, &token, "gallery:put", key, &hash).await? {
        tx.commit().await?;
        return Ok(respond(StatusCode::OK, previous));
    }
    let (raw_gallery, fallback_cover, rev) = load_gallery_row(&mut tx, &token, true).await?;
    revision(&headers, rev)?;
    let body: PutGalleryBody = decode(&bytes)?;
    if body.images.is_none()
        && body.card_cover.is_none()
        && body.videos.is_none()
        && body.featured_video.is_none()
    {
        return Err(ApiError(StatusCode::UNPROCESSABLE_ENTITY, "invalid_fields"));
    }

    let old_parts = extract_gallery_parts(&raw_gallery);
    let existing_urls: HashSet<&str> = old_parts
        .images
        .iter()
        .map(|i| i.url.as_str())
        .chain(old_parts.card_cover.as_deref())
        .collect();
    let mut parts = old_parts.clone();

    if let Some(img_inputs) = body.images {
        if img_inputs.len() > MAX_GALLERY_IMAGES {
            return Err(ApiError(
                StatusCode::UNPROCESSABLE_ENTITY,
                "gallery_limit_reached",
            ));
        }
        let mut seen_urls: HashSet<String> = HashSet::new();
        let mut next_images = Vec::with_capacity(img_inputs.len());
        for entry in img_inputs {
            let resolved_url = match (entry.url.as_deref().map(str::trim), entry.id) {
                (Some(u), _) if !u.is_empty() => {
                    ensure_media_url_owned(&mut tx, token.seller_id, &existing_urls, u).await?;
                    u.to_owned()
                }
                (_, Some(media_id)) => {
                    resolve_media_id_url(&mut tx, token.seller_id, &old_parts, media_id).await?
                }
                _ => {
                    return Err(ApiError(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "invalid_media_url",
                    ));
                }
            };
            if !seen_urls.insert(resolved_url.clone()) {
                return Err(ApiError(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "duplicate_image",
                ));
            }
            let alt = match entry.alt {
                Some(raw) => validate_alt(&raw)
                    .map_err(|e| ApiError(StatusCode::UNPROCESSABLE_ENTITY, e))?,
                None => old_parts
                    .images
                    .iter()
                    .find(|i| i.url == resolved_url)
                    .map(|i| i.alt.clone())
                    .unwrap_or_default(),
            };
            let crop = match entry.crop {
                Some(c) => {
                    if !validate_crop(c) {
                        return Err(ApiError(StatusCode::UNPROCESSABLE_ENTITY, "invalid_crop"));
                    }
                    Some(c)
                }
                None => None,
            };
            let id = media::image_location(&resolved_url).map(|(id, _)| id);
            next_images.push(GalleryImageItem {
                id,
                url: resolved_url,
                alt,
                crop,
            });
        }
        parts.images = next_images;
    }

    if let Some(cover_raw) = body.card_cover {
        let trimmed = cover_raw.trim();
        if trimmed.is_empty() {
            parts.card_cover = None;
        } else {
            ensure_media_url_owned(&mut tx, token.seller_id, &existing_urls, trimmed).await?;
            parts.card_cover = Some(trimmed.to_owned());
        }
    }

    if let Some(video_inputs) = body.videos {
        if video_inputs.len() > MAX_GALLERY_VIDEOS {
            return Err(ApiError(
                StatusCode::UNPROCESSABLE_ENTITY,
                "video_limit_reached",
            ));
        }
        let mut seen_embeds: HashSet<String> = HashSet::new();
        let mut next_videos = Vec::with_capacity(video_inputs.len());
        for v in video_inputs {
            let trimmed_url = v.url.trim();
            if trimmed_url.len() > MAX_VIDEO_URL_BYTES {
                return Err(ApiError(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "invalid_video_url",
                ));
            }
            let parsed = parse_video_embed(trimmed_url)
                .ok_or(ApiError(StatusCode::UNPROCESSABLE_ENTITY, "invalid_video_url"))?;
            let title = validate_alt(v.title.as_deref().unwrap_or(""))
                .map_err(|_| ApiError(StatusCode::UNPROCESSABLE_ENTITY, "invalid_fields"))?;
            if !seen_embeds.insert(parsed.embed_url) {
                return Err(ApiError(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "duplicate_video",
                ));
            }
            next_videos.push(GalleryVideoItem {
                source_url: parsed.original_url,
                title,
                in_gallery: v.in_gallery.unwrap_or(true),
            });
        }
        parts.videos = next_videos;
    }

    if let Some(featured_raw) = body.featured_video {
        let trimmed = featured_raw.trim();
        if trimmed.is_empty() {
            parts.featured_video = None;
        } else {
            if trimmed.len() > MAX_VIDEO_URL_BYTES {
                return Err(ApiError(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "invalid_video_url",
                ));
            }
            let parsed = parse_video_embed(trimmed)
                .ok_or(ApiError(StatusCode::UNPROCESSABLE_ENTITY, "invalid_video_url"))?;
            parts.featured_video = Some(parsed.original_url);
        }
    }

    let next_rev = save_gallery_row(&mut tx, &token, &parts).await?;
    let response = build_gallery_payload(module, next_rev, &parts, &fallback_cover);
    save_result(&mut tx, &token, "gallery:put", key, &hash, &response).await?;
    tx.commit().await?;
    state.cache.bump_catalog();
    Ok(respond(StatusCode::OK, response))
}

// ---------------------------------------------------------------------------
// PUT & DELETE /api/v1/seller/modules/{id}/gallery/cover
// ---------------------------------------------------------------------------
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PutCoverBody {
    url: Option<String>,
    media_id: Option<Uuid>,
}

pub(crate) async fn put_cover(
    State(state): State<AppState>,
    Path(module): Path<Uuid>,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<Response> {
    let mut tx = state.db.begin().await?;
    let token = authorize(&mut tx, &headers, module).await?;
    if !token.allow_edit {
        return Err(ApiError(StatusCode::FORBIDDEN, "edit_scope_required"));
    }
    let key = request_key(&headers)?;
    let hash = Sha256::digest(&bytes);
    if let Some(previous) = replay(&mut tx, &token, "gallery:cover:put", key, &hash).await? {
        tx.commit().await?;
        return Ok(respond(StatusCode::OK, previous));
    }
    let (raw_gallery, fallback_cover, rev) = load_gallery_row(&mut tx, &token, true).await?;
    revision(&headers, rev)?;
    let body: PutCoverBody = decode(&bytes)?;
    let mut parts = extract_gallery_parts(&raw_gallery);
    let existing_urls: HashSet<&str> = parts
        .images
        .iter()
        .map(|i| i.url.as_str())
        .chain(parts.card_cover.as_deref())
        .collect();
    let cover_url = match (body.url.as_deref().map(str::trim), body.media_id) {
        (Some(u), _) if !u.is_empty() => {
            ensure_media_url_owned(&mut tx, token.seller_id, &existing_urls, u).await?;
            u.to_owned()
        }
        (_, Some(media_id)) => {
            resolve_media_id_url(&mut tx, token.seller_id, &parts, media_id).await?
        }
        _ => return Err(ApiError(StatusCode::UNPROCESSABLE_ENTITY, "invalid_media_url")),
    };
    parts.card_cover = Some(cover_url);
    let next_rev = save_gallery_row(&mut tx, &token, &parts).await?;
    let response = build_gallery_payload(module, next_rev, &parts, &fallback_cover);
    save_result(&mut tx, &token, "gallery:cover:put", key, &hash, &response).await?;
    tx.commit().await?;
    state.cache.bump_catalog();
    Ok(respond(StatusCode::OK, response))
}

pub(crate) async fn delete_cover(
    State(state): State<AppState>,
    Path(module): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Response> {
    let mut tx = state.db.begin().await?;
    let token = authorize(&mut tx, &headers, module).await?;
    if !token.allow_edit {
        return Err(ApiError(StatusCode::FORBIDDEN, "edit_scope_required"));
    }
    let key = request_key(&headers)?;
    let hash = Sha256::digest(b"clear-cover");
    if let Some(previous) = replay(&mut tx, &token, "gallery:cover:delete", key, &hash).await? {
        tx.commit().await?;
        return Ok(respond(StatusCode::OK, previous));
    }
    let (raw_gallery, fallback_cover, rev) = load_gallery_row(&mut tx, &token, true).await?;
    revision(&headers, rev)?;
    let mut parts = extract_gallery_parts(&raw_gallery);
    parts.card_cover = None;
    let next_rev = save_gallery_row(&mut tx, &token, &parts).await?;
    let response = build_gallery_payload(module, next_rev, &parts, &fallback_cover);
    save_result(&mut tx, &token, "gallery:cover:delete", key, &hash, &response).await?;
    tx.commit().await?;
    state.cache.bump_catalog();
    Ok(respond(StatusCode::OK, response))
}

// ---------------------------------------------------------------------------
// GET /api/v1/seller/modules/{id}/releases
// ---------------------------------------------------------------------------
#[derive(sqlx::FromRow)]
struct ReleaseRow {
    id: Uuid,
    version: String,
    release_status: String,
    release_kind: String,
    changelog_md: String,
    security_scan_status: String,
    ocmod_check_status: String,
    file_size_bytes: i64,
    sha256_hex: String,
    created_at: String,
}

#[derive(sqlx::FromRow)]
struct ReleaseFileRow {
    id: Uuid,
    release_id: Uuid,
    label: String,
    filename: String,
    file_size_bytes: i64,
    sha256_hex: String,
}

pub(crate) async fn list_releases(
    State(state): State<AppState>,
    Path(module): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Response> {
    let mut tx = state.db.begin().await?;
    let token = authorize(&mut tx, &headers, module).await?;
    let (current_version, rev): (String, i64) = sqlx::query_as(
        "SELECT current_version, edit_revision FROM modules WHERE id=$1 AND seller_id=$2",
    )
    .bind(token.module_id)
    .bind(token.seller_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError(StatusCode::NOT_FOUND, "not_found"))?;

    let rows: Vec<ReleaseRow> = sqlx::query_as(
        "SELECT id, version, release_status, release_kind, changelog_md, \
                security_scan_status, ocmod_check_status, file_size_bytes, sha256_hex, \
                to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS created_at \
         FROM module_releases WHERE module_id=$1 ORDER BY created_at DESC LIMIT 50",
    )
    .bind(token.module_id)
    .fetch_all(&mut *tx)
    .await?;

    let release_ids: Vec<Uuid> = rows.iter().map(|r| r.id).collect();
    let files: Vec<ReleaseFileRow> = if release_ids.is_empty() {
        Vec::new()
    } else {
        sqlx::query_as(
            "SELECT id, release_id, label, filename, file_size_bytes, sha256_hex \
             FROM module_release_files WHERE release_id = ANY($1) ORDER BY label, filename",
        )
        .bind(&release_ids)
        .fetch_all(&mut *tx)
        .await?
    };
    tx.commit().await?;

    let mut files_by_release: HashMap<Uuid, Vec<Value>> = HashMap::new();
    for f in files {
        files_by_release.entry(f.release_id).or_default().push(json!({
            "id": f.id,
            "label": f.label,
            "filename": f.filename,
            "size_bytes": f.file_size_bytes,
            "sha256": f.sha256_hex,
        }));
    }

    let items: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            let is_current = r.version == current_version;
            let rel_files = files_by_release.remove(&r.id).unwrap_or_default();
            json!({
                "release_id": r.id,
                "version": r.version,
                "is_current": is_current,
                "release_status": r.release_status,
                "release_kind": r.release_kind,
                "changelog_md": r.changelog_md,
                "security_scan_status": r.security_scan_status,
                "ocmod_check_status": r.ocmod_check_status,
                "file_size_bytes": r.file_size_bytes,
                "sha256": r.sha256_hex,
                "created_at": r.created_at,
                "files": rel_files,
            })
        })
        .collect();

    Ok(respond(
        StatusCode::OK,
        json!({
            "module_id": module,
            "current_version": current_version,
            "revision": rev,
            "releases": items,
        }),
    ))
}

// ---------------------------------------------------------------------------
// POST /api/v1/seller/modules/{id}/releases/{release_id}/activate
// ---------------------------------------------------------------------------
pub(crate) async fn activate_release(
    State(state): State<AppState>,
    Path((module, release_id)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
) -> Result<Response> {
    let mut tx = state.db.begin().await?;
    let token = authorize(&mut tx, &headers, module).await?;
    if !token.allow_releases {
        return Err(ApiError(StatusCode::FORBIDDEN, "releases_scope_required"));
    }
    let key = request_key(&headers)?;
    let operation = format!("release:activate:{release_id}");
    let hash = Sha256::digest(release_id.as_bytes());
    if let Some(previous) = replay(&mut tx, &token, &operation, key, &hash).await? {
        tx.commit().await?;
        return Ok(respond(StatusCode::OK, previous));
    }
    let current = card(&mut tx, &token, true).await?;
    revision(&headers, current.revision)?;

    let target: Option<(String, String)> = sqlx::query_as(
        "SELECT version, release_status FROM module_releases WHERE id=$1 AND module_id=$2",
    )
    .bind(release_id)
    .bind(token.module_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((version, rel_status)) = target else {
        return Err(ApiError(StatusCode::NOT_FOUND, "not_found"));
    };
    if rel_status != "approved" {
        return Err(ApiError(StatusCode::CONFLICT, "release_not_approved"));
    }

    let next_rev: i64 = sqlx::query_scalar(
        "UPDATE modules SET current_version=$2, updated_at=now() \
         WHERE id=$1 AND seller_id=$3 RETURNING edit_revision",
    )
    .bind(token.module_id)
    .bind(&version)
    .bind(token.seller_id)
    .fetch_one(&mut *tx)
    .await?;

    let response = json!({
        "module_id": module,
        "release_id": release_id,
        "previous_version": current.current_version,
        "current_version": version,
        "revision": next_rev,
    });
    save_result(&mut tx, &token, &operation, key, &hash, &response).await?;
    tx.commit().await?;
    state.cache.bump_catalog();
    Ok(respond(StatusCode::OK, response))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_uuid(n: u128) -> Uuid {
        Uuid::from_u128(0x0194_0000_0000_7000_8000_0000_0000_0000 + n)
    }

    #[test]
    fn extract_and_rebuild_preserves_order_cover_videos_and_unknown_entries() {
        let u1 = sample_uuid(1);
        let u2 = sample_uuid(2);
        let raw = json!([
            {"type": "legacy_badge", "label": "promo"},
            {"type": "embed", "source_url": "https://vkvideo.ru/video-1_2", "title": "Обзор", "in_gallery": true},
            {"type": "featured_video", "url": "https://vkvideo.ru/video-1_2"},
            {"type": "card_cover", "url": format!("/media/images/{u2}.avif")},
            {"type": "image", "url": format!("/media/images/{u1}.avif"), "alt": "Экран 1", "crop": [0, 10, 100, 80]},
            {"type": "image", "url": format!("/media/images/{u2}.avif"), "alt": "Экран 2"}
        ]);
        let parts = extract_gallery_parts(&raw);
        assert_eq!(parts.images.len(), 2);
        assert_eq!(parts.images[0].id, Some(u1));
        assert_eq!(parts.images[0].crop, Some([0, 10, 100, 80]));
        assert_eq!(parts.card_cover.as_deref(), Some(format!("/media/images/{u2}.avif").as_str()));
        assert_eq!(parts.videos.len(), 1);
        assert_eq!(parts.featured_video.as_deref(), Some("https://vkvideo.ru/video-1_2"));
        assert_eq!(parts.other.len(), 1);

        let rebuilt = rebuild_gallery_json(&parts);
        let roundtrip = extract_gallery_parts(&rebuilt);
        assert_eq!(roundtrip, parts);
    }

    #[test]
    fn delete_image_clears_matching_card_cover() {
        let u1 = sample_uuid(10);
        let u2 = sample_uuid(11);
        let raw = json!([
            {"type": "card_cover", "url": format!("/media/images/{u1}.avif")},
            {"type": "image", "url": format!("/media/images/{u1}.avif"), "alt": "Cover"},
            {"type": "image", "url": format!("/media/images/{u2}.avif"), "alt": "Second"}
        ]);
        let mut parts = extract_gallery_parts(&raw);
        let removed = remove_gallery_image_by_id(&mut parts, u1).expect("image exists");
        assert!(removed.1, "card_cover pointing to removed image must clear");
        assert!(parts.card_cover.is_none());
        assert_eq!(parts.images.len(), 1);
        assert_eq!(parts.images[0].id, Some(u2));
        assert!(remove_gallery_image_by_id(&mut parts, u1).is_none());
    }

    #[test]
    fn upsert_enforces_limit_and_reorders_cleanly() {
        let mut parts = extract_gallery_parts(&json!([]));
        for i in 1..=MAX_GALLERY_IMAGES {
            let id = sample_uuid(100 + i as u128);
            upsert_gallery_image(
                &mut parts,
                GalleryImageItem {
                    id: Some(id),
                    url: format!("/media/images/{id}.avif"),
                    alt: format!("Shot {i}"),
                    crop: None,
                },
                None,
                false,
            )
            .expect("within limit");
        }
        let extra = sample_uuid(999);
        let err = upsert_gallery_image(
            &mut parts,
            GalleryImageItem {
                id: Some(extra),
                url: format!("/media/images/{extra}.avif"),
                alt: "Too many".into(),
                crop: None,
            },
            None,
            false,
        )
        .unwrap_err();
        assert_eq!(err, "gallery_limit_reached");

        let last_id = sample_uuid(100 + MAX_GALLERY_IMAGES as u128);
        let new_pos = patch_gallery_image_by_id(
            &mut parts,
            last_id,
            Some("Главный скриншот".into()),
            Some([5, 5, 90, 90]),
            false,
            Some(0),
            Some(true),
        )
        .expect("patch succeeds");
        assert_eq!(new_pos, 0);
        assert_eq!(parts.images[0].id, Some(last_id));
        assert_eq!(parts.images[0].alt, "Главный скриншот");
        assert_eq!(
            parts.card_cover.as_deref(),
            Some(format!("/media/images/{last_id}.avif").as_str())
        );
    }

    #[test]
    fn validates_crop_and_alt_bounds() {
        assert!(validate_crop([0, 0, 100, 100]));
        assert!(!validate_crop([0, 0, 0, 50]));
        assert!(!validate_crop([60, 0, 50, 50]));
        assert!(validate_alt("  Подпись скриншота  ").is_ok());
        assert!(validate_alt(&"а".repeat(MAX_ALT_CHARS + 1)).is_err());
        assert!(validate_alt("bad\0alt").is_err());
    }
}
