pub(crate) mod npd;
pub(crate) mod staff_email;
mod activity;
mod alice;
mod payouts;
mod payout_treasury;
mod payout_statements;
pub(crate) mod payout_statement_sync;
mod payout_reports;
mod payout_review;
mod alternatives;
mod bank_events;
mod bank_trials;
pub mod admin;
pub(crate) mod author_applications;
pub mod ai;
pub mod auth;
mod admin_access;
pub mod blog;
mod brand;
pub mod catalog;
mod reviews;
mod categories;
pub mod chat;
pub mod chat_bridge;
pub(crate) mod cloud_checkout;
mod cloud_refunds;
pub(crate) mod customer;
mod email_access;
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
pub(crate) mod promotion;
mod search;
pub mod seller;
mod seller_api;
mod seller_integrations;
mod seller_products;
mod downloads;
mod elba;
mod esignature;
mod session;
pub(crate) mod vitals;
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
        .route("/admin/authors/applications", get(author_applications::queue))
        .route("/admin/authors/applications/{id}", post(author_applications::decide).layer(DefaultBodyLimit::max(8192)))
        .route("/admin/health", get(crate::monitor::admin::journal))
        .route("/admin/health/settings", get(crate::monitor::admin::configure).post(crate::monitor::admin::save).layer(DefaultBodyLimit::max(8192)))
        .route("/admin/health/settings/test", post(crate::monitor::admin::test_mail))
        .route("/admin", get(admin::dashboard))
        .route("/admin/settings", get(admin::settings))
        .route("/admin/promotion", get(promotion::index))
        .route("/admin/promotion/{tab}", get(promotion::tab))
        .route("/admin/promotion/connect/{provider}", post(promotion::connect).layer(DefaultBodyLimit::max(4096)))
        .route("/admin/promotion/yandex-code/{provider}", post(promotion::yandex_code).layer(DefaultBodyLimit::max(2048)))
        .route("/admin/promotion/action", post(promotion::action).layer(DefaultBodyLimit::max(4096)))
        .route("/admin/promotion/value/settings", post(promotion::value_settings).layer(DefaultBodyLimit::max(2048)))
        .route("/admin/promotion/value/cost", post(promotion::value_cost).layer(DefaultBodyLimit::max(2048)))
        .route("/admin/promotion/preferences", post(promotion::preferences).layer(DefaultBodyLimit::max(2048)))
        .route("/admin/promotion/search-options", post(promotion::search_options).layer(DefaultBodyLimit::max(2048)))
        .route("/admin/promotion/alice", post(promotion::import_alice).layer(DefaultBodyLimit::max(256_000)))
        .route("/admin/promotion/alice/test", get(promotion::alice_probe))
        .route("/admin/promotion/direct/{id}", post(promotion::rule).layer(DefaultBodyLimit::max(4096)))
        .route("/admin/settings/search", post(admin::save_search).layer(DefaultBodyLimit::max(2048)))
        .route("/admin/esignature/settings/consents", get(admin::agreements_consents))
        .route("/admin/brand", get(brand::editor).post(brand::save).layer(DefaultBodyLimit::max(16_384)))
        .route("/admin/payouts",get(payouts::admin))
        .route("/admin/payouts/npd-register",get(npd::admin).post(npd::open))
        .route("/admin/payouts/npd-register/close",post(npd::close))
        .route("/admin/payouts/npd-register/fund",post(npd::fund))
        .route("/admin/payouts/npd-register/refund",post(npd::bank_refund))
        .route("/admin/payouts/npd-register/refund-date",post(npd::date_refund))
        .route("/admin/payouts/npd-register/evidence",post(npd::fns))
        .route("/admin/payouts/notifications",get(payout_review::notices))
        .route("/admin/payouts/notifications/{id}/read",post(payout_review::read))
        .route("/admin/payouts/{id}/approve",post(payout_review::approve))
        .route("/admin/payouts/npd/evidence",post(payout_review::evidence))
        .route("/admin/payouts/settings",post(payouts::save))
        .route("/admin/payouts/accounts",post(payouts::account))
        .route("/admin/payouts/beneficiaries",post(payouts::beneficiary))
        .route("/admin/payouts/credits",post(payouts::credit))
        .route("/admin/payouts/recipient",post(payout_treasury::recipient))
        .route("/admin/payouts/npd",post(payouts::npd))
        .route("/admin/payouts/statements",post(payout_statements::import).layer(DefaultBodyLimit::max(4*1024*1024)))
        .route("/admin/payouts/reports",post(payout_reports::publish))
        .route("/admin/payouts/{id}/archive",post(payout_treasury::archive).layer(DefaultBodyLimit::max(128*1024)))
        .route("/admin/payouts/reserve",post(payout_treasury::reserve))
        .route("/admin/payouts/{id}/draft",post(payout_treasury::bank_draft))
        .route("/admin/payouts/{id}/event",post(payout_treasury::event))
        .route("/admin/payouts/{id}/export",post(payout_treasury::export))
        .route("/admin/payouts/{id}/statement",post(payout_treasury::statement))
        .route("/admin/payouts/trials",post(payouts::trial))
        .route("/admin/payouts/trials/{id}",post(payouts::act))
        .route("/admin/elba", get(elba::editor))
        .route("/admin/elba/connect", post(elba::connect))
        .route("/admin/elba/policies", post(elba::policies))
        .route("/admin/elba/fiscal", post(elba::fiscal))
        .route("/admin/elba/modules/{module}", post(elba::profile))
        .route("/admin/elba/documents/{id}", post(elba::action))
        .route("/admin/elba/documents/{id}/cancel",post(elba::cancel_invoice))
        .route("/admin/elba/documents/{id}/pdf", post(elba::attach_pdf).layer(DefaultBodyLimit::max(elba::PDF_LIMIT+16_384)))
        .route("/admin/elba/orders/{id}/reconcile", post(elba::recheck))
        .route("/admin/alternatives", get(alternatives::index).post(alternatives::settings))
        .route("/admin/categories", get(categories::editor).post(categories::create))
        .route("/admin/categories/{id}", post(categories::update))
        .route("/admin/modules", get(seller_products::list))
        .route("/admin/modules/video-preview", post(seller_products::video_lookup))
        .route("/admin/modules/new", get(seller_products::new).post(seller_products::create))
        .route("/admin/modules/{id}/alternatives", get(alternatives::editor).post(alternatives::save))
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
        .route("/admin/chat/messengers/{provider}/{id}/retry",post(chat_bridge::retry))
        .route("/admin/chat/messengers/{provider}",post(chat_bridge::configure).layer(DefaultBodyLimit::max(4096)))
        .route("/admin/chat", get(chat::admin_chat).post(chat::save_chat))
        .route("/admin/chat/{id}/hide", post(chat::hide_message))
        .route("/admin/chat/archive", post(chat::archive))
        .route("/admin/chat/archives/{id}/restore", post(chat::restore))
        .route("/admin/messages", get(messages::inbox))
        .route(
            "/admin/messages/{thread}",
            get(messages::admin_thread).post(messages::reply),
        )
        .route("/admin/payments/acquiring/test",post(bank_trials::check))
        .route("/admin/payments/acquiring",post(payments::acquiring))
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
        .route("/admin/security/password",post(auth::confirm_password).layer(DefaultBodyLimit::max(8192)))
        .route("/admin/security/social/confirm",post(oauth::confirm_staff_link))
        .route("/admin/security/social/{provider}/unlink",post(oauth::unlink_staff))
        .route("/admin/security", get(auth::security))
        .route("/admin/security/email",post(staff_email::request).layer(DefaultBodyLimit::max(2048)))
        .route("/admin/security/email/confirm",post(staff_email::confirm).layer(DefaultBodyLimit::max(2048)))
        .route("/admin/security/verify", post(admin_access::verify))
        .route("/admin/security/administrators", get(admin_access::list).post(admin_access::create).layer(DefaultBodyLimit::max(4096)))
        .route("/admin/security/administrators/{id}", post(admin_access::change).layer(DefaultBodyLimit::max(4096)))
        .route("/admin/security/add-key", post(auth::add_key))
        .route("/admin/auth", get(oauth::settings))
        .route("/admin/auth/email-domains", post(email_access::save_domains).layer(DefaultBodyLimit::max(16_384)))
        .route("/admin/auth/russian-ca/refresh", post(oauth::refresh_russian_ca))
        .route("/admin/auth/{provider}", post(oauth::save))
        .route("/admin/auth/sber/certificate", post(oauth::save_sber_certificate)
            .layer(DefaultBodyLimit::max(crate::services::sber_identity::MAX_UPLOAD + 16_384)))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            auth::require_admin,
        ));

    let public_pages = Router::new()
        .route("/api/v1/promotion/config", get(promotion::config))
        .route("/api/v1/promotion/choice", post(promotion::choice).layer(DefaultBodyLimit::max(2048)))
        .route("/api/v1/promotion/attribution", post(promotion::capture).layer(DefaultBodyLimit::max(2048)))
        .route("/", get(catalog::home))
        .route("/catalog", get(catalog::catalog_list))
        .route("/catalog/{slug}", get(catalog::section))
        .route("/indexnow-key.txt", get(crate::i18n::indexnow_key))
        .route("/sitemap.xml", get(|axum::extract::State(state), headers| crate::i18n::sitemap(state, false, headers)))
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
        .route("/module/{slug}/reviews/{anchor}", get(catalog::watch_review))
        .route("/authors", get(catalog::authors_wall))
        .route("/forum", get(forum::index))
        .route("/forum/{category_slug}", get(forum::category))
        .route("/forum/new", get(forum::compose).post(forum::create))
        .route("/forum/preview",post(forum::preview))
        .route("/forum/{category}/{slug}",get(forum::topic).post(forum::reply))
        .route("/forum/{category}/{slug}/join",get(forum::join))
        .route("/forum/{category}/{slug}/solution",post(forum::solution))
        .route("/forum/{category}/{slug}/report",post(forum::report))
        .route("/forum/{category}/{slug}/answers/{post}",get(forum::permalink))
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
        .route("/admin/promotion/oauth/{provider}", get(promotion::callback))
        .route("/webhooks/yandex-alice", post(alice::talk).layer(DefaultBodyLimit::max(16_384)))
        .route(
            "/seller/media",
            post(media::upload_seller)
                .layer(DefaultBodyLimit::max(crate::services::media::MAX_INPUT)),
        )
        .route(
            "/catalog/ask",
            post(ai::ask).layer(DefaultBodyLimit::max(8_192)),
        )
        .route("/module/{slug}/reviews", post(reviews::post).layer(DefaultBodyLimit::max(16_384)))
        .route(
            "/module/{slug}/reviews/{review_id}/reply",
            post(reviews::reply).layer(DefaultBodyLimit::max(16_384)),
        )
        .route(
            "/chat/messages",
            get(chat::list_homepage_chat).post(chat::post_homepage_chat),
        )
        .route("/chat/images",post(media::upload_chat).layer(DefaultBodyLimit::max(crate::services::media::MAX_INPUT)))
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
        .route("/admin/security/email/confirm", get(staff_email::page))
        .route("/admin/access", get(admin_access::accept_page).post(admin_access::accept).layer(DefaultBodyLimit::max(16384)))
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
        .route("/auth/email-login", get(email_access::login_page).post(email_access::request_login).layer(DefaultBodyLimit::max(4096)))
        .route("/auth/social-email", get(email_access::social_page).post(email_access::request_social).layer(DefaultBodyLimit::max(4096)))
        .route("/auth/email-confirm", get(email_access::confirmation).post(email_access::confirm).layer(DefaultBodyLimit::max(4096)))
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
        .route("/authors/apply", get(author_applications::page).post(author_applications::apply).layer(DefaultBodyLimit::max(16384)))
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
        .route("/webhooks/community/{provider}",post(chat_bridge::receive).layer(DefaultBodyLimit::max(256_000)))
        .route("/webhooks/banks/{stream}",post(bank_events::receive).layer(DefaultBodyLimit::max(64_000)))
        .route("/webhooks/cloudpayments/{event}",post(cloud_checkout::webhook).layer(DefaultBodyLimit::max(32_768)))
        .route("/webhooks/cloudpayments/receipt", post(cloud_checkout::cloud_checks_webhook).layer(DefaultBodyLimit::max(64_000)))
        .route("/webhooks/npd-kkt/receipt", post(npd::receipt).layer(DefaultBodyLimit::max(64_000)))
        .route("/webhooks/cloudkassir/receipt", post(cloud_checkout::fiscal_webhook).layer(DefaultBodyLimit::max(64_000)))
        .route("/webhooks/yookassa", post(payments::webhook_unavailable))
        .route("/seller/agreements", get(esignature::index).post(esignature::create))
        .route("/seller/agreements/{id}/document", get(esignature::download))
        .route("/seller/agreements/{id}/scan", post(esignature::upload_scan).layer(DefaultBodyLimit::max(8_400_000)))
        .route("/seller/agreements/{id}/signature/{kind}", post(esignature::upload_signature).layer(DefaultBodyLimit::max(2_110_000)))
        .route("/seller/agreements/{id}/diadoc", post(esignature::request_diadoc))
        .route("/seller/agreements/{id}/code", post(esignature::email_proof).layer(DefaultBodyLimit::max(2048)))
        .route("/seller/agreements/{id}/confirm", post(esignature::confirm_email_proof).layer(DefaultBodyLimit::max(2048)))

        .route("/seller/modules", get(activity::overview))
        .route("/seller/modules/{id}/statistics",get(activity::module))
        .route("/seller/messages", get(messages::seller_inbox))
        .route("/seller/messages/{thread}", get(messages::seller_thread).post(messages::seller_reply))
        .route("/seller/messages/{thread}/assist", post(messages::seller_assist).layer(DefaultBodyLimit::max(24_000)))
        .route("/messages/module/{module_id}/assist", post(messages::buyer_assist).layer(DefaultBodyLimit::max(24_000)))
        .route("/seller/modules/video-preview", post(seller_products::video_lookup))
        .route("/seller/modules/new", get(seller_products::new).post(seller_products::create))
        .route("/seller/modules/{id}/alternatives", get(alternatives::editor).post(alternatives::save))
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
        .route("/seller/payouts",get(payouts::author))
        .route("/seller/payouts/npd",get(npd::author))
        .route("/seller/payouts/npd/export/{month}",get(npd::export))
        .route("/seller/payouts/reports/{id}",post(payout_reports::decide))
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
        .merge(Router::new()
            .route("/admin/forum",get(forum::admin::editor).post(forum::admin::moderate))
            .route_layer(middleware::from_fn_with_state(state.clone(),forum::admin::require_moderation)))
        .merge(admin_routes)
        .merge(public_pages)
        .with_state(state)
}
