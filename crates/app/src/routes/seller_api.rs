#[path = "seller_bundle.rs"]
pub(super) mod bundle;
#[path = "seller_gallery_api.rs"]
pub(super) mod gallery;
use axum::{
    Json,
    body::Bytes,
    extract::{Multipart, Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::{
    downloads,
    seller_products::{self, ProductForm},
};
use crate::{
    error::AppError,
    i18n,
    services::{auth, seller_integrations},
    state::AppState,
};

#[derive(Debug)]
pub(super) struct ApiError(StatusCode, &'static str);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.0,
            [(header::CACHE_CONTROL, "no-store")],
            Json(json!({"error":self.1})),
        )
            .into_response()
    }
}

impl From<AppError> for ApiError {
    fn from(error: AppError) -> Self {
        match error {
            AppError::NotFound => Self(StatusCode::NOT_FOUND, "not_found"),
            AppError::Unauthorized => Self(StatusCode::UNAUTHORIZED, "invalid_token"),
            AppError::Forbidden => Self(StatusCode::FORBIDDEN, "scope_required"),
            AppError::BadRequest(_) => Self(StatusCode::UNPROCESSABLE_ENTITY, "invalid_fields"),
            err => {
                tracing::warn!(%err,"seller API");
                Self(StatusCode::INTERNAL_SERVER_ERROR, "internal_error")
            }
        }
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(error: sqlx::Error) -> Self {
        AppError::from(error).into()
    }
}

type Result<T> = std::result::Result<T, ApiError>;
type DbTx<'a> = Transaction<'a, Postgres>;

#[derive(sqlx::FromRow)]
struct Token {
    id: Uuid,
    seller_id: Uuid,
    module_id: Uuid,
    allow_edit: bool,
    allow_releases: bool,
    allow_messages: bool,
}

async fn authorize(tx: &mut DbTx<'_>, headers: &HeaderMap, module: Uuid) -> Result<Token> {
    let hash = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer mcp_"))
        .and_then(auth::token_hash)
        .ok_or(ApiError(StatusCode::UNAUTHORIZED, "invalid_token"))?;
    let token: Token = sqlx::query_as(
        "SELECT t.id,t.seller_id,t.module_id,t.allow_edit,t.allow_releases,t.allow_messages
         FROM seller_api_tokens t JOIN users u ON u.id=t.seller_id
         JOIN modules m ON m.id=t.module_id AND m.seller_id=t.seller_id
         WHERE t.key_hash=$1 AND t.revoked_at IS NULL AND t.expires_at>now() AND
            u.is_seller AND u.seller_status='approved' AND NOT u.is_anonymized
         FOR SHARE OF t",
    )
    .bind(hash.as_slice())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ApiError(StatusCode::UNAUTHORIZED, "invalid_token"))?;
    if token.module_id != module {
        return Err(ApiError(StatusCode::NOT_FOUND, "not_found"));
    }
    if !auth::permit(&mut **tx, "seller-api", &token.id.to_string(), 120, 60).await? {
        return Err(ApiError(StatusCode::TOO_MANY_REQUESTS, "rate_limit"));
    }
    Ok(token)
}

#[derive(sqlx::FromRow, serde::Serialize)]
struct Card {
    id: Uuid,
    slug: String,
    title: String,
    summary: String,
    description_html: String,
    category_id: Uuid,
    price_kopecks: i64,
    video_url: String,
    card_cover: String,
    gallery_count: i64,
    changelog_md: String,
    search_title: String,
    search_description: String,
    current_version: String,
    status: String,
    revision: i64,
}

