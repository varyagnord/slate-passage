use askama::{FastWritable, Template, Values};
use std::fmt;

static ASSETS: std::sync::OnceLock<std::collections::HashMap<String, String>> = std::sync::OnceLock::new();

pub fn load_assets(directory: &std::path::Path) -> std::io::Result<()> {
    let path = directory.join(".asset-manifest.json");
    match std::fs::read(path) {
        Ok(bytes) => { let _ = ASSETS.set(serde_json::from_slice(&bytes).map_err(std::io::Error::other)?); }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

pub fn asset_url(path: &str) -> &str {
    ASSETS.get().and_then(|assets| assets.get(path)).map_or(path, String::as_str)
}

/// Zero-allocation форматирование денег из копеек (BIGINT) через Askama FastWritable
#[derive(Debug, Clone, Copy, Default)]
pub struct Kopecks(pub i64);

impl FastWritable for Kopecks {
    fn write_into(&self, dest: &mut dyn fmt::Write, values: &dyn Values) -> askama::Result<()> {
        if self.0 <= 0 {
            let lang = askama::get_value::<locale::Page>(values,"page").map_or("ru", |page| page.locale.as_str());
            dest.write_str(locale::translate(lang,"Бесплатно"))?;
        } else {
            write!(dest, "{self}")?;
        }
        Ok(())
    }
}

impl fmt::Display for Kopecks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0 <= 0 {
            f.write_str("Бесплатно")
        } else {
            let (rubles, kopecks) = (self.0 / 100, self.0 % 100);
            let mut divisor = 1;
            while rubles / divisor >= 1000 {
                divisor *= 1000;
            }
            write!(f, "{}", rubles / divisor)?;
            while divisor > 1 {
                divisor /= 1000;
                write!(f, "\u{202f}{:03}", rubles / divisor % 1000)?;
            }
            if kopecks != 0 { write!(f, ",{kopecks:02}")?; }
            f.write_str("\u{00a0}₽")
        }
    }
}

/// Современные кастомные фильтры Askama 0.15/0.16+ с #[askama::filter_fn] и &dyn Values
pub mod filters {
    #[askama::filter_fn]
    pub fn asset(value: &str, _: &dyn askama::Values) -> askama::Result<String> {
        Ok(super::asset_url(value).to_owned())
    }
    use askama::Values;

    fn language(values: &dyn Values) -> &str {
        askama::get_value::<super::locale::Page>(values, "page")
            .map_or("ru", |page| page.locale.as_str())
    }

