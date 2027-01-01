use axum::{
    Form, Json,
    body::Bytes,
    extract::{Extension, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Redirect},
};
use miropencart_templates::{AdminMediaTemplate, MediaImageView};
use serde::Deserialize;
use uuid::Uuid;

use super::{
    auth::{AdminSession, require_same_origin},
    customer, visitor,
};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    services::media,
    state::AppState,
};

pub async fn editor(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
) -> Result<impl IntoResponse, AppError> {
    let images: Vec<(Uuid,i32,i32,i32,i64,String)> = sqlx::query_as(
        "SELECT id,width,height,frame_count,size_bytes,extension FROM media_images ORDER BY created_at DESC,id DESC LIMIT 60")
        .fetch_all(&state.db).await?;
    let modules = sqlx::query_as("SELECT id::text,title FROM modules ORDER BY title,id")
        .fetch_all(&state.db)
        .await?;
    Ok(HtmlTemplate(AdminMediaTemplate {
        lang,
        modules,
        images: images
            .into_iter()
            .map(|(id, width, height, frames, bytes, extension)| MediaImageView {
                id: id.to_string(),
                url: media::image_url(id, &extension),
                width,
                height,
                frames,
                bytes,
            })
            .collect(),
    }))
}

#[derive(Default, Deserialize)]
pub struct Upload {
    #[serde(default)]
    photo: bool,
    #[serde(default)]
    diagram: bool,
    #[serde(default)]
    cover: bool,
}

async fn upload_for(
    state: &AppState,
    user: Uuid,
    bytes: Bytes,
    options: Upload,
) -> Result<impl IntoResponse + use<>, AppError> {
    let result = if options.cover {
        media::import_cover(state, user, &bytes).await
    } else if options.diagram {
        media::import_diagram(state, user, &bytes).await
    } else {
        media::import(state, Some(user), &bytes, options.photo).await
    };
    Ok(visitor::no_store(match result {
        Ok(image) => (StatusCode::CREATED, Json(image)).into_response(),
        Err(error) => {
            tracing::warn!(error = %error, "Не удалось принять изображение");
            let summary = error.to_string();
            let message = if summary.contains('/') || summary.chars().count() > 160 {
                "Изображение не прошло обработку".to_string()
            } else {
                summary
            };
            (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({"error":message})),
            )
                .into_response()
        }
    }))
}

pub async fn upload(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    Query(options): Query<Upload>,
    bytes: Bytes,
) -> Result<impl IntoResponse, AppError> {
    upload_for(&state, admin.user_id, bytes, options).await
}

pub(super) async fn seller_id(state: &AppState, headers: &HeaderMap) -> Result<Uuid, AppError> {
    let id = match super::auth::admin_session(state,headers).await? {
        Some(admin)=>admin.user_id,
        None=>customer::current(state,headers).await?.ok_or(AppError::Unauthorized)?.id,
    };
    let approved: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM users
        WHERE id=$1 AND is_seller AND seller_status='approved' AND NOT is_anonymized)",
    )
    .bind(id)
    .fetch_one(&state.db)
    .await?;
    if !approved {
        return Err(AppError::Forbidden);
    }
    Ok(id)
}

pub async fn upload_chat(State(state):State<AppState>,headers:HeaderMap,bytes:Bytes)->Result<impl IntoResponse,AppError>{
    super::auth::require_same_origin(&state,&headers)?;
    let user=super::customer::current(&state,&headers).await?.ok_or(AppError::Unauthorized)?;
    if !super::chat::home_settings(&state).await?.enabled || !super::presentation::load(&state).await?.1.block("home","chat"){
        return Err(AppError::NotFound);
    }
    if !crate::services::auth::permit(&state.db,"chat-image-user",&user.id.to_string(),5,300).await?
        || !crate::services::auth::permit(&state.db,"chat-image-global","",30,60).await? {
        return Err(AppError::Classified(StatusCode::TOO_MANY_REQUESTS,"Попробуйте прикрепить изображение позже.","chat_image_limit"));
    }
    upload_for(&state,user.id,bytes,Upload::default()).await
}