async fn card(tx: &mut DbTx<'_>, token: &Token, lock: bool) -> Result<Card> {
    let source = "SELECT m.id,m.slug,m.title,m.short_summary AS summary,m.description_html,m.category_id,m.price_kopecks,
            coalesce(jsonb_path_query_first(m.gallery_media,'$[*] ? (@.type == \"embed\").source_url') #>> '{}','') AS video_url,
            coalesce(jsonb_path_query_first(m.gallery_media,'$[*] ? (@.type == \"card_cover\").url') #>> '{}', m.cover_url, '') AS card_cover,
            (SELECT count(*) FROM jsonb_array_elements(m.gallery_media) elem WHERE elem->>'type'='image') AS gallery_count,
            m.changelog_md,
            coalesce(e.search_title, '') AS search_title,
            coalesce(e.search_description, '') AS search_description,
            m.current_version,m.status,m.edit_revision AS revision
            FROM modules m
            LEFT JOIN module_editorial e ON e.module_id=m.id AND e.lang=m.source_lang
            WHERE m.id=$1 AND m.seller_id=$2";
    let query = if lock {
        format!("{source} FOR UPDATE OF m")
    } else {
        source.to_owned()
    };
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(query))
        .bind(token.module_id)
        .bind(token.seller_id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ApiError(StatusCode::NOT_FOUND, "not_found"))?)
}

fn respond(status: StatusCode, body: Value) -> Response {
    let revision = body.get("revision").and_then(Value::as_i64);
    let mut response = (status, [(header::CACHE_CONTROL, "no-store")], Json(body)).into_response();
    if let Some(revision) = revision {
        response.headers_mut().insert(
            header::ETAG,
            format!("\"{revision}\"").parse().expect("integer etag"),
        );
    }
    response
}

pub(super) async fn get(
    State(state): State<AppState>,
    Path(module): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Response> {
    let mut tx = state.db.begin().await?;
    let token = authorize(&mut tx, &headers, module).await?;
    let card = card(&mut tx, &token, false).await?;
    tx.commit().await?;
    Ok(respond(StatusCode::OK, json!(card)))
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Changes {
    title: Option<String>,
    summary: Option<String>,
    description_html: Option<String>,
    category_id: Option<Uuid>,
    price_kopecks: Option<i64>,
    video_url: Option<String>,
    changelog_md: Option<String>,
    search_title: Option<String>,
    search_description: Option<String>,
    make_current: Option<bool>,
}

impl Changes {
    fn apply(self, current: Card) -> ProductForm {
        ProductForm {
            listing_kind:None,
            demo_storefront_url:None,
            demo_admin_url:None,
            pagespeed_mobile:None,
            pagespeed_desktop:None,
            changelog_md: self.changelog_md,
            specs: None,
            extra_categories: None,
            slug: current.slug,
            title: self.title.unwrap_or(current.title),
            summary: self.summary.unwrap_or(current.summary),
            content: self.description_html.unwrap_or(current.description_html),
            category_id: self.category_id.unwrap_or(current.category_id),
            price: seller_products::rubles(self.price_kopecks.unwrap_or(current.price_kopecks)),
            video_url: self.video_url,
            search_title: self.search_title,
            search_description: self.search_description,
            faq: None,
            featured: None,
            test_copy: None,
            demand_topics: None,
        }
    }
}

fn decode<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    serde_json::from_slice(bytes)
        .map_err(|_| ApiError(StatusCode::UNPROCESSABLE_ENTITY, "invalid_json"))
}

fn revision(headers: &HeaderMap, expected: i64) -> Result<()> {
    let header = headers
        .get(header::IF_MATCH)
        .and_then(|v| v.to_str().ok())
        .ok_or(ApiError(
            StatusCode::PRECONDITION_REQUIRED,
            "if_match_required",
        ))?;
    if header != format!("\"{expected}\"") {
        return Err(ApiError(StatusCode::PRECONDITION_FAILED, "module_changed"));
    }
    Ok(())
}

fn request_key(headers: &HeaderMap) -> Result<&str> {
    headers
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 96
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        })
        .ok_or(ApiError(
            StatusCode::BAD_REQUEST,
            "idempotency_key_required",
        ))
}