    #[askama::filter_fn]
    pub fn tr<'a>(value: &'a str, values: &dyn Values) -> askama::Result<&'a str> {
        Ok(super::locale::translate(language(values), value))
    }

    #[askama::filter_fn]
    pub fn page(_: &str, values: &dyn Values) -> askama::Result<super::locale::Page> {
        Ok(askama::get_value::<super::locale::Page>(values, "page")
            .cloned().unwrap_or_default())
    }

    #[askama::filter_fn]
    pub fn locale_prefix(_: &str, values: &dyn Values) -> askama::Result<String> {
        let lang = language(values);
        Ok(if lang == "ru" { String::new() } else { format!("/{lang}") })
    }

    #[askama::filter_fn]
    pub fn local_path(value: &str, values: &dyn Values) -> askama::Result<String> {
        Ok(if value.starts_with('/') && !value.starts_with("//") {
            super::locale::path(language(values), value)
        } else {
            value.to_owned()
        })
    }

    fn layout(values: &dyn Values) -> super::site::SiteLayout {
        askama::get_value::<super::site::SiteLayout>(values, "site_layout")
            .cloned()
            .unwrap_or_default()
    }

    #[askama::filter_fn]
    pub fn card_previews(_: &str, values: &dyn Values) -> askama::Result<bool> {
        Ok(layout(values).card_previews)
    }

    #[askama::filter_fn]
    pub fn nav_links(
        origin: &str,
        values: &dyn Values,
    ) -> askama::Result<Vec<super::site::SiteLink>> {
        let layout = layout(values);
        let page = askama::get_value::<super::locale::Page>(values, "page").ok();
        let active_section = page.as_ref().map_or("", |p| p.active_section.as_str());
        let route = page.as_ref().map_or("", |p| p.route.as_str());
        let on_docs = page.as_ref().is_some_and(|p| p.on_docs);
        let docs_origin = page.as_ref().map_or("", |p| p.docs_origin.as_str());
        let lang = language(values);
        Ok(layout
            .menu
            .iter()
            .filter(|item| item.enabled && layout.page(&item.id))
            .filter_map(|item| {
                super::site::MENU
                    .iter()
                    .find(|&&(id, _, _)| id == item.id)
                    .map(|&(_, default_label, path)| {
                        let href = if item.id == "docs" {
                            if docs_origin.is_empty() {
                                super::locale::path(lang, path)
                            } else {
                                format!("{docs_origin}{}", super::locale::path(lang, "/"))
                            }
                        } else {
                            format!("{origin}{}", super::locale::path(lang, path))
                        };
                        let current = if item.id == active_section {
                            let exact = if item.id == "docs" {
                                if docs_origin.is_empty() {
                                    !on_docs && route == path
                                } else {
                                    on_docs && route == "/"
                                }
                            } else {
                                !on_docs && route == path
                            };
                            if exact { "page" } else { "location" }
                        } else {
                            ""
                        };
                        super::site::SiteLink {
                            id: item.id.clone(),
                            label: if item.label == default_label {
                                super::locale::translate(lang, default_label).into()
                            } else {
                                item.label.clone()
                            },
                            href,
                            current,
                        }
                    })
            })
            .collect())
    }

    #[askama::filter_fn]
    pub fn catalog_navigation(_: &str, values: &dyn Values) -> askama::Result<Vec<(String,String)>> {
        let layout = layout(values);
        let lang = language(values);
        if lang == "ru" {
            return Ok(layout.catalog_sections);
        }
        let translations = layout.catalog_translations.get(lang);
        Ok(layout.catalog_sections.into_iter().filter_map(|(slug, _)| {
            let label = translations?.get(&slug)?.clone();
            Some((slug, label))
        }).collect())
    }

    #[askama::filter_fn]
    pub fn site_blocks(
        page: &str,
        values: &dyn Values,
    ) -> askama::Result<Vec<super::site::SiteItem>> {
        Ok(layout(values).blocks(page))
    }

    #[askama::filter_fn]
    pub fn module_section(id: &str, values: &dyn Values) -> askama::Result<bool> {
        Ok(layout(values).block("module", id))
    }

    #[askama::filter_fn]
    pub fn page_enabled(page: &str, values: &dyn Values) -> askama::Result<bool> {
        Ok(layout(values).page(page))
    }

    #[askama::filter_fn]
    pub fn marketplace_origin(_: &str, values: &dyn Values) -> askama::Result<String> {
        match askama::get_value::<String>(values, "marketplace_origin") {
            Ok(origin) => Ok(origin.clone()),
            Err(askama::Error::ValueMissing) => Ok(String::new()),
            Err(error) => Err(error),
        }
    }

    #[askama::filter_fn]
    pub fn protection_label(code: &str, _values: &dyn Values) -> askama::Result<&'static str> {
        Ok(match code {
            "none" => "Без обфускации",
            "ioncube" => "ionCube Loader",
            "license_key" => "Лицензионный ключ",
            "domain_bound" => "Привязка к домену",
            _ => "Защита автора",
        })
    }

    #[askama::filter_fn]
    pub fn download_label(code: &str, _values: &dyn Values) -> askama::Result<&'static str> {
        Ok(match code {
            "local_archive" => "Скачивание с miropencart.ru (.ocmod.zip)",
            "external_url" => "Скачивание с сайта разработчика",
            _ => "Цифровая доставка",
        })
    }

    #[askama::filter_fn]
    pub fn license_label(code: &str, _values: &dyn Values) -> askama::Result<&'static str> {
        Ok(match code {
            "single_domain" => "На один домен",
            "freeware" => "Бесплатная",
            _ => "Условия автора",
        })
    }
}

#[derive(Debug, Clone)]
pub struct CardImage {
    pub source: String,
    pub srcset: String,
}

#[derive(Debug, Clone)]
pub struct ModuleCardView {
    pub slug: String,
    pub title: String,
    pub summary: String,
    pub author: String,
    pub cover_url: Option<CardImage>,
    pub preview_images: Vec<CardImage>,
    pub preview_animation: Option<(String, i32)>,
    pub is_demo: bool,
    pub category: String,
    pub builds_label: String,
    pub php_label: String,
    pub price: Kopecks,
    pub rating: f64,
    pub reviews_count: i32,
    pub sales_count: i32,
    pub has_docs: bool,
    pub docs_url: String,
}

