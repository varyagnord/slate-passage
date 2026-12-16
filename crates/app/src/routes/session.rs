use std::time::Duration;

use axum::{
    http::{HeaderMap, HeaderValue, header},
    response::{IntoResponse, Redirect, Response},
};
use cookie::{Cookie, SameSite};

use crate::{error::AppError, services::auth::token_hash, state::AppState};

#[derive(Clone, Copy)]
pub enum Kind {
    Admin,
    AdminPending,
    Customer,
    OAuth,
    EmailLogin,
    OAuthEmail,
    AuthorReturn,
    ForumReturn,
    CheckoutReturn,
    ExchangeReturn,
}

impl Kind {
    fn name(self, state: &AppState) -> &'static str {
        match (self, state.config.primary_origin.scheme() == "https") {
            (Self::Admin, true) => "__Host-miropencart-admin",
            (Self::Admin, false) => "miropencart-admin",
            (Self::AdminPending, true) => "__Host-miropencart-admin-pending",
            (Self::AdminPending, false) => "miropencart-admin-pending",
            (Self::Customer, true) => "__Host-miropencart-customer",
            (Self::Customer, false) => "miropencart-customer",
            (Self::OAuth, true) => "__Host-miropencart-oauth",
            (Self::OAuth, false) => "miropencart-oauth",
            (Self::EmailLogin, true) => "__Host-miropencart-email-login",
            (Self::EmailLogin, false) => "miropencart-email-login",
            (Self::OAuthEmail, true) => "__Host-miropencart-oauth-email",
            (Self::OAuthEmail, false) => "miropencart-oauth-email",
            (Self::ForumReturn,true) => "__Host-miropencart-forum-return",
            (Self::ForumReturn,false) => "miropencart-forum-return",
            (Self::AuthorReturn, true) => "__Host-miropencart-author-return",
            (Self::AuthorReturn, false) => "miropencart-author-return",
            (Self::ExchangeReturn, true) => "__Host-miropencart-exchange-return",
            (Self::ExchangeReturn, false) => "miropencart-exchange-return",
            (Self::CheckoutReturn, true) => "__Host-miropencart-checkout",
            (Self::CheckoutReturn, false) => "miropencart-checkout",
        }
    }

    pub fn digest(self, state: &AppState, headers: &HeaderMap) -> Option<[u8; 32]> {
        self.value(state,headers).and_then(|value|token_hash(&value))
    }

    pub fn value(self, state: &AppState, headers: &HeaderMap) -> Option<String> {
        headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(Cookie::split_parse)
            .filter_map(Result::ok)
            .find(|cookie| cookie.name() == self.name(state))
            .map(|cookie| cookie.value().to_owned())
    }

    pub fn cookie(self, state: &AppState, token: String, ttl: Duration) -> Cookie<'static> {
        Cookie::build((self.name(state), token))
            .path("/")
            .http_only(true)
            .secure(state.config.primary_origin.scheme() == "https")
            .same_site(match self {
                Self::Admin | Self::AdminPending => SameSite::Strict,
                _ => SameSite::Lax,
            })
            .max_age(ttl)
            .build()
    }

    pub fn clear(self, state: &AppState) -> Cookie<'static> {
        let mut cookie = self.cookie(state, String::new(), Duration::ZERO);
        cookie.make_removal();
        cookie
    }
}

pub fn no_store(reply: impl IntoResponse) -> Response {
    let mut response = reply.into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("private, no-store"));
    response.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("same-origin"),
    );
    response
}

pub fn with_cookie(reply: impl IntoResponse, cookie: Cookie<'_>) -> Result<Response, AppError> {
    let mut response = no_store(reply);
    append_cookie(&mut response, cookie)?;
    Ok(response)
}

pub fn append_cookie(response: &mut Response, cookie: Cookie<'_>) -> Result<(), AppError> {
    response.headers_mut().append(
        header::SET_COOKIE,
        cookie
            .encoded()
            .to_string()
            .parse()
            .map_err(anyhow::Error::from)?,
    );
    Ok(())
}

pub fn redirect(location: &str, cookie: Cookie<'_>) -> Result<Response, AppError> {
    with_cookie(Redirect::to(location), cookie)
}