async fn replay(
    tx: &mut DbTx<'_>,
    token: &Token,
    operation: &str,
    key: &str,
    hash: &[u8],
) -> Result<Option<Value>> {
    let previous:Option<(Vec<u8>,Value)> = sqlx::query_as(
        "SELECT request_hash,result FROM seller_api_actions WHERE token_id=$1 AND operation=$2 AND request_key=$3",
    ).bind(token.id).bind(operation).bind(key).fetch_optional(&mut **tx).await?;
    if let Some((old, result)) = previous {
        if old != hash {
            return Err(ApiError(StatusCode::CONFLICT, "idempotency_key_reused"));
        }
        return Ok(Some(result));
    }
    Ok(None)
}

async fn save_result(
    tx: &mut DbTx<'_>,
    token: &Token,
    operation: &str,
    key: &str,
    hash: &[u8],
    body: &Value,
) -> Result<()> {
    sqlx::query("INSERT INTO seller_api_actions(token_id,operation,request_key,request_hash,result) VALUES($1,$2,$3,$4,$5)")
        .bind(token.id).bind(operation).bind(key).bind(hash).bind(body).execute(&mut **tx).await?;
    Ok(())
}

pub(super) async fn patch(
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
    let current = card(&mut tx, &token, true).await?;
    let key = request_key(&headers)?;
    let hash = Sha256::digest(&bytes);
    if let Some(previous) = replay(&mut tx, &token, "edit", key, &hash).await? {
        tx.commit().await?;
        return Ok(respond(StatusCode::OK, previous));
    }
    revision(&headers, current.revision)?;
    let changes: Changes = decode(&bytes)?;
    if changes.make_current.is_some() {
        return Err(ApiError(StatusCode::UNPROCESSABLE_ENTITY, "invalid_fields"));
    }
    seller_products::update_api(&mut tx, module, token.seller_id, &changes.apply(current)).await?;
    let response = json!(card(&mut tx, &token, false).await?);
    save_result(&mut tx, &token, "edit", key, &hash, &response).await?;
    tx.commit().await?;
    state.presentation.layout.invalidate();
    state.presentation.advisor.invalidate();
    state.cache.bump_catalog();
    state.cache.bump_layout();
    Ok(respond(StatusCode::OK, response))
}