pub async fn upload_seller(
    State(state): State<AppState>,
    Query(options): Query<Upload>,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<impl IntoResponse, AppError> {
    require_same_origin(&state, &headers)?;
    let user = seller_id(&state, &headers).await?;
    upload_for(&state, user, bytes, Upload {diagram:false,cover:false,..options}).await
}

#[derive(Deserialize)]
pub struct Cover {
    module: Uuid,
    image: Uuid,
}

pub async fn set_cover(
    State(state): State<AppState>,
    Form(form): Form<Cover>,
) -> Result<Redirect, AppError> {
    let update = sqlx::query(
        "UPDATE modules SET cover_url='/media/images/' || i.id::text || '.' || i.extension,updated_at=now()
         FROM media_images i WHERE modules.id=$1 AND i.id=$2",
    )
    .bind(form.module)
    .bind(form.image)
    .execute(&state.db)
    .await?;
    if update.rows_affected() == 0 {
        return Err(AppError::NotFound);
    }
    Ok(Redirect::to("/admin/media"))
}

/// Only commercial listings use the marketplace link rules. Editorial
/// sources, private messages and technical documentation keep their own policies.
pub(super) fn clean_listing_html(html: &str) -> String {
    let safe = clean_editor_html(html);
    crate::services::import_enrichment::strip_foreign_marketplace_links(&safe).0
}

pub(crate) fn editor_image_allowed(value: &str) -> bool {
    media::image_location(value).is_some()
        || value
            .strip_prefix("/static/products/")
            .and_then(|v| v.strip_suffix(".avif"))
            .is_some_and(|slug| {
                !slug.is_empty()
                    && slug
                        .bytes()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
            })
}

pub fn clean_editor_html(html: &str) -> String {
    ammonia::Builder::default()
        .rm_tag_attributes("img", &["srcset"])
        .attribute_filter(|tag, attribute, value| {
            if tag != "img" || attribute != "src" {
                return Some(value.into());
            }
            let valid = editor_image_allowed(value);
            valid.then(|| value.into())
        })
        .clean(html)
        .to_string()
}

async fn deliver_registered_media(
    state: &AppState,
    path: &str,
    immutable_cache: bool,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::http::header;
    let rel_name = path.strip_prefix("/media/images/").unwrap_or(path);
    if let Some(resp) = crate::services::storage_hub::try_media_s3_delivery(state, rel_name, None).await {
        return resp;
    }
    let mut response = next.run(request).await;
    if !response.status().is_success() {
        let snap = crate::services::storage_hub::load_snapshot(&state.db).await;
        if snap.policy.enabled && snap.policy.serve_mode == "local_first_then_s3"
            && let Some(s3_resp) = crate::services::storage_hub::serve_media_from_s3(state, rel_name).await
        {
            return s3_resp;
        }
    }
    response.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        header::HeaderValue::from_static("nosniff"),
    );
    if immutable_cache && response.status().is_success() {
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            header::HeaderValue::from_static("public, max-age=31536000, immutable"),
        );
    }
    response
}

pub async fn public_media(
    State(state): State<AppState>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let path = request.uri().path().to_owned();
    if path.contains('%') || path.split('/').any(|part| part.starts_with('.')) {
        return StatusCode::NOT_FOUND.into_response();
    }
    if let Some(url) = crate::asset_links::media_alias(&path) {
        return Redirect::permanent(&url).into_response();
    }
    if let Some((id, width)) = media::catalog_preview_location(&path) {
        let registered: sqlx::Result<bool> = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM media_images WHERE id=$1
             AND CASE $2::int WHEN 480 THEN catalog_preview_480 WHEN 832 THEN catalog_preview_832 ELSE $2=ANY(filmstrip_widths) END)",
        ).bind(id).bind(width as i32).fetch_one(&state.db).await;
        return match registered {
            Ok(true) => deliver_registered_media(&state, &path, true, request, next).await,
            Ok(false) => StatusCode::NOT_FOUND.into_response(),
            Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
        };
    }
    if let Some(id) = media::social_preview_location(&path) {
        let registered: sqlx::Result<bool> = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM media_images WHERE id=$1 AND social_preview_ready)",
        )
        .bind(id)
        .fetch_one(&state.db)
        .await;
        return match registered {
            Ok(true) => deliver_registered_media(&state, &path, true, request, next).await,
            Ok(false) => StatusCode::NOT_FOUND.into_response(),
            Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
        };
    }
    let poster = media::poster_location(&path);
    if let Some((id, extension)) = media::image_location(&path).or_else(|| poster.map(|id| (id, ""))) {
        let registered: sqlx::Result<bool> = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM media_images WHERE id=$1 AND (extension=$2 OR ($2='' AND poster_ready)))",
        ).bind(id).bind(extension).fetch_one(&state.db).await;
        return match registered {
            Ok(true) => deliver_registered_media(&state, &path, false, request, next).await,
            Ok(false) => StatusCode::NOT_FOUND.into_response(),
            Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
        };
    }
    if [".jpg", ".jpeg", ".jfif", ".png", ".apng", ".gif", ".webp", ".avif", ".bmp", ".tif", ".tiff"]
        .iter().any(|ext| path.to_ascii_lowercase().ends_with(ext)) {
        return StatusCode::NOT_FOUND.into_response();
    }
    next.run(request).await
}

