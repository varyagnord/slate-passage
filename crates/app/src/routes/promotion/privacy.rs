use std::time::Duration;

use axum::{
    Form, Json,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{Redirect, Response},
};
use cookie::{Cookie, SameSite};
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

use crate::{
    error::AppError,
    routes::visitor::no_store,
    services::{
        auth::issue_token,
        promotion::{
            hash,
            measurement::{CONSENT_VERSION, counter},
        },
    },
    state::AppState,
};

const TOKEN: &str = "miro_analytics";
const REPLAY: &str = "miro_replay_choice";
const CHOICE: &str = "miro_metrics_choice";

fn request_origin<'a>(state: &'a AppState, headers: &HeaderMap) -> Result<&'a url::Url, AppError> {
    [&state.config.primary_origin, &state.config.docs_origin]
        .into_iter()
        .find(|url| {
            headers
                .get(header::ORIGIN)
                .is_some_and(|origin| origin == url.origin().ascii_serialization().as_str())
        })
        .ok_or(AppError::Forbidden)
}

fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|header| header.to_str().ok())
        .flat_map(Cookie::split_parse)
        .filter_map(Result::ok)
        .find(|item| item.name() == name)
        .map(|item| item.value().to_owned())
}

fn cookie_domain(state: &AppState) -> Option<&str> {
    let primary = state.config.primary_origin.host_str()?;
    let docs = state.config.docs_origin.host_str()?;
    (state.config.primary_origin.scheme() == "https"
        && docs
            .strip_suffix(primary)
            .is_some_and(|prefix| prefix.ends_with('.')))
    .then_some(primary)
}

fn set_cookie(
    state: &AppState,
    response: &mut Response,
    name: &'static str,
    value: String,
    http_only: bool,
    max_age: u64,
) -> Result<(), AppError> {
    let mut builder = Cookie::build((name, value))
        .path("/")
        .http_only(http_only)
        .secure(state.config.primary_origin.scheme() == "https")
        .same_site(SameSite::Lax)
        .max_age(Duration::from_secs(max_age));
    if let Some(domain) = cookie_domain(state) {
        builder = builder.domain(domain.to_owned());
    }
    response.headers_mut().append(
        header::SET_COOKIE,
        builder
            .build()
            .encoded()
            .to_string()
            .parse()
            .map_err(anyhow::Error::from)?,
    );
    Ok(())
}

pub async fn visitor(state: &AppState, headers: &HeaderMap) -> sqlx::Result<Option<Uuid>> {
    let Some(token) = cookie(headers, TOKEN).filter(|token| token.len() == 43) else {
        return Ok(None);
    };
    sqlx::query_scalar(
        "SELECT id FROM promotion_visitors WHERE token_hash=$1 AND revoked_at IS NULL
        AND expires_at>now() AND policy_version=$2",
    )
    .bind(hash(&token))
    .bind(CONSENT_VERSION)
    .fetch_optional(&state.db)
    .await
}

#[derive(Deserialize)]
pub struct Choice {
    analytics: String,
    back: Option<String>,
    yclid: Option<String>,
    utm_source: Option<String>,
    utm_medium: Option<String>,
    utm_campaign: Option<String>,
    utm_content: Option<String>,
    utm_term: Option<String>,
    landing_path: Option<String>,
}
pub async fn choice(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(choice): Form<Choice>,
) -> Result<Response, AppError> {
    let origin = request_origin(&state, &headers)?;
    let back = choice
        .back
        .as_deref()
        .and_then(|path| origin.join(path).ok())
        .filter(|url| {
            url.origin() == origin.origin() && url.username().is_empty() && url.password().is_none()
        })
        .map_or_else(|| "/".into(), |url| url.to_string());
    let accept = match choice.analytics.as_str() {
        "yes" | "replay" => true,
        "no" => false,
        _ => return Err(AppError::BadRequest("Выберите настройки аналитики".into())),
    };
    let is_fetch = headers
        .get("x-requested-with")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("fetch"))
        || headers
            .get(header::ACCEPT)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.contains("application/json"));
    let mut response = if is_fetch {
        no_store(StatusCode::NO_CONTENT)
    } else {
        no_store(Redirect::to(&back))
    };
    let old = cookie(&headers, TOKEN).filter(|token| token.len() == 43);
    let mut tx = state.db.begin().await?;
    let token = if accept {
        let click = numeric(choice.yclid);
        let utm_source = utm_tag(choice.utm_source);
        let utm_medium = utm_tag(choice.utm_medium);
        let utm_campaign = utm_tag(choice.utm_campaign);
        let utm_content = utm_tag(choice.utm_content);
        let utm_term = utm_tag(choice.utm_term);
        let landing = clean_landing_path(choice.landing_path);
        let mut existing = None;
        if let Some(ref token) = old {
            let renewed = sqlx::query(
                "UPDATE promotion_visitors
                 SET expires_at=now()+interval '30 days',
                     yclid=coalesce($3,yclid),
                     utm_source=coalesce($4,utm_source),
                     utm_medium=coalesce($5,utm_medium),
                     utm_campaign=coalesce($6,utm_campaign),
                     utm_content=coalesce($7,utm_content),
                     utm_term=coalesce($8,utm_term),
                     landing_path=coalesce(landing_path,$9)
                 WHERE token_hash=$1 AND policy_version=$2 AND revoked_at IS NULL AND expires_at>now()",
            )
            .bind(hash(token))
            .bind(CONSENT_VERSION)
            .bind(&click)
            .bind(&utm_source)
            .bind(&utm_medium)
            .bind(&utm_campaign)
            .bind(&utm_content)
            .bind(&utm_term)
            .bind(&landing)
            .execute(&mut *tx)
            .await?;
            if renewed.rows_affected() == 1 {
                existing = old;
            }
        }
        if let Some(token) = existing {
            token
        } else {
            let token = issue_token()?;
            sqlx::query(
                "INSERT INTO promotion_visitors(
                    token_hash,policy_version,expires_at,yclid,
                    utm_source,utm_medium,utm_campaign,utm_content,utm_term,landing_path
                 ) VALUES($1,$2,now()+interval '30 days',$3,$4,$5,$6,$7,$8,$9)",
            )
            .bind(hash(&token))
            .bind(CONSENT_VERSION)
            .bind(click)
            .bind(utm_source)
            .bind(utm_medium)
            .bind(utm_campaign)
            .bind(utm_content)
            .bind(utm_term)
            .bind(landing)
            .execute(&mut *tx)
            .await?;
            token
        }
    } else {
        if let Some(token) = old {
            sqlx::query(
                "WITH revoked AS(
                    UPDATE promotion_visitors
                    SET revoked_at=now(),client_id=NULL,yclid=NULL,
                        utm_source=NULL,utm_medium=NULL,utm_campaign=NULL,
                        utm_content=NULL,utm_term=NULL,landing_path=NULL
                    WHERE token_hash=$1 AND revoked_at IS NULL RETURNING id
                 ),
                 cleared AS (
                    UPDATE promotion_orders
                    SET checkout_client_id=NULL,checkout_yclid=NULL,
                        checkout_utm_source=NULL,checkout_utm_medium=NULL,checkout_utm_campaign=NULL
                    WHERE visitor_id IN (SELECT id FROM revoked)
                 )
                 DELETE FROM promotion_events WHERE visitor_id IN (SELECT id FROM revoked) AND status='pending'",
            )
            .bind(hash(&token))
            .execute(&mut *tx)
            .await?;
        }
        String::new()
    };
    tx.commit().await?;
    set_cookie(
        &state,
        &mut response,
        TOKEN,
        token,
        true,
        if accept { 30 * 86400 } else { 0 },
    )?;
    set_cookie(
        &state,
        &mut response,
        CHOICE,
        if accept { "yes-1" } else { "no-1" }.into(),
        false,
        30 * 86400,
    )?;
    set_cookie(
        &state,
        &mut response,
        REPLAY,
        if choice.analytics == "replay" {
            "yes".into()
        } else {
            String::new()
        },
        true,
        if choice.analytics == "replay" {
            30 * 86400
        } else {
            0
        },
    )?;
    Ok(response)
}