pub(super) async fn upload(
    State(state): State<AppState>,
    Path(module): Path<Uuid>,
    headers: HeaderMap,
    multipart: Multipart,
) -> Result<Response> {
    let mut tx = state.db.begin().await?;
    let token = authorize(&mut tx, &headers, module).await?;
    if !token.allow_releases {
        return Err(ApiError(StatusCode::FORBIDDEN, "releases_scope_required"));
    }
    let (archive, changes) = downloads::read_archive(multipart, true).await?;
    let version = archive.version.clone();
    let mut digest = Sha256::new();
    digest.update(Sha256::digest(&archive.bytes));
    digest.update(json!([version, archive.filename, archive.label, changes]).to_string());
    let hash = digest.finalize();
    let current = card(&mut tx, &token, true).await?;
    let key = request_key(&headers)?;
    if let Some(previous) = replay(&mut tx, &token, "release", key, &hash).await? {
        tx.commit().await?;
        return Ok(respond(StatusCode::CREATED, previous));
    }
    revision(&headers, current.revision)?;
    if let Some(changes) = changes {
        if !token.allow_edit {
            return Err(ApiError(StatusCode::FORBIDDEN, "edit_scope_required"));
        }
        let changes: Changes = decode(changes.as_bytes())?;
        let make_current = changes.make_current.unwrap_or(false);
        seller_products::update_api(&mut tx, module, token.seller_id, &changes.apply(current))
            .await?;
        let (release, file) =
            downloads::store_archive(&state, &mut tx, module, token.seller_id, archive).await?;
        if make_current {
            sqlx::query(
                "UPDATE modules SET current_version=$2
                 WHERE id=$1 AND EXISTS (SELECT 1 FROM module_releases WHERE id=$3 AND release_status='approved')",
            )
            .bind(module)
            .bind(&version)
            .bind(release)
            .execute(&mut *tx)
            .await?;
        }
        let latest = card(&mut tx, &token, false).await?;
        let response =
            json!({"release_id":release,"file_id":file,"version":version,"revision":latest.revision});
        save_result(&mut tx, &token, "release", key, &hash, &response).await?;
        let rel_meta: Option<(String, String, String)> = sqlx::query_as(
            "SELECT m.slug, m.title, r.release_status
             FROM modules m JOIN module_releases r ON r.module_id = m.id
             WHERE m.id = $1 AND r.id = $2",
        )
        .bind(module)
        .bind(release)
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        crate::services::storage_hub::wake_worker();
        state.cache.bump_catalog();
        if let Some((slug, title, rel_status)) = rel_meta
            && rel_status == "approved"
        {
            let st = state.clone();
            let seller_id = token.seller_id;
            let ver = version.clone();
            tokio::spawn(async move {
                crate::services::notifications_hub::notify_module_release(
                    st, module, seller_id, slug, title, release, ver,
                )
                .await;
            });
        }
        return Ok(respond(StatusCode::CREATED, response));
    }
    let (release, file) =
        downloads::store_archive(&state, &mut tx, module, token.seller_id, archive).await?;
    let latest = card(&mut tx, &token, false).await?;
    let response =
        json!({"release_id":release,"file_id":file,"version":version,"revision":latest.revision});
    save_result(&mut tx, &token, "release", key, &hash, &response).await?;
    let rel_meta: Option<(String, String, String)> = sqlx::query_as(
        "SELECT m.slug, m.title, r.release_status
         FROM modules m JOIN module_releases r ON r.module_id = m.id
         WHERE m.id = $1 AND r.id = $2",
    )
    .bind(module)
    .bind(release)
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    crate::services::storage_hub::wake_worker();
    state.cache.bump_catalog();
    if let Some((slug, title, rel_status)) = rel_meta
        && rel_status == "approved"
    {
        let st = state.clone();
        let seller_id = token.seller_id;
        let ver = version.clone();
        tokio::spawn(async move {
            crate::services::notifications_hub::notify_module_release(
                st, module, seller_id, slug, title, release, ver,
            )
            .await;
        });
    }
    Ok(respond(StatusCode::CREATED, response))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Message {
    message: String,
    lang: Option<String>,
}

pub(super) async fn message(
    State(state): State<AppState>,
    Path((module, item)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<Response> {
    let mut tx = state.db.begin().await?;
    let token = authorize(&mut tx, &headers, module).await?;
    if !token.allow_messages {
        return Err(ApiError(StatusCode::FORBIDDEN, "messages_scope_required"));
    }
    let owned: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM order_items WHERE id=$1 AND module_id=$2 AND seller_id=$3)",
    )
    .bind(item)
    .bind(module)
    .bind(token.seller_id)
    .fetch_one(&mut *tx)
    .await?;
    if !owned {
        return Err(ApiError(StatusCode::NOT_FOUND, "not_found"));
    }
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 20261207))")
        .bind(item.to_string())
        .execute(&mut *tx)
        .await?;
    let key = request_key(&headers)?;
    let operation = format!("message:{item}");
    let hash = Sha256::digest(&bytes);
    if let Some(previous) = replay(&mut tx, &token, &operation, key, &hash).await? {
        tx.commit().await?;
        return Ok(respond(StatusCode::CREATED, previous));
    }
    let msg: Message = decode(&bytes)?;
    let lang = msg.lang.as_deref().unwrap_or("ru");
    if !i18n::is_supported(lang) {
        return Err(ApiError(StatusCode::UNPROCESSABLE_ENTITY, "unknown_locale"));
    }
    let message = seller_integrations::purchase_message(
        &mut tx,
        item,
        token.seller_id,
        &format!("api:{}:{key}", token.id),
        lang,
        &msg.message,
    )
    .await?;
    let response = json!({"message_id":message});
    save_result(&mut tx, &token, &operation, key, &hash, &response).await?;
    tx.commit().await?;
    Ok(respond(StatusCode::CREATED, response))
}