impl ModuleCardView {
    /// При отсутствии отзывов показываем сведения о релизе и документации.
    pub fn trust_label(&self) -> String {
        if self.has_reviews() {
            if self.sales_count >= 10 {
                format!(
                    "★ {:.2} ({}) · {} уст.",
                    self.rating, self.reviews_count, self.sales_count
                )
            } else {
                format!("★ {:.2} ({})", self.rating, self.reviews_count)
            }
        } else {
            "Новинка".to_string()
        }
    }

    pub fn has_reviews(&self) -> bool {
        self.reviews_count > 0
    }
}

#[derive(Template)]
#[template(path = "home.html")]
pub struct HomeTemplate {
    pub lang: String,
    pub is_catalog: bool,
    pub advisor: bool,
    pub advisor_builds: Vec<(String, String)>,
    pub advisor_php: Vec<String>,
    pub chat_enabled: bool,
    pub search_query: String,
    pub active_preset: String,
    pub featured_modules: Vec<ModuleCardView>,
    pub newest_modules: Vec<ModuleCardView>,
}

#[derive(Template)]
#[template(path = "catalog_results.html")]
pub struct CatalogResultsBlockTemplate {
    pub search_query: String,
    pub active_preset: String,
    pub featured_modules: Vec<ModuleCardView>,
}

pub struct AuthorModuleView {
    pub slug: String,
    pub title: String,
}

pub struct AuthorView {
    pub name: String,
    pub bio: String,
    pub modules: Vec<AuthorModuleView>,
}

#[derive(Template)]
#[template(path = "authors.html")]
pub struct AuthorsTemplate {
    pub lang: String,
    pub authors: Vec<AuthorView>,
}

#[derive(Debug, Clone)]
pub struct VolumeDiscountView {
    pub min_qty: i32,
    pub discount_percent: i16,
}

#[derive(Debug, Clone)]
pub struct ReviewView {
    pub id: String,
    pub author: String,
    pub stars: i16,
    pub body: String,
    pub verified: bool,
    pub seller_reply: Option<String>,
}

#[derive(Template)]
#[template(path = "module_detail.html")]
pub struct ModuleDetailTemplate {
    pub lang: String,
    pub id: String,
    pub slug: String,
    pub title: String,
    pub summary: String,
    pub description_html: String,
    pub changelog_html: String,
    pub category: String,
    pub author_name: String,
    pub is_free: bool,
    pub is_demo: bool,
    pub checkout_available: bool,
    pub primary_category_url: String,
    pub price: Kopecks,
    pub base_price: Option<Kopecks>,
    pub downloads: Vec<DownloadView>,
    pub images: Vec<ModuleGalleryImage>,
    pub video: Option<VideoView>,
    pub builds: Vec<String>,
    pub php_versions: Vec<String>,
    pub protection: String,
    pub download_source: String,
    pub license_type: String,
    pub version: String,
    pub rating: f64,
    pub reviews_count: i32,
    pub docs_url: String,
    pub docs_pages_count: i64,
    pub volume_discounts: Vec<VolumeDiscountView>,
    pub reviews: Vec<ReviewView>,
}

pub struct ModuleGalleryImage {
    pub url: String,
    pub thumbnail: String,
    pub caption: String,
}

pub struct VideoView {
    pub embed_url: String,
    pub original_url: String,
    pub poster_url: Option<String>,
    pub rutube: bool,
}

/// Современный HTMX-рендер только блока отзывов без дублирования шаблона (Askama block = "...")
#[derive(Template)]
#[template(path = "module_detail.html", block = "reviews_list")]
pub struct ModuleReviewsBlockTemplate {
    pub slug: String,
    pub is_demo: bool,
    pub reviews: Vec<ReviewView>,
}

#[derive(Debug, Clone)]
pub struct DocNavItem {
    pub slug: String,
    pub title: String,
    pub is_active: bool,
}

#[derive(Debug, Clone)]
pub struct DocTocItem {
    pub id: String,
    pub title: String,
    pub level: u8,
}

