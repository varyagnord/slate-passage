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
pub async fn upload(
    State(s): State<AppState>,
    Path(area): Path<String>,
    h: HeaderMap,
    mut form: Multipart,
) -> Result<Response, AppError> {
    require_same_origin(&s, &h)?;
    let id = identity(&s, &h, &area).await?;
    let invalid = || {
        AppError::BadRequest("Выберите изображение JPEG, PNG, AVIF или WebP до 5 МБ, от 32 пикселей по каждой стороне и до 12 мегапикселей.".into())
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
    if bytes.len() > 5 * 1024 * 1024 {
        return Err(invalid());
    }
    let data = tokio::time::timeout(
        std::time::Duration::from_secs(22),
        crate::services::media::avatar_variants(bytes.to_vec()),
    )
    .await
    .ok()
    .and_then(Result::ok)
    .ok_or_else(invalid)?;
    drop(permit);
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
    content: Option<[Vec<u8>; 4]>,
) -> Result<Response, AppError> {
    let mut tx = s.db.begin().await?;
    sqlx::query("SELECT id FROM users WHERE id=$1 AND NOT is_anonymized FOR UPDATE")
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
    let photo: Option<Uuid> = if let Some([small, medium, large, data]) = content {
        Some(sqlx::query_scalar("INSERT INTO profile_photos(user_id,content,avif32,avif64,avif96) VALUES($1,$2,$3,$4,$5)
         ON CONFLICT(user_id) DO UPDATE SET public_id=gen_random_uuid(),content=excluded.content,avif32=excluded.avif32,avif64=excluded.avif64,avif96=excluded.avif96,updated_at=clock_timestamp()
         RETURNING public_id").bind(id).bind(data).bind(small).bind(medium).bind(large).fetch_one(&mut *tx).await?)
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
#[derive(serde::Deserialize)]
pub struct Size {
    w: Option<i32>,
}
pub async fn show(
    axum::extract::Query(size): axum::extract::Query<Size>,
    State(s): State<AppState>,
    Path(key): Path<Uuid>,
) -> Result<Response, AppError> {
    let bytes:Vec<u8>=sqlx::query_scalar("SELECT CASE $2::integer WHEN 32 THEN avif32 WHEN 64 THEN avif64 WHEN 96 THEN avif96 WHEN 192 THEN content END FROM profile_photos p JOIN users u ON u.id=p.user_id AND u.photo_id=p.public_id WHERE avif32 IS NOT NULL AND p.public_id=$1 AND NOT u.is_anonymized")
        .bind(key).bind(match size.w.unwrap_or(192){v @ (32|64|96|192)=>v,_=>return Err(AppError::NotFound)}).fetch_optional(&s.db).await?.ok_or(AppError::NotFound)?;
    Ok((
        [
            (header::CONTENT_TYPE, "image/avif"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CACHE_CONTROL, "public, max-age=60, must-revalidate"),
        ],
        bytes,
    )
        .into_response())
}
