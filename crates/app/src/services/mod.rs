pub(crate) mod article_markup;
pub mod press;
pub mod ai_provider;
pub mod text_routes;
pub mod ai_service;
pub mod public_locales;
pub mod auth;
pub mod ledger;
pub mod marketplace_activation;
pub mod mail;
pub mod receipt_mail;
pub mod payments;
pub mod pricing;
pub mod site_flags;
pub mod video_embed;

pub mod catalog_ai;
pub mod docs_ai;
pub mod docs_markup;

pub mod blog_drafts;
pub mod editorial;

pub mod media_quality;

pub mod media;

pub mod seller_integrations;

pub mod elba;
pub mod commission;
pub mod esignature;
pub mod russian_ca;

pub mod signature_crypto;

pub mod oauth_secret;

pub mod sber_identity;

pub mod video_metadata;
pub mod archive_comparison;
pub mod payouts;
pub mod payout_npd;
pub mod payout_bank;

pub mod indexnow;
pub mod promotion;
pub mod cache;
pub mod release_scanner;
pub mod archive_rules;
pub mod voice_realtime;
pub mod chat_hub;
pub mod ai_growth;
pub mod forum_ai;
pub mod author_notifications;
pub mod dm_bridge;
pub mod exchange;
pub mod exchange_domain;
pub mod autopublish;
pub mod video_gateway;
pub mod messenger_buttons;
pub mod editorial_ai;
pub mod licensing_hub;
pub mod subscriptions;
pub mod subscription_billing;
pub mod archive_watermark;

/// Dedicated keys must never be derived from a public constant or another
/// service's secret. A missing key disables the affected cryptographic operation.
pub(crate) fn service_key(name: &str) -> anyhow::Result<[u8; 32]> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    #[cfg(test)]
    if std::env::var_os(name).is_none() {
        use sha2::{Digest, Sha256};
        return Ok(Sha256::digest(format!("test-only:{name}")).into());
    }
    let raw = std::env::var(name).map_err(|_| anyhow::anyhow!("{name} is not configured"))?;
    let key = STANDARD.decode(raw.trim()).map_err(|_| anyhow::anyhow!("invalid {name} encoding"))?;
    anyhow::ensure!(key.len()==32 && key.iter().any(|b| *b!=0), "invalid {name} key");
    Ok(key.try_into().map_err(|_|anyhow::anyhow!("invalid key length"))?)
}
pub mod nominal_providers;
pub mod newsroom;
pub mod link_policy;
pub mod import_enrichment;
pub mod polite_http;
pub mod storage_hub;
pub mod web_push;
pub mod notifications_hub;
pub mod newsletter;
pub mod ops;
pub mod commerce_plus;
pub mod support_sla;
pub mod oss_curator;
pub mod oss_autopilot;
pub mod oss_topics;
pub mod oss_card;
