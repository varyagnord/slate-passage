use super::visitor;
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    state::AppState,
};
use axum::{
    Extension,
    extract::{RawQuery, State},
    http::HeaderMap,
    response::{IntoResponse, Response},
};
use miropencart_templates::{Basket, BasketItem, Kopecks};

fn keys(headers: &HeaderMap) -> Vec<String> {
    let mut keys = Vec::new();
    if let Some(raw) = headers
        .get_all("cookie")
        .iter()
        .filter_map(|h| h.to_str().ok())
        .flat_map(|h| h.split(';'))
        .find_map(|s| s.trim().strip_prefix("miro_cart="))
    {
        for slug in raw.split(',').take(12) {
            if (1..=128).contains(&slug.len())
                && slug
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                && !keys.iter().any(|k| k == slug)
            {
                keys.push(slug.to_owned());
            }
        }
    }
    keys
}

pub(super) async fn load(
    state: &AppState,
    headers: &HeaderMap,
    lang: String,
) -> Result<Basket, AppError> {
    let keys = keys(headers);
    let mut items = Vec::new();
    let mut sum = 0i64;
    if !keys.is_empty() {
        let rows: Vec<(String, String, i64)> = sqlx::query_as(
            "SELECT slug,title,module_public_unit_price(id,price_kopecks)
           FROM modules WHERE slug=ANY($1) AND status='published' AND NOT is_free
           AND NOT is_demo AND price_kopecks>0 ORDER BY array_position($1::text[],slug::text)",
        )
        .bind(&keys)
        .fetch_all(&state.db)
        .await?;
        for (slug, title, price) in rows {
            sum = sum.saturating_add(price);
            items.push(BasketItem {
                slug,
                title,
                price: Kopecks(price),
            });
        }
    }
    Ok(Basket {
        lang,
        items,
        total: Kopecks(sum),
    })
}

pub async fn show(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    RawQuery(query): RawQuery,
    h: HeaderMap,
) -> Result<Response, AppError> {
    let basket = load(&state, &h, lang.clone()).await?;
    if query.is_none()
        && let Some(first) = basket.items.first()
        && super::customer::current(&state, &h).await?.is_some()
    {
        let response = super::cloud_checkout::checkout(
            state.clone(),
            lang.clone(),
            first.slug.clone(),
            h.clone(),
            Some(basket),
        )
        .await?;
        if response.status().is_success() {
            return Ok(response);
        }
        // Keep removal and the remaining products accessible if checkout is paused.
        return Ok(visitor::no_store(HtmlTemplate(load(&state, &h, lang).await?)).into_response());
    }
    Ok(visitor::no_store(HtmlTemplate(basket)).into_response())
}

#[test]
fn bounded_unique_slugs() {
    let mut h = HeaderMap::new();
    h.insert(
        "cookie",
        "other=x; miro_cart=foo,foo,../login,bar_2,https://example.org"
            .parse()
            .unwrap(),
    );
    assert_eq!(keys(&h), ["foo", "bar_2"]);
    h.insert(
        "cookie",
        format!(
            "miro_cart={}",
            (0..20).map(|i| i.to_string()).collect::<Vec<_>>().join(",")
        )
        .parse()
        .unwrap(),
    );
    assert_eq!(keys(&h).len(), 12);
}