#[derive(Template)]
#[template(path = "docs_portal.html")]
pub struct DocsPortalTemplate {
    pub lang: String,
    pub main_site_url: String,
    pub module_slug: String,
    pub module_docs_path: String,
    pub module_index: bool,
    pub module_title: String,
    pub module_version: String,
    pub active_slug: String,
    pub active_title: String,
    pub active_html: String,
    pub toc_items: Vec<DocTocItem>,
    pub nav_items: Vec<DocNavItem>,
    pub docs_ai: bool,
    pub docs_voice: bool,
    pub docs_voice_dictation: bool,
}

pub struct DocDirectoryItem {
    pub slug: String,
    pub title: String,
    pub builds: Vec<String>,
    pub sections: i64,
    pub matching: Vec<(String, String)>,
}

#[derive(Template)]
#[template(path = "docs_index.html")]
pub struct DocsIndexTemplate {
    pub preset: String,
    pub lang: String,
    pub query: String,
    pub selected_build: String,
    pub builds: Vec<(String, String)>,
    pub modules: Vec<DocDirectoryItem>,
    pub previous: Option<u32>,
    pub next: Option<u32>,
}

#[derive(Template)]
#[template(path = "seller_editor.html")]
pub struct SellerEditorTemplate {
    pub path: String,
    pub media_action: &'static str,
    pub lang: String,
    pub mode: String,
    pub target_title: String,
    pub collection: Vec<(String, String)>,
    pub slug: String,
    pub title: String,
    pub source: String,
    pub markdown: bool,
}

#[derive(Debug, Clone)]
pub struct ForumCategoryView {
    pub slug: String,
    pub title: String,
    pub description: String,
}

#[derive(Template)]
#[template(path = "forum.html")]
pub struct ForumTemplate {
    pub lang: String,
    pub categories: Vec<ForumCategoryView>,
}

#[derive(Template)]
#[template(path = "legal_page.html")]
pub struct LegalPageTemplate {
    pub lang: String,
    pub title: String,
    pub body_html: String,
    pub document_heading: bool,
}

#[derive(Template)]
#[template(path = "login.html")]
pub struct LoginTemplate {
    pub lang: String,
    pub login: String,
    pub invalid_credentials: bool,
}

#[derive(Template)]
#[template(path = "admin.html")]
pub struct AdminTemplate {
    pub lang: String,
    pub seller_mode: String,
    pub saved: bool,
    pub consent_rows: Vec<ConsentView>,
}

pub struct ConsentView {
    pub document: String,
    pub version: String,
    pub accepted_at: String,
}

#[derive(Template)]
#[template(path = "chat_feed.html")]
pub struct ChatFeedTemplate {
    pub enabled: bool,
    pub messages: Vec<CommunityMessage>,
}

pub struct CommunityMessage {
    pub id: String,
    pub author: String,
    pub body: String,
    pub written_at: String,
    pub translated: bool,
}

#[derive(Template)]
#[template(path = "admin_chat.html")]
pub struct AdminChatTemplate {
    pub lang: String,
    pub saved: bool,
    pub enabled: bool,
    pub fresh: bool,
    pub archives: Vec<ChatArchiveView>,
    pub message_limit: i64,
    pub messages: Vec<CommunityMessage>,
}

pub struct ThreadSummary {
    pub id: String,
    pub title: String,
    pub buyer: String,
    pub seller: String,
    pub excerpt: String,
    pub updated_at: String,
}

#[derive(Template)]
#[template(path = "admin_inbox.html")]
pub struct AdminInboxTemplate {
    pub lang: String,
    pub threads: Vec<ThreadSummary>,
}

#[derive(Template)]
#[template(path = "module_thread.html")]
pub struct ModuleThreadTemplate {
    pub lang: String,
    pub title: String,
    pub module_slug: String,
    pub seller: String,
    pub form_action: String,
    pub staff: bool,
    pub seller_view: bool,
    pub assistant: bool,
    pub messages: Vec<ThreadMessage>,
}

#[derive(Template)]
#[template(path = "module_thread.html", block = "thread_messages")]
pub struct ModuleThreadMessagesBlockTemplate {
    pub messages: Vec<ThreadMessage>,
}

#[derive(Template)]
#[template(path = "seller_inbox.html")]
pub struct SellerInboxTemplate {
    pub lang: String,
    pub threads: Vec<ThreadSummary>,
}

pub struct ThreadMessage {
    pub author: String,
    pub body: String,
    pub written_at: String,
    pub own: bool,
}

