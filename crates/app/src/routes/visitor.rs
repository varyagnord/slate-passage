use std::time::Duration;

use axum::{
    http::{HeaderMap, header},
    response::{IntoResponse, Response},
};
use cookie::{Cookie, SameSite};
use uuid::Uuid;

use crate::{
    error::AppError,
    services::auth::{issue_token, token_hash},
    state::AppState,
};

const VISITOR_TTL: Duration = Duration::from_secs(30 * 24 * 60 * 60);

pub struct Visitor {
    pub id: Uuid,
    cookie: Option<Cookie<'static>>,
}

impl Visitor {
    pub fn respond(self, reply: impl IntoResponse) -> Result<Response, AppError> {
        let mut response = no_store(reply);
        if let Some(cookie) = self.cookie {
            response.headers_mut().append(
                header::SET_COOKIE,
                cookie
                    .encoded()
                    .to_string()
                    .parse()
                    .map_err(anyhow::Error::from)?,
            );
        }
        Ok(response)
    }
}

pub fn no_store(reply: impl IntoResponse) -> Response {
    let mut response = reply.into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("private, no-store"),
    );
    response
}

pub fn has_cookie(state: &AppState, headers: &HeaderMap) -> bool {
    let target = cookie_name(state);
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(Cookie::split_parse)
        .filter_map(Result::ok)
        .any(|cookie| cookie.name() == target)
}

pub async fn current(state: &AppState, headers: &HeaderMap) -> Result<Option<Uuid>, AppError> {
    let Some(digest) = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(Cookie::split_parse)
        .filter_map(Result::ok)
        .find(|cookie| cookie.name() == cookie_name(state))
        .and_then(|cookie| token_hash(cookie.value()))
    else {
        return Ok(None);
    };

    Ok(sqlx::query_scalar(
        "SELECT s.user_id FROM visitor_sessions s JOIN users u ON u.id = s.user_id
         WHERE s.token_hash = $1 AND s.expires_at > now() AND NOT u.is_anonymized",
    )
    .bind(digest.as_slice())
    .fetch_optional(&state.db)
    .await?)
}

pub async fn get_or_create(state: &AppState, headers: &HeaderMap) -> Result<Visitor, AppError> {
    if let Some(id) = current(state, headers).await? {
        return Ok(Visitor { id, cookie: None });
    }

    let token = issue_token()?;
    let digest = token_hash(&token).ok_or_else(|| anyhow::anyhow!("Ошибка сессии посетителя"))?;
    let mut tx = state.db.begin().await?;
    let id: Uuid = sqlx::query_scalar(
        "WITH guest AS (SELECT gen_random_uuid() AS id)
         INSERT INTO users (id, username, display_name, ref_code)
         SELECT id, 'guest_' || id, 'Гость ' || upper(right(id::text, 6)), id::text FROM guest
         RETURNING id",
    )
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO visitor_sessions VALUES ($1, $2, now() + make_interval(secs => $3))")
        .bind(digest.as_slice())
        .bind(id)
        .bind(VISITOR_TTL.as_secs_f64())
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;

    let cookie = Cookie::build((cookie_name(state), token))
        .path("/")
        .http_only(true)
        .secure(state.config.primary_origin.scheme() == "https")
        .same_site(SameSite::Strict)
        .max_age(VISITOR_TTL)
        .build();
    Ok(Visitor {
        id,
        cookie: Some(cookie),
    })
}

fn cookie_name(state: &AppState) -> &'static str {
    if state.config.primary_origin.scheme() == "https" {
        "__Host-miropencart-visitor"
    } else {
        "miropencart-visitor"
    }
}
