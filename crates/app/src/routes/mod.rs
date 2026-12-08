pub mod admin;
pub mod ai;
pub mod auth;
pub mod blog;
pub mod catalog;
mod categories;
pub mod chat;
pub(crate) mod cloud_checkout;
mod cloud_refunds;
pub(crate) mod customer;
pub mod docs_portal;
mod docs_help;
pub mod forum;
pub mod legal;
pub mod media;
pub mod messages;
mod news;
mod oauth;
pub mod payments;
pub mod presentation;
mod search;
pub mod seller;
mod seller_api;
mod seller_integrations;
mod seller_products;
mod downloads;
mod elba;
mod esignature;
mod session;
mod visitor;
mod writing;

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
        .route("/admin/elba", get(elba::editor))
        .route("/admin/elba/connect", post(elba::connect))
        .route("/admin/elba/policies", post(elba::policies))
        .route("/admin/elba/fiscal", post(elba::fiscal))
        .route("/admin/elba/modules/{module}", post(elba::profile))
        .route("/admin/elba/documents/{id}", post(elba::action))
        .route("/admin/elba/documents/{id}/cancel",post(elba::cancel_invoice))
        .route("/admin/elba/documents/{id}/pdf", post(elba::attach_pdf).layer(DefaultBodyLimit::max(elba::PDF_LIMIT+16_384)))
        .route("/admin/elba/orders/{id}/reconcile", post(elba::recheck))
        .route("/admin/categories", get(categories::editor).post(categories::create))
        .route("/admin/categories/{id}", post(categories::update))
        .route("/admin/modules", get(seller_products::list))
        .route("/admin/modules/new", get(seller_products::new).post(seller_products::create))
        .route("/admin/modules/{id}", get(seller_products::edit).post(seller_products::update))
        .route("/admin/modules/{id}/rules", post(seller_products::save_rule))
        .route("/admin/modules/{id}/gallery", post(seller_products::save_gallery))
        .route("/admin/modules/{id}/docs", get(seller::docs_editor).post(seller::save_doc_page))
        .route("/admin/modules/{id}/docs/preview", post(seller::preview_doc_page))
        .route("/admin/modules/{id}/preview", post(seller_products::preview))
        .route("/admin/modules/{id}/integrations", get(seller_integrations::settings).post(seller_integrations::change)
            .layer(DefaultBodyLimit::max(16_384)))
        .route("/admin/integrations/php", get(seller_integrations::php))
        .route("/admin/modules/{id}/releases", post(downloads::upload).layer(DefaultBodyLimit::max(downloads::MAX_UPLOAD + 16_384)))
        .route("/admin/news", get(news::editor).post(news::save).layer(DefaultBodyLimit::max(400_000)))
        .route("/admin/media", get(media::editor))
        .route(
            "/admin/media/upload",
            post(media::upload).layer(DefaultBodyLimit::max(crate::services::media::MAX_INPUT)),
        )
        .route("/admin/media/cover", post(media::set_cover))
        .route("/admin/ai", get(ai::editor).post(ai::save))
        .route("/admin/ai/test", post(ai::test))
        .route("/admin/ai/reindex", post(ai::reindex))
        .route(
            "/admin/presentation",
            get(presentation::editor).post(presentation::save),
        )
        .route("/admin/presentation/reset", post(presentation::reset))
        .route(
            "/admin/settings/seller-mode",
            post(admin::toggle_seller_mode),
        )
        .route("/admin/consents", get(admin::consents_journal))
        .route("/admin/esignature/settings", get(esignature::admin_index))
        .route("/admin/esignature/profiles", post(esignature::verify_profile))
        .route("/admin/esignature/scans/{id}", get(esignature::admin_scan).post(esignature::review))
        .route("/admin/esignature/diadoc/{id}", get(esignature::admin_document)
            .post(esignature::approve_diadoc).layer(DefaultBodyLimit::max(2_110_000)))
        .route("/admin/chat", get(chat::admin_chat).post(chat::save_chat))
        .route("/admin/chat/{id}/hide", post(chat::hide_message))
        .route("/admin/chat/archive", post(chat::archive))
        .route("/admin/chat/archives/{id}/restore", post(chat::restore))
        .route("/admin/messages", get(messages::inbox))
        .route(
            "/admin/messages/{thread}",
            get(messages::admin_thread).post(messages::reply),
        )
        .route("/admin/payments/refunds", get(cloud_refunds::editor).post(cloud_refunds::submit).layer(DefaultBodyLimit::max(4096)))
        .route(
            "/admin/payments",
            get(payments::settings).post(payments::save),
        )
        .route(
            "/admin/blog",
            get(blog::editor)
                .post(blog::publish_post)
                .layer(DefaultBodyLimit::max(262_144)),
        )
        .route("/admin/blog/drafts", post(blog::start_draft))
        .route("/admin/blog/drafts/edit", post(blog::save_draft))
        .route("/admin/blog/posts/{id}", post(blog::edit_post).layer(DefaultBodyLimit::max(262_144)))
        .route("/admin/blog/preview", post(blog::preview).layer(DefaultBodyLimit::max(262_144)))
        .route("/admin/blog/assist", post(writing::blog).layer(DefaultBodyLimit::max(64_000)))
        .route("/admin/logout", post(auth::logout))
        .route("/admin/security", get(auth::security))
        .route("/admin/security/add-key", post(auth::add_key))
        .route("/admin/auth", get(oauth::settings))
        .route("/admin/auth/russian-ca/refresh", post(oauth::refresh_russian_ca))
        .route("/admin/auth/{provider}", post(oauth::save))
        .route("/admin/auth/sber/certificate", post(oauth::save_sber_certificate)
            .layer(DefaultBodyLimit::max(crate::services::sber_identity::MAX_UPLOAD + 16_384)))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            auth::require_admin,
        ));

    let public_pages = Router::new()
        .route("/", get(catalog::home))
        .route("/catalog", get(catalog::catalog_list))
        .route("/catalog/{slug}", get(catalog::section))
        .route("/sitemap.xml", get(|axum::extract::State(state)| crate::i18n::sitemap(state, false)))
        .route("/robots.txt", get(|axum::extract::State(state)| async { crate::i18n::robots(state, false) }))
        .route("/api/v1/catalog/suggestions", get(search::suggest))
        .route("/api/v1/search/suggestions", get(search::suggest_all))
        .route("/api/v1/seller/modules/{id}", get(seller_api::get).patch(seller_api::patch)
            .layer(DefaultBodyLimit::max(262_144)))
        .route("/api/v1/seller/modules/{id}/releases", post(seller_api::upload)
            .layer(DefaultBodyLimit::max(downloads::MAX_UPLOAD + 280_000)))
        .route("/api/v1/seller/modules/{id}/purchases/{item}/messages", post(seller_api::message)
            .layer(DefaultBodyLimit::max(16_384)))
        .route("/docs-portal", get(docs_portal::redirect_to_docs))
        .route("/module/{slug}", get(catalog::module_detail))
        .route("/authors", get(catalog::authors_wall))
        .route("/forum", get(forum::index))
        .route("/forum/{category_slug}", get(forum::category))
        .route("/blog", get(blog::index))
        .route("/blog/{slug}", get(blog::detail))
        .route("/news", get(news::index))
        .route("/news/rss.xml", get(news::feed))
        .route("/news/{slug}", get(news::detail))
        .route("/legal/offer", get(legal::public_offer))
        .route("/legal/author-offer", get(legal::author_offer))
        .route("/legal/author-tax-memo", get(legal::author_tax_memo))
        .route("/legal/author-tariffs", get(legal::author_tariffs))
        .route("/legal/refund-policy", get(legal::refund_policy))
        .route("/legal/privacy", get(legal::privacy_policy))
        .layer(crate::delivery::public_compression());

    Router::new()
        .route(
            "/seller/media",
            post(media::upload_seller)
                .layer(DefaultBodyLimit::max(crate::services::media::MAX_INPUT)),
        )
        .route(
            "/catalog/ask",
            post(ai::ask).layer(DefaultBodyLimit::max(8_192)),
        )
        .route("/module/{slug}/reviews", post(catalog::post_review))
        .route(
            "/module/{slug}/reviews/{review_id}/reply",
            post(catalog::post_seller_reply),
        )
        .route(
            "/chat/messages",
            get(chat::list_homepage_chat).post(chat::post_homepage_chat),
        )
        .route("/chat/window", get(chat::window))
        .route(
            "/messages/module/{module_id}",
            get(messages::open_module_dm).post(messages::send_module_dm),
        )
        .route(
            "/checkout/{slug}",
            get(payments::checkout).post(payments::submit),
        )
        .route("/checkout/demo/{id}", get(payments::result))
        .route(
            "/admin/login",
            get(auth::login_page)
                .post(auth::login_password)
                .layer(DefaultBodyLimit::max(8_192)),
        )
        .route("/admin/passkey", get(auth::passkey_page))
        .route(
            "/admin/passkey/start",
            post(auth::passkey_start).layer(DefaultBodyLimit::max(8_192)),
        )
        .route(
            "/admin/passkey/finish",
            post(auth::passkey_finish).layer(DefaultBodyLimit::max(65_536)),
        )
        .route(
            "/auth/login",
            get(customer::login)
                .post(customer::login_post)
                .layer(DefaultBodyLimit::max(8_192)),
        )
        .route("/auth/logout", post(customer::logout))
        .route(
            "/auth/register",
            get(customer::register)
                .post(customer::register_post)
                .layer(DefaultBodyLimit::max(8_192)),
        )
        .route(
            "/auth/forgot",
            get(customer::forgot)
                .post(customer::forgot_post)
                .layer(DefaultBodyLimit::max(8_192)),
        )
        .route(
            "/auth/email",
            get(customer::email_form)
                .post(customer::email_finish)
                .layer(DefaultBodyLimit::max(8_192)),
        )
        .route(
            "/auth/{provider}",
            post(oauth::start).layer(DefaultBodyLimit::max(8_192)),
        )
        .route("/auth/{provider}/callback", get(oauth::callback))
        .route("/account", get(customer::account))
        .route("/account/orders/{id}/documents/{document}", get(elba::download))
        .route("/account/orders/{id}", get(cloud_checkout::order).post(cloud_checkout::pay_link))
        .route(
            "/account/email",
            post(customer::add_email).layer(DefaultBodyLimit::max(8_192)),
        )
        .route(
            "/account/confirm",
            post(customer::confirm).layer(DefaultBodyLimit::max(8_192)),
        )
        .route("/account/oauth/{provider}/unlink", post(oauth::unlink))
        .route("/webhooks/cloudpayments/{event}",post(cloud_checkout::webhook).layer(DefaultBodyLimit::max(32_768)))
        .route("/webhooks/cloudpayments/receipt", post(cloud_checkout::cloud_checks_webhook).layer(DefaultBodyLimit::max(64_000)))
        .route("/webhooks/cloudkassir/receipt", post(cloud_checkout::fiscal_webhook).layer(DefaultBodyLimit::max(64_000)))
        .route("/webhooks/yookassa", post(payments::webhook_unavailable))
        .route("/seller/agreements", get(esignature::index).post(esignature::create))
        .route("/seller/agreements/{id}/document", get(esignature::download))
        .route("/seller/agreements/{id}/scan", post(esignature::upload_scan).layer(DefaultBodyLimit::max(8_400_000)))
        .route("/seller/agreements/{id}/signature/{kind}", post(esignature::upload_signature).layer(DefaultBodyLimit::max(2_110_000)))
        .route("/seller/agreements/{id}/diadoc", post(esignature::request_diadoc))
        .route("/seller/agreements/{id}/code", post(esignature::email_proof).layer(DefaultBodyLimit::max(2048)))
        .route("/seller/agreements/{id}/confirm", post(esignature::confirm_email_proof).layer(DefaultBodyLimit::max(2048)))

        .route("/seller/modules", get(seller_products::list))
        .route("/seller/messages", get(messages::seller_inbox))
        .route("/seller/messages/{thread}", get(messages::seller_thread).post(messages::seller_reply))
        .route("/seller/messages/{thread}/assist", post(messages::seller_assist).layer(DefaultBodyLimit::max(24_000)))
        .route("/messages/module/{module_id}/assist", post(messages::buyer_assist).layer(DefaultBodyLimit::max(24_000)))
        .route("/seller/modules/new", get(seller_products::new).post(seller_products::create))
        .route("/seller/modules/{id}", get(seller_products::edit).post(seller_products::update))
        .route("/seller/modules/{id}/rules", post(seller_products::save_rule))
        .route("/seller/modules/{id}/gallery", post(seller_products::save_gallery))
        .route("/seller/modules/{id}/preview", post(seller_products::preview))
        .route("/seller/modules/{id}/integrations", get(seller_integrations::settings).post(seller_integrations::change)
            .layer(DefaultBodyLimit::max(16_384)))
        .route("/seller/integrations/php", get(seller_integrations::php))
        .route("/seller/modules/{id}/releases", post(downloads::upload).layer(DefaultBodyLimit::max(downloads::MAX_UPLOAD + 16_384)))
        .route("/module/{slug}/download/{file}", get(downloads::download))
        .route(
            "/seller/modules/{id}/docs",
            get(seller::docs_editor).post(seller::save_doc_page),
        )
        .route("/seller/modules/{id}/docs/preview", post(seller::preview_doc_page))
        .route("/seller/finance", get(seller::finance_dashboard))
        .route(
            "/contact-admin",
            get(legal::contact_admin_page).post(legal::submit_admin_ticket),
        )
        .route("/legal/consent", post(legal::record_consent))
        .route(
            "/legal/delete-personal-data",
            post(legal::request_data_deletion),
        )
        .route("/lang/{code}", post(catalog::switch_language))
        .merge(admin_routes)
        .merge(public_pages)
        .with_state(state)
}