pub async fn config(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let id = if visitor(&state, &headers).await?.is_some() {
        counter(&state).await?
    } else {
        None
    };
    let replay = if id.is_some() && cookie(&headers, REPLAY).as_deref() == Some("yes") {
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM site_settings WHERE key='promotion_webvisor' AND value='true'::jsonb)",
        )
        .fetch_one(&state.db)
        .await?
    } else {
        false
    };
    let config = if replay {
        json!({"counter":id,"replay":true})
    } else {
        json!({"counter":id})
    };
    Ok(no_store(Json(config)))
}

#[derive(Deserialize)]
pub struct Attribution {
    client: Option<String>,
    yclid: Option<String>,
    utm_source: Option<String>,
    utm_medium: Option<String>,
    utm_campaign: Option<String>,
    utm_content: Option<String>,
    utm_term: Option<String>,
    landing_path: Option<String>,
}
fn numeric(value: Option<String>) -> Option<String> {
    value.filter(|v| !v.is_empty() && v.len() <= 32 && v.bytes().all(|c| c.is_ascii_digit()))
}
fn utm_tag(value: Option<String>) -> Option<String> {
    value.and_then(|raw| {
        let trimmed = raw.trim();
        (!trimmed.is_empty()
            && trimmed.len() <= 80
            && trimmed
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')))
        .then(|| trimmed.to_owned())
    })
}
fn clean_landing_path(value: Option<String>) -> Option<String> {
    value.and_then(|raw| {
        let trimmed = raw.trim();
        (trimmed.starts_with('/')
            && !trimmed.starts_with("//")
            && trimmed.len() <= 160
            && trimmed
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.')))
        .then(|| trimmed.to_owned())
    })
}
pub async fn capture(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(data): Json<Attribution>,
) -> Result<Response, AppError> {
    request_origin(&state, &headers)?;
    if let Some(id) = visitor(&state, &headers).await? {
        sqlx::query(
            "UPDATE promotion_visitors
             SET client_id=coalesce($2,client_id),
                 yclid=coalesce($3,yclid),
                 utm_source=coalesce($4,utm_source),
                 utm_medium=coalesce($5,utm_medium),
                 utm_campaign=coalesce($6,utm_campaign),
                 utm_content=coalesce($7,utm_content),
                 utm_term=coalesce($8,utm_term),
                 landing_path=coalesce(landing_path,$9)
             WHERE id=$1 AND revoked_at IS NULL AND expires_at>now()",
        )
        .bind(id)
        .bind(numeric(data.client))
        .bind(numeric(data.yclid))
        .bind(utm_tag(data.utm_source))
        .bind(utm_tag(data.utm_medium))
        .bind(utm_tag(data.utm_campaign))
        .bind(utm_tag(data.utm_content))
        .bind(utm_tag(data.utm_term))
        .bind(clean_landing_path(data.landing_path))
        .execute(&state.db)
        .await?;
    }
    Ok(no_store(StatusCode::NO_CONTENT))
}
