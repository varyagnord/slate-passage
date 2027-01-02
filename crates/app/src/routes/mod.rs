mod module_cards;
pub(crate) mod sales;
pub(crate) mod fiscal_review;
pub(crate) mod mspos;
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
#[cfg(test)]
mod renewal_transport;
pub mod admin;
pub(crate) mod admin_ai_growth;
pub(crate) mod admin_modules;
pub(crate) mod admin_storage;
pub(crate) mod pwa_push;
pub(crate) mod author_applications;
pub(crate) mod author_notifications;
pub(crate) mod autopublish;
pub(crate) mod distribution;
pub mod ai;
pub mod text_routes;
pub mod auth;
mod admin_access;
mod release_lab;
mod release_policy;
pub mod blog;
mod blog_art;
pub(crate) mod ecosystem;
mod editorial;
pub(crate) mod growth_program;
mod brand;
pub mod catalog;
pub mod exchange;
mod exchange_brief;
pub(crate) mod exchange_cards;
mod agent_transfer;
mod settlement;
pub(crate) mod finance;
mod avatar;
mod reviews;
mod categories;
pub mod chat;
pub mod guardian;
pub mod chat_bridge;
pub(crate) mod cloud_checkout;
mod basket;
pub(crate) mod favorites;
mod cloud_refunds;
mod cp_credits;
pub(crate) mod customer;
mod email_access;
pub mod docs_portal;
mod docs_help;
pub mod forum;
pub mod legal;
pub mod media;
pub mod messages;
pub(crate) mod news;
mod oauth;
pub mod payments;
pub mod presentation;
pub(crate) mod promotion;
mod search;
pub mod seller;
mod seller_api;
mod seller_integrations;
mod seller_products;
pub(crate) mod transfers;
mod live_catalog;
mod vcs_sync;
mod downloads;
mod elba;
mod esignature;
pub(crate) mod session;
pub(crate) mod vitals;
pub(crate) mod video_gateway;
pub(crate) mod editorial_ai;
pub(crate) mod licensing_hub;
pub(crate) mod subscriptions;
pub(crate) mod visitor;
pub(crate) mod writing;

use crate::state::AppState;
use axum::{
    Router,
    extract::DefaultBodyLimit,
    middleware,
    routing::{get, patch, post, put},
};