pub struct BlogListItem {
    pub slug: String,
    pub title: String,
    pub excerpt: String,
    pub published: String,
}

#[derive(Template)]
#[template(path = "blog.html")]
pub struct BlogTemplate {
    pub lang: String,
    pub posts: Vec<BlogListItem>,
}

#[derive(Template)]
#[template(path = "blog_article.html")]
pub struct BlogArticleTemplate {
    pub lang: String,
    pub article_lang: String,
    pub title: String,
    pub excerpt: String,
    pub content: String,
    pub published: String,
    pub author: String,
}

#[derive(Template)]
#[template(path = "admin_blog.html")]
pub struct AdminBlogTemplate {
    pub lang: String,
    pub ai_enabled: bool,
    pub module_options: Vec<(String, String)>,
    pub drafts: Vec<(String, String, String)>,
    pub draft_id: String,
    pub draft_lang: String,
    pub draft_title: String,
    pub draft_excerpt: String,
    pub draft_content: String,
    pub assistant_enabled: bool,
    pub posts: Vec<(String, String)>,
    pub post_id: String,
    pub post_slug: String,
    pub post_revision: String,
}

#[derive(Template)]
#[template(path = "checkout.html")]
pub struct CheckoutTemplate {
    pub card: bool,
    pub company_card: bool,
    pub bank: bool,
    pub lang: String,
    pub slug: String,
    pub title: String,
    pub unit_price: Kopecks,
    pub discounts: Vec<VolumeDiscountView>,
    pub request_id: String,
    pub demo: bool,
    pub test: bool,
    pub needs_domain: bool,
    pub needs_test_domain: bool,
    pub verified_email: bool,
    pub receipt_email: String,
    pub smoke: bool,
}

pub struct DemoOrderView {
    pub id: String,
    pub title: String,
    pub quantity: i32,
    pub unit_price: Kopecks,
    pub discount: i16,
    pub total: Kopecks,
    pub show_receipt: bool,
    pub created: String,
}

#[derive(Template)]
#[template(path = "checkout_result.html")]
pub struct CheckoutResultTemplate {
    pub lang: String,
    pub order: DemoOrderView,
}

#[derive(Template)]
#[template(path = "admin_payments.html")]
pub struct AdminPaymentsTemplate {
    pub lang: String,
    pub checkout_enabled: bool,
    pub receipt_enabled: bool,
    pub saved: bool,
    pub orders: Vec<DemoOrderView>,
    pub cloud_mode: &'static str,
    pub cloud_terminal: String,
    pub last_notice: Option<String>,
    pub fiscal_mode: &'static str,
    pub cloud_issue: &'static str,
    pub last_receipt: Option<String>,
    pub pending_orders: Vec<(String,String,Kopecks)>,
    pub cloud_orders: i64,
    pub pending_receipts: i64,
}

