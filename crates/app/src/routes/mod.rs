pub mod admin;
pub mod auth;
pub mod blog;
pub mod catalog;
pub mod chat;
pub mod docs_portal;
pub mod forum;
pub mod legal;
pub mod payments;
pub mod seller;

use crate::state::AppState;
use axum::{
    Router,
    extract::DefaultBodyLimit,
    middleware,
    routing::{get, post},
};

pub fn main_router(state: AppState) -> Router {
    let admin_routes = Router::new()
        .route("/admin", get(admin::dashboard))
        .route(
            "/admin/settings/seller-mode",
            post(admin::toggle_seller_mode),
        )
        .route("/admin/consents", get(admin::consents_journal))
        .route("/auth/logout", post(auth::logout))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            auth::require_admin,
        ));

    Router::new()
        .route("/", get(catalog::home))
        .route("/catalog", get(catalog::catalog_list))
        .route("/docs-portal", get(docs_portal::redirect_to_docs))
        .route("/module/{slug}", get(catalog::module_detail))
        .route("/module/{slug}/reviews", post(catalog::post_review))
        .route(
            "/module/{slug}/reviews/{review_id}/reply",
            post(catalog::post_seller_reply),
        )
        .route("/authors", get(catalog::authors_wall))
        .route(
            "/chat/messages",
            get(chat::list_homepage_chat).post(chat::post_homepage_chat),
        )
        .route(
            "/messages/module/{module_id}",
            get(chat::open_module_dm).post(chat::send_module_dm),
        )
        .route("/forum", get(forum::index))
        .route("/forum/{category_slug}", get(forum::category))
        .route("/blog", get(blog::index).post(blog::publish_post))
        .route("/blog/{slug}", get(blog::detail))
        .route(
            "/auth/login",
            get(auth::login_page)
                .post(auth::login_password)
                .layer(DefaultBodyLimit::max(8_192)),
        )
        .route("/auth/yandex", get(auth::oauth_yandex_start))
        .route("/auth/vk", get(auth::oauth_vk_start))
        .route("/auth/passkey/start", post(auth::passkey_start))
        .route(
            "/webhooks/cloudpayments",
            post(payments::cloudpayments_webhook),
        )
        .route("/webhooks/yookassa", post(payments::yookassa_webhook))
        .route(
            "/seller/modules/new",
            get(seller::module_editor).post(seller::save_module),
        )
        .route(
            "/seller/modules/{id}/docs",
            get(seller::docs_editor).post(seller::save_doc_page),
        )
        .route("/seller/finance", get(seller::finance_dashboard))
        .route(
            "/contact-admin",
            get(legal::contact_admin_page).post(legal::submit_admin_ticket),
        )
        .route("/legal/offer", get(legal::public_offer))
        .route("/legal/refund-policy", get(legal::refund_policy))
        .route("/legal/privacy", get(legal::privacy_policy))
        .route("/legal/consent", post(legal::record_consent))
        .route(
            "/legal/delete-personal-data",
            post(legal::request_data_deletion),
        )
        .route("/lang/{code}", post(catalog::switch_language))
        .merge(admin_routes)
        .with_state(state)
}