pub fn main_router(state: AppState) -> Router {
    let admin_routes = Router::new()
        .route("/admin/authors/applications", get(author_applications::queue))
        .route("/admin/authors/applications/{id}", post(author_applications::decide).layer(DefaultBodyLimit::max(8192)))
        .route("/admin/health", get(crate::monitor::admin::journal))
        .route("/admin/health/settings", get(crate::monitor::admin::configure).post(crate::monitor::admin::save).layer(DefaultBodyLimit::max(8192)))
        .route("/admin/health/settings/test", post(crate::monitor::admin::test_mail))
        .route("/admin/health/cache/purge", post(crate::monitor::admin::purge_cache))
        .route("/admin", get(admin::dashboard))
        .route("/admin/nav-counts", get(admin::nav_counts))
        .route("/admin/settings", get(admin::settings))
        .route("/admin/storage", get(admin_storage::index))
        .route("/admin/storage/policy", post(admin_storage::save_policy).layer(DefaultBodyLimit::max(4096)))
        .route("/admin/storage/targets", post(admin_storage::upsert_target).layer(DefaultBodyLimit::max(16_384)))
        .route("/admin/storage/targets/{id}/test", post(admin_storage::test_target).layer(DefaultBodyLimit::max(1024)))
        .route("/admin/storage/targets/{id}/toggle", post(admin_storage::toggle_target).layer(DefaultBodyLimit::max(1024)))
        .route("/admin/storage/targets/{id}/delete", post(admin_storage::delete_target).layer(DefaultBodyLimit::max(1024)))
        .route("/admin/storage/sync/run", post(admin_storage::run_sync).layer(DefaultBodyLimit::max(1024)))
        .route("/admin/storage/backup/run", post(admin_storage::run_backup).layer(DefaultBodyLimit::max(1024)))
        .route("/admin/storage/replicas/retry-failed", post(admin_storage::retry_failed).layer(DefaultBodyLimit::max(1024)))
        .route("/admin/announcements", get(pwa_push::admin_index))
        .route("/admin/announcements/create", post(pwa_push::admin_create_announcement).layer(DefaultBodyLimit::max(8192)))
        .route("/admin/announcements/{id}/toggle", post(pwa_push::admin_toggle_announcement).layer(DefaultBodyLimit::max(1024)))
        .route("/admin/announcements/{id}/broadcast", post(pwa_push::admin_broadcast_announcement).layer(DefaultBodyLimit::max(1024)))
        .route("/admin/announcements/{id}/delete", post(pwa_push::admin_delete_announcement).layer(DefaultBodyLimit::max(1024)))
        .route("/admin/announcements/push-settings", post(pwa_push::admin_save_push_settings).layer(DefaultBodyLimit::max(4096)))
        .route("/admin/announcements/vapid/rotate", post(pwa_push::admin_rotate_vapid).layer(DefaultBodyLimit::max(1024)))
        .route("/admin/settings/screenshots", post(admin::save_screenshot_settings).layer(DefaultBodyLimit::max(1024)))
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
        .route("/admin/brand/ai/generate", post(brand::ai_generate).layer(DefaultBodyLimit::max(4096)))
        .route("/admin/brand/ai/draft/{id}/discard", post(brand::ai_discard).layer(DefaultBodyLimit::max(1024)))
        .route("/admin/brand/ai/draft/{id}/save", post(brand::ai_save).layer(DefaultBodyLimit::max(4096)))
        .route("/admin/brand/saved/{id}/apply", post(brand::saved_apply).layer(DefaultBodyLimit::max(2048)))
        .route("/admin/brand/saved/{id}/delete", post(brand::saved_delete).layer(DefaultBodyLimit::max(1024)))
        .route("/admin/treasury",get(finance::dashboard).post(finance::import).layer(DefaultBodyLimit::max(2*1024*1024)))
        .route("/admin/treasury/project",post(finance::enroll_project))
        .route("/admin/treasury/reports",post(finance::receive_reports).layer(DefaultBodyLimit::max(8*1024*1024)))
        .route("/admin/treasury/destination",post(finance::change_destination))
        .route("/admin/treasury/compare",post(finance::compare).layer(DefaultBodyLimit::max(64*1024)))
        .route("/admin/treasury/refresh",post(finance::refresh))
        .route("/admin/treasury/register",get(finance::register))
        .route("/admin/treasury/export",get(finance::export))
        .route("/admin/treasury/review",post(finance::review))
        .route("/admin/treasury/estimate",post(finance::estimate))
        .route("/admin/payouts",get(payouts::admin))
        .route("/admin/payouts/npd-register",get(npd::admin).post(npd::open))
        .route("/admin/payouts/npd-register/close",post(npd::close))
        .route("/admin/payouts/npd-register/fund",post(npd::fund))
        .route("/admin/payouts/npd-register/refund",post(npd::bank_refund))
        .route("/admin/payouts/npd-register/refund-date",post(npd::date_refund))
        .route("/admin/payouts/npd-register/evidence",post(npd::fns))
        .route("/admin/payouts/notifications",get(payout_review::notices))
        .route("/admin/payouts/notifications/read-all",post(payout_review::read_all))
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
        .route("/admin/exchange", get(exchange::admin_index))
        .route("/admin/exchange/transfers",get(agent_transfer::editor).post(agent_transfer::save).layer(DefaultBodyLimit::max(4096)))
        .route("/admin/exchange/settings", post(exchange::admin_save_settings).layer(DefaultBodyLimit::max(8192)))
        .route("/admin/exchange/mandates/{id}/revoke", post(exchange_cards::revoke))
        .route("/admin/exchange/cards/{id}/approve", post(exchange_cards::approve).layer(DefaultBodyLimit::max(2048)))
        .route("/admin/exchange/cards/{id}/settle", post(exchange_cards::settle).layer(DefaultBodyLimit::max(2048)))
        .route("/admin/exchange/cards/{id}/refund", post(exchange_cards::refund))
        .route("/admin/exchange/disputes/{id}/resolve", post(exchange::admin_resolve_dispute).layer(DefaultBodyLimit::max(2048)))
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
        .route("/admin/module-imports", get(transfers::desk).post(transfers::review))
        .route("/admin/modules", get(admin_modules::hub))
        .route("/admin/modules/bulk", post(admin_modules::bulk_action).layer(DefaultBodyLimit::max(16384)))
        .route("/admin/modules/sla-settings", post(admin_modules::save_sla_settings).layer(DefaultBodyLimit::max(2048)))
        .route("/admin/modules/scan-pending", post(admin_modules::scan_pending_batch).layer(DefaultBodyLimit::max(1024)))
        .route("/admin/modules/video-preview", post(seller_products::video_lookup))
        .route("/admin/modules/new", get(seller_products::new).post(seller_products::create))
        .route("/admin/modules/{id}/manage", get(admin_modules::manage))
        .route("/admin/modules/{id}/drawer", get(admin_modules::drawer))
        .route("/admin/modules/{id}/moderate", post(admin_modules::moderate).layer(DefaultBodyLimit::max(8192)))
        .route("/admin/modules/{id}/merchandising", post(admin_modules::merchandising).layer(DefaultBodyLimit::max(4096)))
        .route("/admin/modules/{id}/commission", post(admin_modules::set_commission).layer(DefaultBodyLimit::max(4096)))
        .route("/admin/modules/{id}/trust-tier", post(admin_modules::set_trust_tier).layer(DefaultBodyLimit::max(4096)))
        .route("/admin/modules/{id}/transfer", post(admin_modules::transfer_owner).layer(DefaultBodyLimit::max(4096)))
        .route("/admin/modules/{id}/releases/{file_id}/download", get(admin_modules::download_release))
        .route("/admin/modules/{id}/releases/{release_id}/status", post(admin_modules::set_release_status).layer(DefaultBodyLimit::max(4096)))
        .route("/admin/modules/{id}/releases/{release_id}/rollback", post(admin_modules::rollback_release).layer(DefaultBodyLimit::max(4096)))
        .route("/admin/modules/{id}/releases/{release_id}/scan", post(admin_modules::scan_release).layer(DefaultBodyLimit::max(2048)))
        .route("/admin/modules/{id}/reviews/{review_id}/delete", post(admin_modules::delete_review).layer(DefaultBodyLimit::max(4096)))
        .route("/admin/modules/{id}/alternatives", get(alternatives::editor).post(alternatives::save))
        .route("/admin/modules/{id}", get(seller_products::edit).post(seller_products::update))
        .route("/admin/modules/{id}/rules", post(seller_products::save_rule))
        .route("/admin/modules/{id}/gallery", post(seller_products::save_gallery))
        .route("/admin/modules/{id}/docs", get(seller::docs_editor).post(seller::save_doc_page))
        .route("/admin/modules/{id}/docs/preview", post(seller::preview_doc_page))
        .route("/admin/modules/{id}/preview", post(seller_products::preview))
        .route("/admin/modules/{id}/access", post(subscriptions::save_access).layer(DefaultBodyLimit::max(4096)))
        .route("/admin/modules/{id}/support", post(subscriptions::support_variants).layer(DefaultBodyLimit::max(4096)))
        .route("/admin/modules/{id}/subscriptions", post(subscriptions::seller_upsert_plan).layer(DefaultBodyLimit::max(4096)))
        .route("/admin/modules/{id}/subscriptions/{plan_id}/toggle", post(subscriptions::seller_toggle_plan).layer(DefaultBodyLimit::max(1024)))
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
        .route("/admin/blog/desk",get(press::desk).post(press::save).layer(DefaultBodyLimit::max(4096)))
        .route("/admin/autopublish/vk",get(vk_desk::desk).post(vk_desk::reply).layer(DefaultBodyLimit::max(50000)))
        .route("/admin/specs",get(specs::desk).post(specs::add).layer(DefaultBodyLimit::max(4096)))
        .route("/admin/newsroom", get(newsroom::desk).post(newsroom::save).layer(DefaultBodyLimit::max(65536)))
        .route("/admin/newsroom/stream", get(newsroom::stream))
        .route("/admin/newsroom/mail", get(newsroom::inbox::desk).post(newsroom::inbox::save).layer(DefaultBodyLimit::max(65536)))
        .route("/admin/newsletter", get(newsletter::admin_desk))
        .route("/admin/newsletter/stream", get(newsletter::admin_stream))
        .route("/admin/newsletter/settings", post(newsletter::admin_save_settings).layer(DefaultBodyLimit::max(8192)))
        .route("/admin/newsletter/compose", post(newsletter::admin_compose).layer(DefaultBodyLimit::max(16_384)))
        .route("/admin/newsletter/issues/{id}/test", post(newsletter::admin_test_issue).layer(DefaultBodyLimit::max(1024)))
        .route("/admin/newsletter/issues/{id}/send", post(newsletter::admin_send_issue).layer(DefaultBodyLimit::max(1024)))
        .route("/admin/newsletter/issues/{id}/cancel", post(newsletter::admin_cancel_issue).layer(DefaultBodyLimit::max(1024)))
        .route("/admin/newsletter/subscribers/{id}/status", post(newsletter::admin_subscriber_status).layer(DefaultBodyLimit::max(1024)))
        .route("/admin/ops", get(maturity_v40::admin_ops))
        .route("/admin/ops/stream", get(maturity_v40::admin_ops_stream))
        .route("/admin/ops/maintenance", post(maturity_v40::admin_toggle_maintenance).layer(DefaultBodyLimit::max(1024)))
        .route("/admin/b2b", get(maturity_v40::admin_b2b))
        .route("/admin/b2b/match", post(maturity_v40::admin_b2b_match).layer(DefaultBodyLimit::max(4096)))
        .route("/admin/b2b/{id}/paid", post(maturity_v40::admin_b2b_mark_paid).layer(DefaultBodyLimit::max(1024)))
        .route("/admin/b2b/{id}/upd", post(maturity_v40::admin_b2b_update_upd).layer(DefaultBodyLimit::max(2048)))
        .route("/admin/promos", get(maturity_v40::admin_promos).post(maturity_v40::admin_create_promo).layer(DefaultBodyLimit::max(4096)))
        .route("/admin/bundles", post(maturity_v40::admin_create_bundle).layer(DefaultBodyLimit::max(4096)))
        .route("/admin/bundles/{id}/items", post(maturity_v40::admin_bundle_add_item).layer(DefaultBodyLimit::max(1024)))
        .route("/admin/bundles/{id}/items/{module_id}/remove", post(maturity_v40::admin_bundle_remove_item).layer(DefaultBodyLimit::max(1024)))
        .route("/admin/tickets", get(maturity_v40::admin_tickets))
        .route("/admin/tickets/{id}", get(maturity_v40::admin_ticket_detail))
        .route("/admin/tickets/{id}/reply", post(maturity_v40::admin_ticket_reply).layer(DefaultBodyLimit::max(16_384)))
        .route("/admin/audit", get(maturity_v40::admin_audit))
        .route("/admin/audit/export.csv", get(maturity_v40::admin_audit_csv))
        .route("/admin/ai/providers", post(text_routes::save).layer(DefaultBodyLimit::max(16384)))
        .route("/admin/ai/test", post(ai::test))
        .route("/admin/ai/reindex", post(ai::reindex))
        .route("/admin/ai-growth", get(admin_ai_growth::index))
        .route("/admin/ai-growth/tools/{tool}/config", post(admin_ai_growth::save_tool_config).layer(DefaultBodyLimit::max(4096)))
        .route("/admin/ai-growth/tools/{tool}/run", post(admin_ai_growth::trigger_tool).layer(DefaultBodyLimit::max(1024)))
        .route("/admin/ai-growth/proposals/{id}/apply", post(admin_ai_growth::apply_proposal).layer(DefaultBodyLimit::max(2048)))
        .route("/admin/ai-growth/proposals/{id}/reject", post(admin_ai_growth::reject_proposal).layer(DefaultBodyLimit::max(2048)))
        .route("/admin/ai-growth/proposals/{id}/rollback", post(admin_ai_growth::rollback_proposal).layer(DefaultBodyLimit::max(2048)))
        .route("/admin/ai-growth/experiments/{id}/conclude", post(admin_ai_growth::conclude_experiment).layer(DefaultBodyLimit::max(1024)))
        .route("/admin/ai-growth/watchlist", post(admin_ai_growth::save_watchlist).layer(DefaultBodyLimit::max(8192)))
        .route("/admin/ai-growth/watchlist/{id}/status", post(admin_ai_growth::update_watchlist_status).layer(DefaultBodyLimit::max(1024)))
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
        .route("/admin/notifications", get(author_notifications::admin_index))
        .route("/admin/notifications/channels/{provider}/toggle", post(author_notifications::admin_toggle).layer(DefaultBodyLimit::max(2048)))
        .route("/admin/notifications/channels/{provider}", post(author_notifications::admin_configure).layer(DefaultBodyLimit::max(4096)))
        .route("/admin/notifications/outbox/{id}/retry", post(author_notifications::admin_retry).layer(DefaultBodyLimit::max(1024)))
        .route("/admin/notifications/email-bridge", post(author_notifications::admin_configure_email_bridge).layer(DefaultBodyLimit::max(4096)))
        .route("/admin/autopublish", get(autopublish::admin_index))
        .route("/admin/autopublish/plan", get(distribution::index).post(distribution::update).layer(DefaultBodyLimit::max(2048)))
        .route("/admin/autopublish/outbox", get(autopublish::admin_outbox_partial))
        .route("/admin/autopublish/settings", post(autopublish::save_settings).layer(DefaultBodyLimit::max(8192)))
        .route("/admin/autopublish/channels", post(autopublish::upsert_channel).layer(DefaultBodyLimit::max(16_384)))
        .route("/admin/autopublish/channels/{id}/toggle", post(autopublish::toggle_channel).layer(DefaultBodyLimit::max(2048)))
        .route("/admin/autopublish/channels/{id}/delete", post(autopublish::delete_channel).layer(DefaultBodyLimit::max(1024)))
        .route("/admin/autopublish/routes", post(autopublish::add_route).layer(DefaultBodyLimit::max(4096)))
        .route("/admin/autopublish/routes/{id}/delete", post(autopublish::delete_route).layer(DefaultBodyLimit::max(1024)))
        .route("/admin/autopublish/outbox/{id}/reconcile", post(autopublish::reconcile).layer(DefaultBodyLimit::max(1024)))
        .route("/admin/autopublish/outbox/{id}/retry", post(autopublish::retry_outbox).layer(DefaultBodyLimit::max(1024)))
        .route("/admin/autopublish/outbox/{id}/cancel", post(autopublish::cancel_outbox).layer(DefaultBodyLimit::max(1024)))
        .route("/admin/autopublish/test/{id}", post(autopublish::test_channel).layer(DefaultBodyLimit::max(1024)))
        .route("/admin/autopublish/ws", get(autopublish::admin_ws))
        .route("/admin/editorial", get(editorial_ai::admin_index))
        .route("/admin/editorial/generate", post(editorial_ai::admin_generate).layer(DefaultBodyLimit::max(4096)))
        .route("/admin/editorial/drafts/{id}/decide", post(editorial_ai::admin_decide).layer(DefaultBodyLimit::max(8192)))
        .route("/admin/editorial/ws", get(editorial_ai::admin_ws))
        .route("/admin/video-gateway", get(video_gateway::admin_index))
        .route("/admin/video-gateway/queue", get(video_gateway::admin_queue_partial))
        .route("/admin/video-gateway/settings", post(video_gateway::admin_save_settings).layer(DefaultBodyLimit::max(8192)))
        .route("/admin/video-gateway/pools", post(video_gateway::admin_upsert_pool).layer(DefaultBodyLimit::max(8192)))
        .route("/admin/video-gateway/pools/{id}/toggle", post(video_gateway::admin_toggle_pool).layer(DefaultBodyLimit::max(2048)))
        .route("/admin/video-gateway/playlists", post(video_gateway::admin_add_playlist).layer(DefaultBodyLimit::max(4096)))
        .route("/admin/video-gateway/playlists/{id}/delete", post(video_gateway::admin_delete_playlist).layer(DefaultBodyLimit::max(1024)))
        .route("/admin/video-gateway/jobs/{id}/approve", post(video_gateway::admin_approve_job).layer(DefaultBodyLimit::max(4096)))
        .route("/admin/video-gateway/jobs/{id}/reject", post(video_gateway::admin_reject_job).layer(DefaultBodyLimit::max(4096)))
        .route("/admin/video-gateway/ws", get(video_gateway::ws_admin_jobs))
        .route("/admin/chat", get(chat::admin_chat).post(chat::save_chat))
        .route("/admin/chat/policy",post(guardian::settings)).route("/admin/chat/guard",post(guardian::moderate))
        .route("/admin/chat/{id}/hide", post(chat::hide_message))
        .route("/admin/chat/archive", post(chat::archive))
        .route("/admin/chat/archives/{id}/restore", post(chat::restore))
        .route("/admin/messages", get(messages::inbox))
        .route(
            "/admin/messages/{thread}",
            get(messages::admin_thread).post(messages::reply),
        )
        .route("/admin/payments/settlement",get(settlement::editor).post(settlement::save).layer(DefaultBodyLimit::max(4096)))
        .route("/admin/payments/acquiring/test",post(bank_trials::check))
        .route("/admin/payments/display",post(payments::display).layer(DefaultBodyLimit::max(1024)))
        .route("/admin/payments/sales",post(sales::change).layer(DefaultBodyLimit::max(2048)))
        .route("/admin/payments/fiscal",post(mspos::change).layer(DefaultBodyLimit::max(2048)))
        .route("/admin/payments/acquiring",post(payments::acquiring))
        .route("/admin/payments/support",get(subscriptions::stages).post(subscriptions::attest).layer(DefaultBodyLimit::max(4096)))
        .route("/admin/payments/subscriptions",get(subscriptions::admin_overview))
        .route("/admin/payments/subscriptions/policy",post(subscriptions::admin_save_policy).layer(DefaultBodyLimit::max(2048)))
        .route("/admin/payments/subscriptions/dispatch/{invoice_id}",post(subscriptions::admin_reconcile_dispatch).layer(DefaultBodyLimit::max(2048)))
        .route("/admin/payments/subscriptions/fiscal/{invoice_id}",post(subscriptions::admin_reconcile_fiscal).layer(DefaultBodyLimit::max(2048)))
        .route("/admin/payments/subscriptions/export.csv",get(subscriptions::admin_export_csv))
        .route("/admin/payments/journal", get(fiscal_review::show).post(fiscal_review::save).layer(DefaultBodyLimit::max(4096)))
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
        .route("/admin/blog/art/{id}", get(blog_art::status).post(blog_art::create).layer(DefaultBodyLimit::max(8192)))
        .route("/admin/blog/illustrations/{job}",get(blog_art::preview))
        .route("/admin/growth", get(editorial::growth))
        .route("/admin/growth/export.csv", get(growth_program::export_cohorts_csv))
        .route("/admin/authors/program50", get(growth_program::admin_program50))
        .route("/admin/authors/program50/direct", post(growth_program::update_direct_policy).layer(DefaultBodyLimit::max(1024)))
        .route("/admin/authors/program50/{id}/status", post(growth_program::update_program50_status).layer(DefaultBodyLimit::max(1024)))
        .route("/admin/authors/program50/{id}/update", post(growth_program::update_program50_terms).layer(DefaultBodyLimit::max(4096)))
        .route("/admin/autopublish/test-rollout", post(growth_program::admin_trigger_test_channel_rollout).layer(DefaultBodyLimit::max(1024)))
        .route("/admin/blog/plan", get(editorial::desk).post(editorial::update).layer(DefaultBodyLimit::max(8192)))
        .route("/admin/blog/rules", post(blog::save_rules).layer(DefaultBodyLimit::max(80_000)))
        .route("/admin/blog/adapt-external", post(blog::adapt_external).layer(DefaultBodyLimit::max(65_536)))
        .route("/admin/blog/drafts", post(blog::start_draft))
        .route("/admin/blog/drafts/edit", post(blog::save_draft))
        .route("/admin/blog/posts/{id}", post(blog::edit_post).layer(DefaultBodyLimit::max(262_144)))
        .route("/admin/blog/preview", post(blog::preview).layer(DefaultBodyLimit::max(262_144)))
        .route("/admin/blog/assist", post(writing::blog).layer(DefaultBodyLimit::max(64_000)))
        .route("/admin/blog/revise", post(writing::revise).layer(DefaultBodyLimit::max(90_000)))
        .route("/admin/logout", post(auth::logout))
        .route("/admin/security/password",post(auth::confirm_password).layer(DefaultBodyLimit::max(8192)))
        .route("/admin/security/social/confirm",post(oauth::confirm_staff_link))
        .route("/admin/security/social/{provider}/unlink",post(oauth::unlink_staff))
        .route("/admin/security", get(auth::security))
        .route("/admin/security/email",post(staff_email::request).layer(DefaultBodyLimit::max(2048)))
        .route("/admin/security/email/confirm",post(staff_email::confirm).layer(DefaultBodyLimit::max(2048)))
        .route("/admin/security/verify", post(admin_access::verify))
        .route("/admin/security/releases", get(release_policy::desk).post(release_policy::decide).layer(DefaultBodyLimit::max(4096)))
        .route("/admin/security/watermark", get(licensing_hub::admin_watermark_desk))
        .route("/admin/security/watermark/generate", post(licensing_hub::admin_watermark_generate).layer(DefaultBodyLimit::max(2048)))
        .route("/admin/security/watermark/import", post(licensing_hub::admin_watermark_import).layer(DefaultBodyLimit::max(2048)))
        .route("/admin/security/watermark/policy", post(licensing_hub::admin_watermark_policy).layer(DefaultBodyLimit::max(2048)))
        .route("/admin/security/watermark/enable-all", post(licensing_hub::admin_watermark_enable_all).layer(DefaultBodyLimit::max(1024)))
        .route("/admin/security/watermark/inspect", post(licensing_hub::admin_watermark_inspect_global).layer(DefaultBodyLimit::max(downloads::MAX_UPLOAD + 16_384)))
        .route("/admin/security/administrators", get(admin_access::list).post(admin_access::create).layer(DefaultBodyLimit::max(4096)))
        .route("/admin/security/administrators/{id}", post(admin_access::change).layer(DefaultBodyLimit::max(4096)))
        .route("/admin/security/add-key", post(auth::add_key))
        .route("/admin/auth", get(oauth::settings))
        .route("/admin/auth/email-domains", post(email_access::save_domains).layer(DefaultBodyLimit::max(16_384)))
        .route("/admin/auth/russian-ca/refresh", post(oauth::refresh_russian_ca))
        .route("/admin/auth/{provider}", post(oauth::save))
        .route("/admin/auth/sber/certificate", post(oauth::save_sber_certificate)
            .layer(DefaultBodyLimit::max(crate::services::sber_identity::MAX_UPLOAD + 16_384)))
        .route("/admin/oss-curator", get(oss_curator::admin_index))
        .route("/admin/oss-curator/watch", get(oss_watch::desk).post(oss_watch::change).layer(DefaultBodyLimit::max(16384)))
        .route("/admin/oss-curator/topics", get(oss_topics::get).post(oss_topics::change).layer(DefaultBodyLimit::max(65536)))
        .route("/admin/oss-curator/stream", get(oss_curator::admin_stream))
        .route("/admin/oss-curator/check", post(oss_curator::admin_check_candidate).layer(DefaultBodyLimit::max(32_768)))
        .route("/admin/oss-curator/publish", post(oss_curator::admin_publish_candidate).layer(DefaultBodyLimit::max(32_768)))
        .route("/admin/oss-curator/claims/{id}/decide", post(oss_curator::admin_decide_claim).layer(DefaultBodyLimit::max(2048)))
        .route("/admin/oss-curator/rejected", get(oss_curator::rejected_page))
        .route("/admin/oss-curator/autopilot/settings", post(oss_curator::admin_save_autopilot_settings).layer(DefaultBodyLimit::max(24576)))
        .route("/admin/oss-curator/autopilot/run-now", post(oss_curator::admin_run_autopilot_now).layer(DefaultBodyLimit::max(1024)))
        .route("/admin/oss-curator/covers",get(covers::list).post(covers::save).layer(DefaultBodyLimit::max(16384)))
        .route("/admin/oss-curator/covers/preview",post(covers::preview).layer(DefaultBodyLimit::max(8192)))
        .route("/admin/oss-curator/backgrounds",post(oss_card::add_background).layer(DefaultBodyLimit::max(2048)))
        .route("/admin/oss-curator/autopilot/drafts/{id}/card",get(oss_card::read).post(oss_card::save).layer(DefaultBodyLimit::max(98304)))
        .route("/admin/oss-curator/autopilot/drafts/{id}/card/generate",post(oss_card::generate).layer(DefaultBodyLimit::max(12288)))
        .route("/admin/oss-curator/autopilot/drafts/{id}/card/{cid}/{index}",get(oss_card::screen))
        .route("/admin/oss-curator/autopilot/drafts/{id}/publish", post(oss_curator::admin_publish_autopilot_draft).layer(DefaultBodyLimit::max(1024)))
        .route("/admin/oss-curator/autopilot/drafts/{id}/reject", post(oss_curator::admin_reject_autopilot_draft).layer(DefaultBodyLimit::max(4096)))
        .route("/admin/oss-curator/autopilot/blocklist/remove", post(oss_curator::admin_remove_blocklist_repo).layer(DefaultBodyLimit::max(2048)))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            auth::require_admin,
        ));

    let public_pages = Router::new()
        .route("/api/v1/locales/watch",get(crate::services::public_locales::watch::<false>))
        .route("/api/v1/promotion/config", get(promotion::config))
        .route("/api/v1/editorial/signal", post(editorial::signal).layer(DefaultBodyLimit::max(1024)))
        .route("/api/v1/promotion/choice", post(promotion::choice).layer(DefaultBodyLimit::max(2048)))
        .route("/api/v1/promotion/attribution", post(promotion::capture).layer(DefaultBodyLimit::max(2048)))
        .route("/", get(catalog::home))
        .route("/catalog", get(catalog::catalog_list))
        .route("/catalog/shelf", get(catalog::home_shelf_partial))
        .route("/catalog/newest", get(catalog::home_newest_partial))
        .route("/sse/storefront", get(catalog::storefront_sse))
        .route("/catalog/{slug}", get(catalog::section))
        .route("/integrations/{slug}", get(catalog::integration_hub))
        .route("/indexnow-key.txt", get(crate::i18n::indexnow_key))
        .route("/sitemap.xml", get(|axum::extract::State(state), headers| crate::i18n::sitemap(state, false, headers)))
        .route("/sitemaps/{section}", get(|axum::extract::State(state), axum::extract::Path(section), headers| crate::i18n::sitemap_section(state, false, section, headers)))
        .route("/llms.txt", get(|axum::extract::State(state), headers| crate::i18n::llms_txt(state, false, headers)))
        .route("/robots.txt", get(|axum::extract::State(state)| async { crate::i18n::robots(state, false) }))
        .route("/speculation-rules.json", get(crate::delivery::speculation_rules))
        .route("/manifest.webmanifest", get(pwa_push::manifest_webmanifest))
        .route("/sw.js", get(pwa_push::service_worker_js))
        .route("/offline", get(pwa_push::offline_page))
        .route("/api/v1/push/vapid-key", get(pwa_push::get_vapid_key))
        .route("/api/v1/writing/compose", post(writing::compose).layer(DefaultBodyLimit::max(20_000)))
        .route("/api/v1/catalog/cards", get(module_cards::cards))
        .route("/module-ref/{id}", get(module_cards::follow))
        .route("/api/v1/catalog/suggestions", get(search::suggest))
        .route("/api/v1/search/suggestions", get(search::suggest_all))
        .route("/api/v1/seller/modules/{id}", get(seller_api::get).patch(seller_api::patch)
            .layer(DefaultBodyLimit::max(262_144)))
        .route("/api/v1/seller/modules/{id}/release-bundle/{version}/candidates",post(seller_api::bundle::candidate).layer(DefaultBodyLimit::max(2 * downloads::MAX_UPLOAD + 600_000)))
        .route("/api/v1/seller/modules/{id}/release-bundle/{version}/candidates/{candidate}",get(seller_api::bundle::status))
        .route("/api/v1/seller/modules/{id}/release-bundle/{version}/candidates/{candidate}/{action}",post(seller_api::bundle::action))
        .route("/api/v1/seller/modules/{id}/release-bundle/{version}/image", post(seller_api::bundle::screenshot)
            .layer(DefaultBodyLimit::max(8 * 1024 * 1024)))
        .route("/api/v1/seller/modules/{id}/release-bundle/{version}/preview", post(seller_api::bundle::preview)
            .layer(DefaultBodyLimit::max(524288)))
        .route("/api/v1/seller/modules/{id}/release-bundle/{version}", get(seller_api::bundle::inspect).post(seller_api::bundle::publish)
            .layer(DefaultBodyLimit::max(2 * downloads::MAX_UPLOAD + 600_000)))
        .route("/api/v1/seller/modules/{id}/gallery", get(seller_api::gallery::get_gallery).put(seller_api::gallery::put_gallery)
            .layer(DefaultBodyLimit::max(65_536)))
        .route("/api/v1/seller/modules/{id}/gallery/images", post(seller_api::gallery::upload_image)
            .layer(DefaultBodyLimit::max(crate::services::media::MAX_INPUT + 131_072)))
        .route("/api/v1/seller/modules/{id}/gallery/images/{media_id}", patch(seller_api::gallery::patch_image).delete(seller_api::gallery::delete_image)
            .layer(DefaultBodyLimit::max(16_384)))
        .route("/api/v1/seller/modules/{id}/gallery/cover", put(seller_api::gallery::put_cover).delete(seller_api::gallery::delete_cover)
            .layer(DefaultBodyLimit::max(16_384)))
        .route("/api/v1/seller/modules/{id}/releases", get(seller_api::gallery::list_releases).post(seller_api::upload)
            .layer(DefaultBodyLimit::max(downloads::MAX_UPLOAD + 280_000)))
        .route("/api/v1/seller/modules/{id}/releases/{release_id}/activate", post(seller_api::gallery::activate_release)
            .layer(DefaultBodyLimit::max(4_096)))
        .route("/api/v1/seller/modules/{id}/purchases/{item}/messages", post(seller_api::message)
            .layer(DefaultBodyLimit::max(16_384)))
        .route("/api/v1/seller/subscriptions/{id}", get(subscriptions::api_seller_introspect_subscription))
        .route("/api/v1/license/verify", post(licensing_hub::api_verify_license).layer(DefaultBodyLimit::max(4096)))
        .route("/api/v1/license/activate", post(licensing_hub::api_verify_license).layer(DefaultBodyLimit::max(4096)))
        .route("/api/v1/license/check-update", post(licensing_hub::api_check_update).layer(DefaultBodyLimit::max(4096)))
        .route("/api/v1/connector/heartbeat", post(ecosystem::api_connector_heartbeat).layer(DefaultBodyLimit::max(4096)))
        .route("/api/v1/demand/watch", post(ecosystem::api_demand_watch).layer(DefaultBodyLimit::max(2048)))
        .route("/demand/watch", post(ecosystem::demand_watch_form).layer(DefaultBodyLimit::max(2048)))
        .route("/demand/unsubscribe/{token}", get(ecosystem::demand_unsubscribe_get).post(ecosystem::demand_unsubscribe_post))
        .route("/api/v1/recommendations", get(ecosystem::api_recommendations))
        .route("/docs-portal", get(docs_portal::redirect_to_docs))
        .route("/module/{slug}", get(catalog::module_detail))
        .route("/module/{slug}/live.json", get(catalog::module_detail))
        .route("/module/{slug}/reviews/{anchor}", get(catalog::watch_review))
        .route("/authors", get(catalog::authors_wall))
        .route("/authors/{slug}", get(catalog::author_profile))
        .route("/forum", get(forum::index))
        .route("/exchange", get(exchange::index))
        .route("/exchange/new", get(exchange::new_task_page))
        .route("/exchange/tasks/{slug}", get(exchange::task_detail))
        .route("/forum/new", get(forum::compose).post(forum::create))
        .route("/forum/preview", post(forum::preview))
        .route("/forum/suggest", get(forum::suggest))
        .route("/forum/{category_slug}", get(forum::category))
        .route("/forum/{category}/{slug}", get(forum::topic).post(forum::reply))
        .route("/forum/{category}/{slug}/join", get(forum::join))
        .route("/forum/{category}/{slug}/solution", post(forum::solution))
        .route("/forum/{category}/{slug}/vote", post(forum::vote))
        .route("/forum/{category}/{slug}/subscribe", post(forum::subscribe))
        .route("/forum/{category}/{slug}/posts/{post_id}/edit", post(forum::edit_post))
        .route("/forum/{category}/{slug}/report", post(forum::report))
        .route("/forum/{category}/{slug}/answers/{post}", get(forum::permalink))
        .route("/blog", get(blog::index))
        .route("/blog/{slug}", get(blog::detail))
        .route("/news", get(news::index))
        .route("/news/rss.xml", get(news::feed))
        .route("/news/dzen.xml", get(autopublish::dzen_feed))
        .route("/news/{slug}", get(news::detail))
        .route("/newsletter/subscribe", post(newsletter::subscribe).layer(DefaultBodyLimit::max(4096)))
        .route("/newsletter/me-bar", get(newsletter::me_bar))
        .route("/newsletter/confirm/{token}", get(newsletter::confirm))
        .route("/unsubscribe/newsletter/{token}", get(newsletter::unsubscribe_page).post(newsletter::unsubscribe_one_click).layer(DefaultBodyLimit::max(1024)))
        .route("/unsubscribe/newsletter/{token}/prefs", post(newsletter::update_public_prefs).layer(DefaultBodyLimit::max(4096)))
        .route("/status", get(maturity_v40::public_status))
        .route("/bundles", get(maturity_v40::bundles_index))
        .route("/api/v1/promos/quote", post(maturity_v40::quote_promo).layer(DefaultBodyLimit::max(2048)))
        .route("/api/v1/connector/updates", get(maturity_v40::connector_updates_json))
        .route("/api/internal/b2b-match", post(maturity_v40::internal_b2b_statement_match).layer(DefaultBodyLimit::max(4096)))
        .route("/legal/offer", get(legal::public_offer))
        .route("/legal/author-offer", get(legal::author_offer))
        .route("/legal/author-tax-memo", get(legal::author_tax_memo))
        .route("/legal/author-tariffs", get(legal::author_tariffs))
        .route("/legal/first-authors", get(legal::first_authors))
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
        .route("/module/{slug}/oss-claim", post(oss_curator::submit_public_claim).layer(DefaultBodyLimit::max(4096)))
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
        .route("/chat/action",post(guardian::action))
        .route("/chat/ws", get(chat::ws_homepage_chat))
        .route("/ws/live", get(messages::live_ws))
        .route("/messages/module/{module_id}/docs-search", get(messages::module_docs_search))
        .route(
            "/messages/module/{module_id}",
            get(messages::open_module_dm).post(messages::send_module_dm),
        )
        .route("/api/v1/messages/{id}/mute",post(messages::mute).layer(DefaultBodyLimit::max(256)))
        .route("/messages/file/{id}",get(messages::file))
        .route("/api/v1/messages/panel",get(messages::panel))
        .route("/messages/ws/{thread}", get(messages::ws_thread))
        .route(
            "/api/v1/exchange/ai-brief",
            get(exchange::ai_brief_preview)
                .post(exchange::ai_brief_preview)
                .layer(DefaultBodyLimit::max(8192)),
        )
        .route("/exchange/ws/feed", get(exchange::ws_exchange_feed))
        .route("/exchange/ws/tasks/{slug}", get(exchange::ws_exchange_task))
        .route("/exchange/ws/deals/{id}", get(exchange::ws_exchange_deal))
        .route("/exchange/tasks", post(exchange::create_task).layer(DefaultBodyLimit::max(5*1024*1024)))
        .route("/exchange/tasks/{slug}/preview/{position}", get(exchange_brief::preview))
        .route("/exchange/tasks/{slug}/bids", post(exchange::post_bid).layer(DefaultBodyLimit::max(16_384)))
        .route("/exchange/tasks/{slug}/accept", post(exchange::accept_bid).layer(DefaultBodyLimit::max(4096)))
        .route("/exchange/deals/{id}", get(exchange::deal_room))
        .route("/exchange/deals/{id}/dispute", post(exchange_cards::dispute).layer(DefaultBodyLimit::max(8192)))
        .route("/exchange/deals/{deal_id}/milestones/{milestone_id}/archive", get(exchange_cards::download))
        .route("/exchange/deals/{id}/pay", post(exchange_cards::pay))
        .route("/exchange/deals/{id}/messages", post(exchange::post_deal_message).layer(DefaultBodyLimit::max(16_384)))
        .route("/exchange/deals/{deal_id}/milestones/{milestone_id}/upload", post(exchange::upload_milestone_deliverable).layer(DefaultBodyLimit::max(52 * 1024 * 1024)))
        .route("/exchange/deals/{deal_id}/milestones/{milestone_id}/accept", post(exchange::accept_milestone).layer(DefaultBodyLimit::max(2048)))
        .route("/forum/ws/topics/{id}", get(forum::ws_topic))
        .route(
            "/checkout/{slug}",
            get(payments::checkout).post(payments::submit),
        )
        .route("/favorites", get(favorites::page))
        .route("/api/favorites", axum::routing::post(favorites::api).layer(DefaultBodyLimit::max(98304)))
        .route("/cart", get(basket::show).post(basket::place).layer(DefaultBodyLimit::max(32768)))
        .route("/api/v1/cart/sync", post(basket::sync_live).layer(DefaultBodyLimit::max(4096)))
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
        .route("/photos/{key}",get(avatar::show))
        .route("/profile/photo/{area}",get(avatar::editor).post(avatar::upload).layer(DefaultBodyLimit::max(5*1024*1024+16384)))
        .route("/profile/photo/{area}/delete",post(avatar::remove))
        .route("/account", get(customer::account))
        .route("/account/orders/ws/{id}", get(cloud_checkout::ws_order))
        .route("/account/orders/{id}/documents/{document}", get(elba::download))
        .route("/account/orders/{id}", get(cloud_checkout::order).post(cloud_checkout::pay_link))
        .route("/account/licenses/{id}/test-domain", post(customer::add_test_domain).layer(DefaultBodyLimit::max(2048)))
        .route("/account/licenses/{id}/assign-domain", post(licensing_hub::buyer_assign_domain).layer(DefaultBodyLimit::max(2048)))
        .route("/account/licenses/{id}/transfer", post(licensing_hub::buyer_request_transfer).layer(DefaultBodyLimit::max(4096)))
        .route("/account/subscriptions/{id}/state", post(subscriptions::buyer_change_state).layer(DefaultBodyLimit::max(1024)))
        .route("/account/subscriptions/{id}/renew", post(subscriptions::buyer_manual_renew).layer(DefaultBodyLimit::max(1024)))
        .route("/subscriptions/checkout/{plan_id}", get(subscriptions::checkout_page).post(subscriptions::checkout_submit).layer(DefaultBodyLimit::max(4096)))
        .route("/subscriptions/invoices/{id}", get(subscriptions::invoice_page))
        .route("/subscriptions/invoices/{id}/pay", post(subscriptions::invoice_pay).layer(DefaultBodyLimit::max(1024)))
        .route(
            "/account/email",
            post(customer::add_email).layer(DefaultBodyLimit::max(8_192)),
        )
        .route("/account/confirm", post(customer::confirm).layer(DefaultBodyLimit::max(8_192)))
        .route("/account/dm-email", post(customer::save_dm_email_pref).layer(DefaultBodyLimit::max(1024)))
        .route("/account/notifications", get(pwa_push::account_notifications))
        .route("/account/stores", get(ecosystem::account_stores).post(ecosystem::upsert_store).layer(DefaultBodyLimit::max(4096)))
        .route("/account/stores/{id}/delete", post(ecosystem::delete_store).layer(DefaultBodyLimit::max(512)))
        .route("/account/stores/{id}/connector-token", post(ecosystem::issue_connector_token).layer(DefaultBodyLimit::max(512)))
        .route("/account/stores/tokens/{id}/revoke", post(ecosystem::revoke_connector_token).layer(DefaultBodyLimit::max(512)))
        .route("/account/studio/create", post(ecosystem::create_studio).layer(DefaultBodyLimit::max(2048)))
        .route("/account/notifications/prefs", post(pwa_push::save_prefs).layer(DefaultBodyLimit::max(4096)))
        .route("/account/notifications/newsletter", post(newsletter::save_account_prefs).layer(DefaultBodyLimit::max(4096)))
        .route("/account/b2b-invoices", get(maturity_v40::account_b2b_invoices).post(maturity_v40::create_b2b_invoice).layer(DefaultBodyLimit::max(8192)))
        .route("/account/b2b-invoices/{id}/print", get(maturity_v40::print_b2b_invoice))
        .route("/account/b2b-invoices/{id}/pdf", get(maturity_v40::download_b2b_invoice_pdf))
        .route("/api/v1/b2b/inn-lookup", get(maturity_v40::b2b_inn_lookup))
        .route("/account/tickets", get(maturity_v40::account_tickets).post(maturity_v40::create_account_ticket).layer(DefaultBodyLimit::max(16_384)))
        .route("/account/tickets/{id}", get(maturity_v40::account_ticket_detail))
        .route("/account/tickets/{id}/reply", post(maturity_v40::account_ticket_reply).layer(DefaultBodyLimit::max(16_384)))
        .route("/account/updates", get(maturity_v40::account_updates))
        .route("/account/updates/{id}/read", post(maturity_v40::mark_update_read).layer(DefaultBodyLimit::max(1024)))
        .route("/account/notifications/read-all", post(pwa_push::mark_all_read).layer(DefaultBodyLimit::max(1024)))
        .route("/account/notifications/devices/{id}/revoke", post(pwa_push::revoke_device).layer(DefaultBodyLimit::max(1024)))
        .route("/api/v1/push/subscribe", post(pwa_push::subscribe_push).layer(DefaultBodyLimit::max(8192)))
        .route("/api/v1/push/unsubscribe", post(pwa_push::unsubscribe_push).layer(DefaultBodyLimit::max(4096)))
        .route("/api/v1/push/test", post(pwa_push::test_push).layer(DefaultBodyLimit::max(1024)))
        .route("/api/v1/notifications/panel", get(pwa_push::bell_panel))
        .route("/api/v1/notifications/read-all", post(pwa_push::mark_all_read).layer(DefaultBodyLimit::max(1024)))
        .route("/api/v1/notifications/{id}/read", post(pwa_push::mark_one_read).layer(DefaultBodyLimit::max(1024)))
        .route("/api/v1/notifications/{id}/dismiss", post(pwa_push::dismiss_one_notification).layer(DefaultBodyLimit::max(1024)))
        .route("/api/v1/announcements/{id}/dismiss", post(pwa_push::dismiss_announcement).layer(DefaultBodyLimit::max(512)))
        .route("/api/v1/announcements/{id}/click", post(pwa_push::click_announcement).layer(DefaultBodyLimit::max(512)))
        .route("/account/oauth/{provider}/unlink", post(oauth::unlink))
        .route("/webhooks/community/{provider}",post(chat_bridge::receive).layer(DefaultBodyLimit::max(256_000)))
        .route("/webhooks/editorial-art/claim", post(blog_art::claim))
        .route("/webhooks/editorial-art/result/{job}",post(blog_art::finish).layer(DefaultBodyLimit::max(2097152)))
        .route("/webhooks/author-notify/{provider}",post(author_notifications::webhook_receive).layer(DefaultBodyLimit::max(64_000)))
        .route("/webhooks/inbound-email", post(author_notifications::inbound_email_webhook).layer(DefaultBodyLimit::max(512_000)))
        .route("/webhooks/banks/{stream}",post(bank_events::receive).layer(DefaultBodyLimit::max(64_000)))
        .route("/webhooks/cloudpayments/{event}",post(cloud_checkout::webhook).layer(DefaultBodyLimit::max(32_768)))
        .route("/webhooks/cloudpayments/receipt", post(cloud_checkout::cloud_checks_webhook).layer(DefaultBodyLimit::max(64_000)))
        .route("/webhooks/mspos",post(mspos::exchange).layer(DefaultBodyLimit::max(4096)))
        .route("/webhooks/npd-kkt/receipt", post(npd::receipt).layer(DefaultBodyLimit::max(64_000)))
        .route("/webhooks/cloudkassir/receipt", post(cloud_checkout::fiscal_webhook).layer(DefaultBodyLimit::max(64_000)))
        .route("/webhooks/cloudpayments/subscriptions/{event}", post(subscriptions::cloudpayments_subscription_webhook).layer(DefaultBodyLimit::max(32_768)))
        .route("/webhooks/cloudkassir/subscription-receipt", post(subscriptions::cloudkassir_subscription_receipt_webhook).layer(DefaultBodyLimit::max(64_000)))
        .route("/webhooks/yookassa", post(payments::webhook_unavailable))
        .route("/seller/agreements", get(esignature::index).post(esignature::create))
        .route("/seller/agreements/{id}/document", get(esignature::download))
        .route("/seller/agreements/{id}/scan", post(esignature::upload_scan).layer(DefaultBodyLimit::max(8_400_000)))
        .route("/seller/agreements/{id}/signature/{kind}", post(esignature::upload_signature).layer(DefaultBodyLimit::max(2_110_000)))
        .route("/seller/agreements/{id}/diadoc", post(esignature::request_diadoc))
        .route("/seller/agreements/{id}/code", post(esignature::email_proof).layer(DefaultBodyLimit::max(2048)))
        .route("/seller/agreements/{id}/confirm", post(esignature::confirm_email_proof).layer(DefaultBodyLimit::max(2048)))

        .route("/seller/lab",get(release_lab::desk))
        .route("/seller/lab/{id}/screen/{name}",get(release_lab::screen))
        .route("/seller/lab/{id}/decision",post(release_lab::decide).layer(DefaultBodyLimit::max(256)))
        .route("/seller/modules", get(activity::overview))
        .route("/seller/modules/{id}/statistics",get(activity::module))
        .route("/seller/messages", get(messages::seller_inbox))
        .route("/seller/partner", get(maturity_v40::seller_partner))
        .route("/seller/partner/join", post(maturity_v40::seller_partner_join).layer(DefaultBodyLimit::max(1024)))
        .route("/seller/promos", get(maturity_v40::seller_promos).post(maturity_v40::create_seller_promo).layer(DefaultBodyLimit::max(4096)))
        .route("/seller/promos/{id}/toggle", post(maturity_v40::toggle_seller_promo).layer(DefaultBodyLimit::max(1024)))
        .route("/seller/tickets", get(maturity_v40::seller_tickets))
        .route("/seller/tickets/{id}", get(maturity_v40::seller_ticket_detail))
        .route("/seller/tickets/{id}/reply", post(maturity_v40::seller_ticket_reply).layer(DefaultBodyLimit::max(16_384)))
        .route("/seller/releases", get(maturity_v40::seller_releases))
        .route("/seller/releases/{id}/notify", post(maturity_v40::notify_release_buyers).layer(DefaultBodyLimit::max(16_384)))
        .route("/seller/notifications", get(author_notifications::seller_index))
        .route("/seller/notifications/status/{attempt}", get(author_notifications::link_status))
        .route("/seller/notifications/prefs", post(author_notifications::seller_save_prefs).layer(DefaultBodyLimit::max(4096)))
        .route("/seller/notifications/link/{provider}", post(author_notifications::seller_start_link).layer(DefaultBodyLimit::max(1024)))
        .route("/seller/notifications/unlink/{provider}", post(author_notifications::seller_unlink).layer(DefaultBodyLimit::max(1024)))
        .route("/seller/notifications/test/{provider}", post(author_notifications::seller_test).layer(DefaultBodyLimit::max(1024)))
        .route("/seller/videos", get(video_gateway::seller_index))
        .route("/seller/videos/jobs", get(video_gateway::seller_jobs_partial))
        .route("/seller/videos/upload", post(video_gateway::seller_upload).layer(DefaultBodyLimit::max(1025 * 1024 * 1024)))
        .route("/seller/videos/connect/vk", post(video_gateway::seller_connect_vk).layer(DefaultBodyLimit::max(8192)))
        .route("/seller/videos/disconnect/{provider}", post(video_gateway::seller_disconnect).layer(DefaultBodyLimit::max(1024)))
        .route("/ws/video-jobs", get(video_gateway::ws_user_jobs))
        .route("/seller/messages/templates", post(messages::save_seller_templates).layer(DefaultBodyLimit::max(16_384)))
        .route("/seller/messages/{thread}/docs-search", get(messages::seller_docs_search))
        .route("/seller/messages/{thread}", get(messages::seller_thread).post(messages::seller_reply))
        .route("/seller/messages/{thread}/assist", post(messages::seller_assist).layer(DefaultBodyLimit::max(24_000)))
        .route("/messages/module/{module_id}/assist", post(messages::buyer_assist).layer(DefaultBodyLimit::max(24_000)))
        .route("/seller/modules/video-preview", post(seller_products::video_lookup))
        .route("/seller/imports/proof", post(live_catalog::proof).layer(DefaultBodyLimit::max(1024)))
        .route("/seller/imports/live", post(live_catalog::preview).layer(DefaultBodyLimit::max(1024)))
        .route("/seller/imports/live-stream", post(live_catalog::preview_stream).layer(DefaultBodyLimit::max(1024)))
        .route("/seller/imports/checkpoint", get(live_catalog::checkpoint_status))
        .route("/seller/imports", get(transfers::history).post(transfers::submit).layer(DefaultBodyLimit::max(2 * 1024 * 1024)))
        .route("/seller/imports/claim-fragment", post(transfers::claim_fragment).layer(DefaultBodyLimit::max(2048)))
        .route("/seller/imports/proof-fragment", get(transfers::proof_fragment))
        .route("/seller/imports/history-fragment", get(transfers::history_fragment))
        .route("/seller/imports/concierge", get(transfers::concierge_list).post(transfers::concierge_create).layer(DefaultBodyLimit::max(4096)))
        .route("/seller/imports/concierge-fragment", get(transfers::concierge_fragment))
        .route("/seller/imports/vcs", get(vcs_sync::list).post(vcs_sync::upsert).layer(DefaultBodyLimit::max(4096)))
        .route("/seller/imports/vcs-fragment", get(vcs_sync::fragment))
        .route("/seller/imports/vcs/sync", post(vcs_sync::trigger_sync).layer(DefaultBodyLimit::max(1024)))
        .route("/seller/imports/vcs/docs-sync", post(vcs_sync::sync_docs_only).layer(DefaultBodyLimit::max(1024)))
        .route("/seller/imports/diff-apply", post(transfers::apply_diff).layer(DefaultBodyLimit::max(131_072)))
        .route("/seller/imports/en-link", post(transfers::link_en_translation).layer(DefaultBodyLimit::max(131_072)))
        .route("/seller/imports/enrich-draft", post(transfers::enrich_draft).layer(DefaultBodyLimit::max(131_072)))
        .route("/seller/imports/seo-rewrite", post(transfers::seo_rewrite).layer(DefaultBodyLimit::max(131_072)))
        .route("/seller/imports/seo-revert", post(transfers::seo_revert).layer(DefaultBodyLimit::max(2048)))
        .route("/webhooks/releases/{provider}/{hook_id}", post(vcs_sync::webhook).layer(DefaultBodyLimit::max(262_144)))
        .route("/webhooks/oss/{id}", post(oss_watch::hook).layer(DefaultBodyLimit::max(262144)))
        .route("/module/{slug}/oss-follow/{action}",post(oss_watch::follow))
        .route("/module/{slug}/compatibility.avif",get(oss_watch::badge))
        .route("/seller/transfer", get(seller_products::transfer_page))
        .route("/seller/transfer/domain", post(growth_program::seller_request_domain_verify).layer(DefaultBodyLimit::max(2048)))
        .route("/seller/transfer/funnel", post(growth_program::seller_record_transfer_funnel).layer(DefaultBodyLimit::max(2048)))
        .route("/seller/demand", get(ecosystem::seller_demand))
        .route("/seller/kb-drafts/{id}/approve", post(ecosystem::seller_approve_kb_draft).layer(DefaultBodyLimit::max(512)))
        .route("/seller/modules/new", get(seller_products::new).post(seller_products::create))
        .route("/seller/modules/{id}/alternatives", get(alternatives::editor).post(alternatives::save))
        .route("/seller/modules/{id}", get(seller_products::edit).post(seller_products::update))
        .route("/seller/modules/{id}/rules", post(seller_products::save_rule))
        .route("/seller/modules/{id}/gallery", post(seller_products::save_gallery))
        .route("/seller/modules/{id}/preview", post(seller_products::preview))
        .route("/seller/modules/{id}/integrations", get(seller_integrations::settings).post(seller_integrations::change)
            .layer(DefaultBodyLimit::max(16_384)))
        .route("/seller/modules/{id}/licensing", get(licensing_hub::seller_licensing_snippet))
        .route("/seller/modules/{id}/licensing/sdk.php", get(licensing_hub::seller_download_php_sdk))
        .route("/seller/modules/{id}/watermark-inspect", post(licensing_hub::seller_inspect_watermark).layer(DefaultBodyLimit::max(downloads::MAX_UPLOAD + 16_384)))
        .route("/seller/modules/{id}/access", post(subscriptions::save_access).layer(DefaultBodyLimit::max(4096)))
        .route("/seller/modules/{id}/support", post(subscriptions::support_variants).layer(DefaultBodyLimit::max(4096)))
        .route("/seller/modules/{id}/subscriptions", post(subscriptions::seller_upsert_plan).layer(DefaultBodyLimit::max(4096)))
        .route("/seller/modules/{id}/subscriptions/{plan_id}/toggle", post(subscriptions::seller_toggle_plan).layer(DefaultBodyLimit::max(1024)))
        .route("/seller/subscriptions", get(subscriptions::seller_dashboard))
        .route("/seller/subscriptions/export.csv", get(subscriptions::seller_export_csv))
        .route("/seller/integrations/php", get(seller_integrations::php))
        .route("/seller/modules/{id}/releases", post(downloads::upload).layer(DefaultBodyLimit::max(downloads::MAX_UPLOAD + 16_384)))
        .route("/module/{slug}/download/{file}", get(downloads::download))
        .route(
            "/seller/modules/{id}/docs",
            get(seller::docs_editor).post(seller::save_doc_page),
        )
        .route("/seller/modules/{id}/docs/preview", post(seller::preview_doc_page))
        .route("/seller/payouts",get(payouts::author).post(finance::request))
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
        .merge(
            Router::new()
                .route("/admin/forum", get(forum::admin::editor).post(forum::admin::moderate))
                .route("/admin/forum/ai/config", post(forum::admin::save_ai_config).layer(DefaultBodyLimit::max(8192)))
                .route("/admin/forum/ai/run", post(forum::admin::run_ai_now).layer(DefaultBodyLimit::max(1024)))
                .route("/admin/forum/ai/drafts/{id}/decide", post(forum::admin::decide_ai_draft).layer(DefaultBodyLimit::max(32_768)))
                .route("/admin/forum/cache/rebuild", post(forum::admin::rebuild_graph_and_cache).layer(DefaultBodyLimit::max(1024)))
                .route_layer(middleware::from_fn_with_state(state.clone(), forum::admin::require_moderation)),
        )
        .merge(admin_routes)
        .merge(public_pages)
        .layer(middleware::from_fn_with_state(state.clone(), crate::services::ops::maintenance_guard))
        .with_state(state)
}
pub mod press;
pub mod vk_desk;
pub mod specs;
pub mod newsroom;
pub mod newsletter;
pub mod maturity_v40;
pub mod oss_curator;
mod oss_topics;
pub(crate) mod oss_watch;
mod oss_card;
pub mod covers;