#[derive(Template)]
#[template(path = "admin_cloud_refund.html")]
pub struct AdminCloudRefundTemplate {
    pub lang: String,
    pub order_id: String,
    pub title: String,
    pub paid: Kopecks,
    pub refunded: Kopecks,
    pub remaining: Kopecks,
    pub is_test: bool,
    pub reason: Option<&'static str>,
    pub operations: Vec<(Kopecks,&'static str)>,
    pub request_id: String,
}

#[derive(Template)]
#[template(path = "customer_entry.html")]
pub struct CustomerEntryTemplate {
    pub lang: String,
    pub mode: &'static str,
    pub email: String,
    pub note: &'static str,
    pub token: String,
    pub yandex: bool,
    pub vk: bool,
    pub sber: bool,
}

#[derive(Template)]
#[template(path = "customer_account.html")]
pub struct CustomerAccountTemplate {
    pub lang: String,
    pub display_name: String,
    pub email: String,
    pub verified: bool,
    pub has_password: bool,
    pub fresh: bool,
    pub yandex_enabled: bool,
    pub vk_enabled: bool,
    pub sber_enabled: bool,
    pub yandex_linked: bool,
    pub vk_linked: bool,
    pub sber_linked: bool,
    pub note: &'static str,
    pub purchases: Vec<(String, String, &'static str, bool)>,
    pub seller: bool,
    pub checkout: Option<String>,
}

#[derive(Template)]
#[template(path = "admin_passkey.html")]
pub struct AdminPasskeyTemplate {
    pub lang: String,
    pub has_key: bool,
    pub adding: bool,
}

#[derive(Template)]
#[template(path = "admin_security.html")]
pub struct AdminSecurityTemplate {
    pub lang: String,
    pub key_count: i64,
    pub remaining_codes: i64,
    pub can_add: bool,
}

pub struct ProviderSettingsView {
    pub code: &'static str,
    pub label: &'static str,
    pub client_id: String,
    pub enabled: bool,
    pub auto_register: bool,
    pub request_email: bool,
    pub request_phone: bool,
    pub request_inn: bool,
    pub sber_scope_tier: String,
    pub secret_set: bool,
    pub callback: String,
}

pub struct RussianCaCertView {
    pub id: String,
    pub common_name: String,
    pub sha256_short: String,
    pub updated_at: String,
    pub last_checked_at: String,
}

#[derive(Template)]
#[template(path = "admin_oauth.html")]
pub struct OAuthSettingsTemplate {
    pub lang: String,
    pub providers: Vec<ProviderSettingsView>,
    pub ca_certs: Vec<RussianCaCertView>,
    pub sber_certificate: Option<(String, String, bool)>,
    pub sber_ready: bool,
    pub saved: bool,
    pub key_ready: bool,
}

pub mod locale;
pub mod site;

#[derive(Template)]
#[template(path = "admin_presentation.html")]
pub struct PresentationTemplate {
    pub lang: String,
    pub revision: i64,
    pub layout: site::SiteLayout,
    pub groups: &'static [site::GroupSpec],
}

pub struct ChatArchiveView {
    pub id: String,
    pub date: String,
    pub count: i64,
    pub restored: bool,
    pub author: String,
}

pub struct AiSettingsView {
    pub advisor: bool,
    pub drafts: bool,
    pub writing: bool,
    pub translation: bool,
    pub vector: bool,
    pub model: String,
    pub embedding_model: String,
    pub daily_requests: i32,
    pub daily_tokens: i64,
    pub output_tokens: i32,
    pub docs: bool,
    pub docs_voice: bool,
    pub docs_voice_dictation: bool,
    pub audio_model: String,
}

#[derive(Template)]
#[template(path = "admin_ai.html")]
pub struct AiSettingsTemplate {
    pub lang: String,
    pub settings: AiSettingsView,
    pub has_key: bool,
    pub vector_status: bool,
    pub index_status: &'static str,
}

pub struct MediaImageView {
    pub id: String,
    pub url: String,
    pub width: i32,
    pub height: i32,
    pub frames: i32,
    pub bytes: i64,
}

#[derive(Template)]
#[template(path = "admin_media.html")]
pub struct AdminMediaTemplate {
    pub lang: String,
    pub modules: Vec<(String, String)>,
    pub images: Vec<MediaImageView>,
}

#[derive(Default)]
pub struct NewsItem {
    pub id: String,
    pub slug: String,
    pub title: String,
    pub excerpt: String,
    pub content_md: String,
    pub content_html: String,
    pub date: String,
    pub rss_date: String,
}

#[derive(Template)]
#[template(path = "news.html")]
pub struct NewsTemplate {
    pub lang: String,
    pub items: Vec<NewsItem>,
    pub article: bool,
}

#[derive(Template)]
#[template(path = "admin_news.html")]
pub struct AdminNewsTemplate {
    pub lang: String,
    pub items: Vec<NewsItem>,
    pub selected: NewsItem,
}

pub struct SellerModuleLink {
    pub id: String,
    pub title: String,
    pub status: String,
}

#[derive(Template)]
#[template(path = "seller_modules.html")]
pub struct SellerModulesTemplate {
    pub lang: String,
    pub rows: Vec<SellerModuleLink>,
    pub prefix: &'static str,
}

#[derive(Default)]
pub struct SellerProduct {
    pub id: String,
    pub slug: String,
    pub title: String,
    pub summary: String,
    pub gallery: Vec<(String, String)>,
    pub content: String,
    pub video_url: String,
    pub price: String,
    pub category_id: String,
}

pub struct PriceRuleView {
    pub id: String,
    pub code: String,
    pub quantity: i32,
    pub discount: String,
    pub fixed: String,
    pub start: String,
    pub end: String,
    pub max_uses: String,
    pub per_buyer: String,
    pub enabled: bool,
}

#[derive(Template)]
#[template(path = "seller_product.html")]
pub struct SellerProductTemplate {
    pub extra_categories: Vec<String>,
    pub lang: String,
    pub item: SellerProduct,
    pub prefix: &'static str,
    pub categories: Vec<(String, String)>,
    pub volume: Vec<PriceRuleView>,
    pub promotions: Vec<PriceRuleView>,
    pub coupons: Vec<PriceRuleView>,
    pub preview: Option<(i32, Kopecks, Kopecks)>,
}

impl SellerProductTemplate {
    pub fn empty_rule(&self) -> PriceRuleView {
        PriceRuleView {
            id: String::new(), code: String::new(), quantity: 2, discount: String::new(),
            fixed: String::new(), start: String::new(), end: String::new(), max_uses: String::new(),
            per_buyer: String::new(), enabled: true,
        }
    }
}


pub struct DownloadView {
    pub href: String,
    pub version: String,
    pub label: String,
    pub filename: String,
    pub size: String,
}


#[derive(Template)]
#[template(path = "cloud_order.html")]
pub struct CloudOrderTemplate {
    pub invoice: Option<InvoiceDetails>,
    pub documents: Vec<(String, &'static str, bool)>,
    pub lang: String,
    pub id: String,
    pub slug: String,
    pub module_id: String,
    pub title: String,
    pub status: &'static str,
    pub activation: &'static str,
    pub can_pay: bool,
    pub is_test: bool,
    pub paid: bool,
    pub live_poll: bool,
    pub qty: i32,
    pub unit: Kopecks,
    pub total: Kopecks,
    pub refunded: Option<Kopecks>,
    pub domains: Vec<String>,
    pub receipts: Vec<(String,String)>,
    pub receipt_email: String,
    pub receipt_pending: bool,
    pub smoke: bool,
    pub files: Vec<DownloadView>,
    pub license_status: Option<&'static str>,
}

#[derive(Template)]
#[template(path = "cloud_order.html", block = "order_card")]
pub struct CloudOrderCardBlockTemplate {
    pub invoice: Option<InvoiceDetails>,
    pub documents: Vec<(String, &'static str, bool)>,
    pub id: String,
    pub slug: String,
    pub module_id: String,
    pub title: String,
    pub status: &'static str,
    pub activation: &'static str,
    pub can_pay: bool,
    pub is_test: bool,
    pub paid: bool,
    pub live_poll: bool,
    pub qty: i32,
    pub unit: Kopecks,
    pub total: Kopecks,
    pub refunded: Option<Kopecks>,
    pub domains: Vec<String>,
    pub receipts: Vec<(String, String)>,
    pub receipt_email: String,
    pub receipt_pending: bool,
    pub smoke: bool,
    pub files: Vec<DownloadView>,
    pub license_status: Option<&'static str>,
}

mod integration_text;
pub use integration_text::IntegrationText;

pub struct IntegrationConfig {
    pub endpoint: String,
    pub enabled: bool,
    pub amounts: bool,
    pub domains: bool,
    pub collect: bool,
    pub test_domains: bool,
    pub reply: String,
    pub has_secret: bool,
}

pub struct IntegrationDelivery {
    pub id: String,
    pub event: String,
    pub status: String,
    pub retryable: bool,
    pub count: i32,
    pub at: String,
    pub next: String,
    pub result: String,
    pub http: String,
    pub log: String,
}

pub struct IntegrationToken {
    pub id: String,
    pub label: String,
    pub edit: bool,
    pub releases: bool,
    pub messages: bool,
    pub expiry: String,
    pub active: bool,
}

#[derive(Template)]
#[template(path = "seller_integrations.html")]
pub struct SellerIntegrationTemplate {
    pub lang: String,
    pub prefix: String,
    pub module: String,
    pub title: String,
    pub text: IntegrationText,
    pub config: IntegrationConfig,
    pub tokens: Vec<IntegrationToken>,
    pub deliveries: Vec<IntegrationDelivery>,
    pub secret: String,
    pub sample: String,
    pub command: String,
}


#[derive(Template)]
#[template(path="admin_categories.html")]
pub struct AdminCategoriesTemplate {
    pub lang: String,
    pub sections: Vec<CategoryEntry>,
}

pub struct CategoryEntry {
    pub id: String,
    pub slug: String,
    pub name: String,
    pub description: String,
    pub sort_order: i32,
    pub published: bool,
    pub show_in_menu: bool,
}

#[derive(Template)]
#[template(path="catalog_section.html")]
pub struct CatalogSectionTemplate {
    pub lang: String,
    pub name: String,
    pub description: String,
    pub items: Vec<ModuleCardView>,
    pub previous: Option<String>,
    pub next: Option<String>,
}

#[derive(Template)]
#[template(path = "catalog_section.html", block = "section_results")]
pub struct CatalogSectionResultsBlockTemplate {
    pub items: Vec<ModuleCardView>,
    pub previous: Option<String>,
    pub next: Option<String>,
}

#[derive(Template)]
#[template(path="admin_elba.html")]
pub struct AdminElbaTemplate {
    pub lang:String,
    pub settings:ElbaSettingsView,
    pub sync:String,
    pub error:String,
    pub profiles:Vec<ElbaModuleControl>,
    pub documents:Vec<ElbaDocumentControl>,
    pub reviews:Vec<(String,String,Kopecks,Kopecks)>,
    pub card_configured:bool,
    pub activation_configured:bool,
    pub agent_vat_journal_orders:i64,
    pub kkt_taxation_system:i16,
    pub direct_vat_code:String,
    pub vat_b2b_strategy:String,
    pub sublicense_extra_fee_pct:String,
    pub default_agent_fee_pct:String,
}

pub struct ElbaSettingsView {
    pub connected:bool,
    pub test:bool,
    pub selected_bank:String,
    pub bill_template:String,
    pub act_template:String,
    pub bills:&'static str,
    pub bank_closing:&'static str,
    pub card_closing:&'static str,
    pub allow_agent_vat_b2b:bool,
    pub banks:Vec<(String,String,String)>,
    pub templates:Vec<(String,String,String)>,
}

pub struct ElbaModuleControl {
    pub id:String,
    pub title:String,
    pub enabled:bool,
    pub sku:String,
    pub fiscal_ready:bool,
    pub is_agent:bool,
    pub seller_name:String,
    pub seller_inn:String,
    pub label:String,
    pub vat:String,
    pub kind:String,
}

pub struct ElbaDocumentControl {
    pub id:String,
    pub kind:String,
    pub number:String,
    pub status:String,
    pub detail:String,
    pub title:String,
    pub buyer:String,
    pub pdf:bool,
}

#[derive(Template)]
#[template(path = "elba_document_row.html")]
pub struct ElbaDocumentRowTemplate {
    pub item: ElbaDocumentControl,
}

impl ElbaDocumentControl {
    pub fn status_label(&self)->&'static str {
        match self.status.as_str() {
            "approval"=>"Ожидает подтверждения","queued"=>"В очереди","sending"=>"Отправляется",
            "issued"=>"Создан в Эльбе","failed"=>"Запрос отклонён","review"=>"Требуется сверка",
            _=>"Отменён",
        }
    }

