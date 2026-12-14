use super::{
    auth::{admin_session, require_same_origin},
    customer,
    session::no_store,
};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    state::AppState,
};
use axum::{
    extract::{Extension, Multipart, Path, State},
    http::{HeaderMap, header},
    response::{IntoResponse, Redirect, Response},
};
use image::{GenericImageView, ImageFormat, ImageReader};
use std::io::Cursor;
use tokio::sync::Semaphore;
use uuid::Uuid;

static DECODERS: Semaphore = Semaphore::const_new(2);

async fn identity(s: &AppState, h: &HeaderMap, area: &str) -> Result<Uuid, AppError> {
    match area {
        "customer" => Ok(customer::current(s, h)
            .await?
            .ok_or(AppError::Unauthorized)?
            .id),
        "staff" => Ok(admin_session(s, h)
            .await?
            .ok_or(AppError::Unauthorized)?
            .user_id),
        _ => Err(AppError::NotFound),
    }
}
pub async fn editor(
    State(s): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path(area): Path<String>,
    h: HeaderMap,
) -> Result<Response, AppError> {
    let id = identity(&s, &h, &area).await?;
    let (name,photo):(String,String)=sqlx::query_as("SELECT display_name,coalesce(photo_id::text,'') FROM users WHERE id=$1 AND NOT is_anonymized")
        .bind(id).fetch_one(&s.db).await?;
    Ok(no_store(HtmlTemplate(
        miropencart_templates::AvatarEditor {
            lang,
            area,
            name,
            photo,
        },
    )))
}
fn normalize(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.len() > 5 * 1024 * 1024 {
        return None;
    }
    let format = image::guess_format(bytes).ok()?;
    if !matches!(
        format,
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP
    ) {
        return None;
    }
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(6000);
    limits.max_image_height = Some(6000);
    limits.max_alloc = Some(96 * 1024 * 1024);
    reader.limits(limits);
    use image::ImageDecoder;
    let mut decoder = reader.into_decoder().ok()?;
    let (w, h) = decoder.dimensions();
    if w.min(h) < 32
        || u64::from(w) * u64::from(h) > 16_000_000
        || decoder.total_bytes() > 64 * 1024 * 1024
    {
        return None;
    }
    let orientation = decoder.orientation().ok()?;
    let mut decoded = image::DynamicImage::from_decoder(decoder).ok()?;
    decoded.apply_orientation(orientation);
    let (w, h) = decoded.dimensions();
    let side = w.min(h);
    let small = decoded
        .crop_imm((w - side) / 2, (h - side) / 2, side, side)
        .thumbnail(192, 192)
        .into_rgba8();
    let mut out = Cursor::new(Vec::new());
    small.write_to(&mut out, ImageFormat::WebP).ok()?;
    Some(out.into_inner())
}
pub async fn upload(
    State(s): State<AppState>,
    Path(area): Path<String>,
    h: HeaderMap,
    mut form: Multipart,
) -> Result<Response, AppError> {
    require_same_origin(&s, &h)?;
    let id = identity(&s, &h, &area).await?;
    let invalid = || {
        AppError::BadRequest("Выберите изображение JPEG, PNG или WebP до 5 МБ, от 32 пикселей по каждой стороне и до 16 мегапикселей.".into())
    };
    let field = form
        .next_field()
        .await
        .map_err(|_| invalid())?
        .ok_or_else(invalid)?;
    if field.name() != Some("photo") {
        return Err(invalid());
    }
    let bytes = field.bytes().await.map_err(|_| invalid())?;
    if form.next_field().await.map_err(|_| invalid())?.is_some() {
        return Err(invalid());
    }
    let permit = DECODERS.try_acquire().map_err(|_| {
        AppError::BadRequest(
            "Обработка изображений занята. Повторите через несколько секунд.".into(),
        )
    })?;
    let data = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        normalize(&bytes)
    })
    .await
    .ok()
    .flatten()
    .ok_or_else(invalid)?;
    save(&s, id, &area, Some(data)).await
}
pub async fn remove(
    State(s): State<AppState>,
    Path(area): Path<String>,
    h: HeaderMap,
) -> Result<Response, AppError> {
    require_same_origin(&s, &h)?;
    let id = identity(&s, &h, &area).await?;
    save(&s, id, &area, None).await
}
async fn save(
    s: &AppState,
    id: Uuid,
    area: &str,
    content: Option<Vec<u8>>,
) -> Result<Response, AppError> {
    let mut tx = s.db.begin().await?;
    sqlx::query("SELECT id FROM users WHERE id=$1 AND NOT is_anonymized FOR UPDATE")
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
    let photo: Option<Uuid> = if let Some(data) = content {
        Some(sqlx::query_scalar("INSERT INTO profile_photos(user_id,content) VALUES($1,$2)
         ON CONFLICT(user_id) DO UPDATE SET public_id=gen_random_uuid(),content=excluded.content,updated_at=clock_timestamp()
         RETURNING public_id").bind(id).bind(data).fetch_one(&mut *tx).await?)
    } else {
        sqlx::query("DELETE FROM profile_photos WHERE user_id=$1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        None
    };
    sqlx::query("UPDATE users SET photo_id=$2 WHERE id=$1")
        .bind(id)
        .bind(photo)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    s.cache.bump_catalog();
    s.cache.bump_forum();
    s.cache.bump_exchange();
    s.cache.bump_reviews();
    Ok(no_store(Redirect::to(&format!("/profile/photo/{area}"))))
}
pub async fn show(State(s): State<AppState>, Path(key): Path<Uuid>) -> Result<Response, AppError> {
    let bytes:Vec<u8>=sqlx::query_scalar("SELECT content FROM profile_photos p JOIN users u ON u.id=p.user_id AND u.photo_id=p.public_id WHERE p.public_id=$1 AND NOT u.is_anonymized")
        .bind(key).fetch_optional(&s.db).await?.ok_or(AppError::NotFound)?;
    Ok((
        [
            (header::CONTENT_TYPE, "image/webp"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CACHE_CONTROL, "public, max-age=60, must-revalidate"),
        ],
        bytes,
    )
        .into_response())
}
#[test]
fn rejects_active_and_broken_formats() {
    assert!(normalize(b"<svg onload='x()'/>").is_none());
    assert!(normalize(b"GIF89a").is_none());
    assert!(normalize(b"\x89PNG\r\n\x1a\n").is_none());
}