pub async fn serve_seo_media(
    State(state): State<AppState>,
    axum::extract::Path((seo_slug, id_ext)): axum::extract::Path<(String, String)>,
) -> axum::response::Response {
    use axum::http::header;
    if !crate::services::import_enrichment::is_valid_seo_slug(&seo_slug)
        || id_ext.contains('/')
        || id_ext.contains("..")
        || id_ext.contains('%')
    {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Some((id_part, ext)) = id_ext.rsplit_once('.') else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if matches!(ext, "jpg"|"png"|"webp"|"gif"|"jpeg") && let Ok(id)=Uuid::parse_str(id_part) {
        return Redirect::permanent(&format!("/media/images/{id}.avif")).into_response();
    }
    let ext = match ext {
        "avif" => "avif",
        "jpg" => "jpg",
        "png" => "png",
        "webp" => "webp",
        "gif" => "gif",
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    let Ok(id) = Uuid::parse_str(id_part) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let registered: sqlx::Result<bool> = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM media_images WHERE id=$1 AND extension=$2)",
    )
    .bind(id)
    .bind(ext)
    .fetch_one(&state.db)
    .await;
    match registered {
        Ok(true) => {}
        Ok(false) => return StatusCode::NOT_FOUND.into_response(),
        Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
    let rel_name = format!("{id}.{ext}");
    let seo_disp = format!("inline; filename=\"{seo_slug}.{ext}\"");
    if let Some(resp) = crate::services::storage_hub::try_media_s3_delivery(&state, &rel_name, Some(&seo_disp)).await {
        return resp;
    }
    let file_path = state.config.media_dir.join("images").join(&rel_name);
    let bytes = match tokio::fs::read(&file_path).await {
        Ok(b) => b,
        Err(_) => {
            let snap = crate::services::storage_hub::load_snapshot(&state.db).await;
            if snap.policy.enabled && snap.policy.serve_mode == "local_first_then_s3"
                && let Some(mut s3_resp) = crate::services::storage_hub::serve_media_from_s3(&state, &rel_name).await
            {
                if let Ok(disposition) = header::HeaderValue::from_str(&seo_disp) {
                    s3_resp.headers_mut().insert(header::CONTENT_DISPOSITION, disposition);
                }
                return s3_resp;
            }
            return StatusCode::NOT_FOUND.into_response();
        }
    };
    let content_type = match ext {
        "avif" => "image/avif",
        "jpg" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        "gif" => "image/gif",
        _ => "application/octet-stream",
    };
    let mut response = (StatusCode::OK, bytes).into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, header::HeaderValue::from_static(content_type));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        header::HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("public, max-age=31536000, immutable"),
    );
    if let Ok(disposition) =
        header::HeaderValue::from_str(&format!("inline; filename=\"{seo_slug}.{ext}\""))
    {
        headers.insert(header::CONTENT_DISPOSITION, disposition);
    }
    response
}

pub fn legacy_covers() -> axum::Router<AppState> {
    let mut router = axum::Router::new();
    for slug in [
        "cloudpayments-yookassa-54fz",
        "lastochka-notify-free",
        "strizh-passkeys-oauth",
        "turbocache-avif-pro",
    ] {
        router = router.route(
            &format!("/static/products/{slug}.webp"),
            axum::routing::get(move || async move {
                Redirect::permanent(&format!("/static/products/{slug}.avif"))
            }),
        );
    }
    router
}