    pub fn kind_label(&self)->&'static str {document_kind(&self.kind)}
}

pub fn document_kind(value:&str)->&'static str {
    match value {"bill"=>"Счёт","act"=>"Акт","upd1"|"upd2"=>"УПД",_=>"Документ"}
}

pub struct InvoiceDetails {
    pub number:String,
    pub issuer:&'static str,
    pub inn:&'static str,
    pub kpp:&'static str,
    pub bank:String,
    pub account:String,
    pub bik:String,
    pub correspondent:String,
    pub amount_received:Option<Kopecks>,
    pub deadline:String,
    pub show_details:bool,
    pub action:String,
}

#[derive(Template)]
#[template(path = "seller_agreement.html")]
pub struct AgreementPage {
    pub lang: String,
    pub profile_ready: bool,
    pub request: Option<Agreement>,
    pub cms_ready: bool,
    pub diadoc_ready: bool,
}

pub struct Agreement {
    pub id: String,
    pub document_sha256: String,
    pub status: String,
    pub diadoc_status: Option<String>,
}

#[derive(Template)]
#[template(path = "admin_esignature.html")]
pub struct AdminPage {
    pub lang: String,
    pub scans: Vec<(String,String,String)>,
    pub dispatches: Vec<(String, String, String, Option<String>)>,
    pub authors: Vec<(String, String)>,
    pub diadoc_ready: bool,
}
