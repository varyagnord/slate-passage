pub mod admin_modules;
pub mod admin_nav;
pub mod ai_growth;
pub mod author_notifications;
pub mod autopublish;
pub mod editorial_ai;
pub mod exchange;
pub mod promotion;
pub mod pwa_push;
pub mod newsletter;
pub use newsletter::*;
pub mod maturity_v40;
pub use maturity_v40::*;
pub mod oss_curator;
pub use oss_curator::*;
pub mod roadmap;
pub mod video_gateway;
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
pub mod communication;
pub mod filters {
    #[askama::filter_fn]
    pub fn message_html(value: &str, _: &dyn Values) -> askama::Result<String> {
        Ok(super::communication::render(value))
    }

    #[askama::filter_fn]
    pub fn admin_owner(_: &str, values: &dyn Values) -> askama::Result<bool> {
        Ok(askama::get_value::<bool>(values,"admin_owner").is_ok_and(|owner| *owner))
    }

    #[askama::filter_fn]
    pub fn admin_groups(_: &str, _: &dyn Values) -> askama::Result<&'static [super::admin_nav::Group]> {
        Ok(super::admin_nav::GROUPS)
    }

    #[askama::filter_fn]
    pub fn admin_group(route: &str, _: &dyn Values) -> askama::Result<&'static str> {
        Ok(super::admin_nav::current(route).map_or("", |(group, _)| group.label))
    }

    #[askama::filter_fn]
    pub fn admin_section(route: &str, _: &dyn Values) -> askama::Result<&'static str> {
        Ok(super::admin_nav::current(route).map_or("", |(_, section)| section.path))
    }

    #[askama::filter_fn]
    pub fn admin_label(route: &str, _: &dyn Values) -> askama::Result<&'static str> {
        Ok(super::admin_nav::current(route).map_or("", |(_, section)| section.label))
    }

    #[askama::filter_fn]
    pub fn favorite_asset(name: &str, values: &dyn Values) -> askama::Result<String> {
        let lang = language(values);
        let path = if lang == "ru" { format!("/static/js/{name}") }
            else { format!("/static/js/fav-lang/{lang}/{name}") };
        Ok(super::asset_url(&path).to_owned())
    }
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
    pub fn brand_style(_: &str, values: &dyn Values) -> askama::Result<String> {
        Ok(askama::get_value::<super::site::SiteLayout>(values, "site_layout")
            .map(|layout| layout.brand.style()).unwrap_or_default())
    }
    #[askama::filter_fn]
    pub fn brand_mark(_: &str, values: &dyn Values) -> askama::Result<(String,bool)> {
        let docs = askama::get_value::<super::locale::Page>(values,"page").is_ok_and(|p|p.on_docs);
        Ok(askama::get_value::<super::site::SiteLayout>(values, "site_layout")
            .map(|l|(l.brand.logo_url(docs,&l.calendar_day),l.brand.tint)).unwrap_or_default())
    }
    #[askama::filter_fn]
    pub fn planet(_: &str, _: &dyn Values) -> askama::Result<&'static str> {
        Ok(super::brand::MASTER)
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
                            } else if lang == "ru" {
                                item.label.clone()
                            } else {
                                layout.menu_translations.get(lang).and_then(|items| items.get(&item.id))
                                    .cloned().unwrap_or_else(|| super::locale::translate(lang, default_label).into())
                            },
                            href,
                            current,
                        }
                    })
            })
            .collect())
    }

    #[askama::filter_fn]
    pub fn catalog_megamenu(_: &str, values: &dyn Values) -> askama::Result<Vec<super::site::CatalogMenuEntry>> {
        let layout = layout(values);
        let lang = language(values);
        if lang == "ru" {
            return Ok(layout.catalog_menu);
        }
        let translations = layout.catalog_translations.get(lang);
        let summaries = layout.catalog_summaries.get(lang);
        Ok(layout.catalog_menu.into_iter().map(|mut entry| {
            entry.description = summaries.and_then(|items| items.get(&entry.slug)).cloned().unwrap_or_default();
            if let Some(label) = translations.and_then(|items| items.get(&entry.slug)) {
                entry.title = label.clone();
            }
            entry
        }).collect())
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
    pub fn protection_label(code: &str, values: &dyn Values) -> askama::Result<&'static str> {
        Ok(super::locale::translate(language(values), match code {
            "none" => "Без обфускации",
            "ioncube" => "ionCube Loader",
            "license_key" => "Лицензионный ключ",
            "domain_bound" => "Привязка к домену",
            _ => "Защита автора",
        }))
    }

    #[askama::filter_fn]
    pub fn download_label(code: &str, values: &dyn Values) -> askama::Result<&'static str> {
        Ok(super::locale::translate(language(values), match code {
            "local_archive" => "Скачивание с miropencart.ru (.ocmod.zip)",
            "external_url" => "Скачивание с сайта разработчика",
            _ => "Цифровая доставка",
        }))
    }

    #[askama::filter_fn]
    pub fn license_label(code: &str, values: &dyn Values) -> askama::Result<&'static str> {
        Ok(super::locale::translate(language(values), match code {
            "single_domain" => "На один домен",
            "freeware" => "Бесплатная",
            _ => "Условия автора",
        }))
    }
    #[askama::filter_fn]
    pub fn site_banners(_: &str, values: &dyn Values) -> askama::Result<Vec<super::site::SiteAnnouncementBanner>> {
        Ok(layout(values).active_banners)
    }
    #[askama::filter_fn]
    pub fn pwa_install_enabled(_: &str, values: &dyn Values) -> askama::Result<bool> {
        Ok(layout(values).pwa_install_prompt)
    }
    #[askama::filter_fn]
    pub fn web_push_enabled(_: &str, values: &dyn Values) -> askama::Result<bool> {
        Ok(layout(values).web_push_enabled)
    }
}

#[derive(Debug, Clone)]
pub struct CardImage {
    pub source: String,
    pub srcset: String,
    pub crop: String,
}

#[derive(Debug, Clone)]
pub struct ModuleCardView {
    pub photo:String,
    pub slug: String,
    pub title: String,
    pub summary: String,
    pub author: String,
    pub cover_url: Option<CardImage>,
    pub preview_images: Vec<CardImage>,
    pub video: Option<VideoView>,
    pub video_mode: &'static str,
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

#[derive(Clone)]
pub struct HomeForumTopic {
    pub slug: String,
    pub category_slug: String,
    pub category_title: String,
    pub title: String,
    pub replies_count: i32,
    pub has_solution: bool,
}

#[derive(Clone)]
pub struct HomeBlogItem {
    pub cover: String,
    pub slug: String,
    pub title: String,
    pub excerpt: String,
    pub date: String,
    pub read_minutes: i32,
}

#[derive(Clone)]
pub struct HomeNewsItem {
    pub slug: String,
    pub title: String,
    pub date: String,
}

#[derive(Template)]
#[template(path = "partials/home_shelf.html")]
pub struct HomeShelfPartialTemplate {
    pub lang: String,
    pub active_hub: String,
    pub modules: Vec<ModuleCardView>,
}

#[derive(Template)]
#[template(path = "partials/newest_more.html")]
pub struct NewestMorePartialTemplate {
    pub lang: String,
    pub modules: Vec<ModuleCardView>,
    pub has_more: bool,
    pub next_limit: i64,
}

#[derive(Template)]
#[template(path = "home.html")]
pub struct HomeTemplate {
    pub first_images: String,
    pub demand_topic_suggestion: String,
    pub lang: String,
    pub is_catalog: bool,
    pub advisor: bool,
    pub advisor_builds: Vec<(String, String)>,
    pub advisor_php: Vec<String>,
    pub chat_enabled: bool,
    pub search_query: String,
    pub active_preset: String,
    pub previous: Option<String>,
    pub next: Option<String>,
    pub featured_modules: Vec<ModuleCardView>,
    pub newest_modules: Vec<ModuleCardView>,
    pub forum_topics: Vec<HomeForumTopic>,
    pub blog_posts: Vec<HomeBlogItem>,
    pub news_items: Vec<HomeNewsItem>,
    pub hub_links: Vec<HubLink>,
    pub collection_json: String,
}

#[derive(Template)]
#[template(path = "catalog_results.html")]
pub struct CatalogResultsBlockTemplate {
    pub search_query: String,
    pub demand_topic_suggestion: String,
    pub active_preset: String,
    pub previous: Option<String>,
    pub next: Option<String>,
    pub featured_modules: Vec<ModuleCardView>,
}

pub struct AuthorModuleView {
    pub slug: String,
    pub title: String,
}

pub struct AuthorView {
    pub photo:String,
    pub slug: String,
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

pub struct AuthorProfileModule {
    pub slug: String,
    pub title: String,
    pub summary: String,
    pub category: String,
    pub builds_label: String,
    pub price: Kopecks,
    pub rating: f64,
    pub reviews_count: i32,
    pub sales_count: i32,
}

#[derive(Template)]
#[template(path = "author_detail.html")]
pub struct AuthorDetailTemplate {
    pub photo:String,
    pub lang: String,
    pub slug: String,
    pub name: String,
    pub bio: String,
    pub is_company: bool,
    pub modules_count: usize,
    pub total_sales: i32,
    pub modules: Vec<AuthorProfileModule>,
    pub profile_json: String,
}

pub struct HubLink {
    pub href: String,
    pub label: String,
    pub active: bool,
}

#[derive(Template)]
#[template(path = "integration_hub.html")]
pub struct IntegrationHubTemplate {
    pub lang: String,
    pub slug: String,
    pub title: String,
    pub description: String,
    pub hub_links: Vec<HubLink>,
    pub items: Vec<ModuleCardView>,
    pub previous: Option<String>,
    pub next: Option<String>,
    pub collection_json: String,
}

#[derive(Debug, Clone)]
pub struct VolumeDiscountView {
    pub min_qty: i32,
    pub discount_percent: i16,
}

#[derive(Debug, Clone)]
pub struct ReviewView {
    pub photo:String,
    pub id: String,
    pub author: String,
    pub stars: i16,
    pub body: String,
    pub verified: bool,
    pub seller_reply: Option<String>,
    pub free: bool,
    pub reviewed_version: Option<String>,
}

pub struct ModuleSubscriptionPlanView {
    pub id: String,
    pub code: String,
    pub title: String,
    pub billing_model: String,
    pub model_label: &'static str,
    pub interval_label: String,
    pub interval_short: String,
    pub price: Kopecks,
    pub monthly_price: Kopecks,
    pub support_kopecks: i64,
    pub rights_price: Kopecks,
    pub support_price: Kopecks,
    pub service_scope: String,
    pub description: String,
    pub trial_days: i16,
    pub grace_days: i16,
    pub recommended: bool,
    pub savings_pct: i64,
}

#[derive(Template)]
#[template(path = "module_detail.html")]
pub struct ModuleDetailTemplate {
    pub subscription_plans: Vec<ModuleSubscriptionPlanView>,
    pub specs:Vec<(String,String)>,
    pub photo:String,
    pub search_title: String,
    pub updated_iso: String,
    pub updated_label: String,
    pub faq: Vec<(String, String)>,
    pub toc_items: Vec<DocTocItem>,
    pub can_review: bool,
    pub can_reply: bool,
    pub compatibility_filters: Vec<(String, String, bool)>,
    pub compatibility_php: Vec<(String, bool)>,
    pub default_pane: String,
    pub relations:Vec<(String,String,String,String)>,
    pub product_json: String,
    pub faq_json: String,
    pub software_identity: String,
    pub offer_price: Option<String>,
    pub social_image: String,
    pub lang: String,
    pub id: String,
    pub slug: String,
    pub title: String,
    pub summary: String,
    pub description_html: String,
    pub changelog_html: String,
    pub category: String,
    pub author_name: String,
    pub author_slug: String,
    pub seller_response_label: String,
    pub is_free: bool,
    pub is_demo: bool,
    pub checkout_available: bool,
    pub includes_test: bool,
    pub primary_category_url: String,
    pub price: Kopecks,
    pub base_price: Option<Kopecks>,
    pub downloads: Vec<DownloadGroup>,
    pub terms: PurchaseTerms,
    pub access: PurchaseWindow,
    pub has_update_plan: bool,
    pub images: Vec<ModuleGalleryImage>,
    pub videos: Vec<VideoView>,
    pub gallery_videos: Vec<VideoView>,
    pub builds: Vec<String>,
    pub compatibility: String,
    pub php_versions: Vec<String>,
    pub protection: String,
    pub download_source: String,
    pub license_type: String,
    pub version: String,
    pub rating: f64,
    pub reviews_count: i32,
    pub docs_url: String,
    pub has_docs: bool,
    pub volume_discounts: Vec<VolumeDiscountView>,
    pub reviews: Vec<ReviewView>,
    pub related_posts: Vec<(String, String)>,
    pub related_topics: Vec<(String, String, i32)>,
    pub lab_badge_tier: String,
    pub lab_badge_label: String,
    pub lab_verified_matrix: Vec<String>,
    pub oss_origin: Option<OssOriginView>,
    pub listing:(String,String,String,String,String),
}

#[derive(Template)]
#[template(path = "module_reviews_partial.html")]
pub struct ModuleReviewsPartialTemplate {
    pub slug: String,
    pub can_review: bool,
    pub can_reply: bool,
    pub is_demo: bool,
    pub reviews_count: i32,
    pub rating: f64,
    pub reviews: Vec<ReviewView>,
    pub notice: String,
}

#[derive(Template)]
#[template(path = "seller_docs_search.html")]
pub struct SellerDocsSearchTemplate {
    pub query: String,
    pub matches: Vec<SellerDocMatchView>,
}

pub struct SellerDocMatchView {
    pub slug: String,
    pub title: String,
    pub snippet: String,
    pub url: String,
}

#[derive(Template)]
#[template(path = "watch_review.html")]
pub struct WatchReview {
    pub lang: &'static str,
    pub slug: String,
    pub title: String,
    pub module_title: String,
    pub description: String,
    pub video: VideoView,
    pub structured_data: String,
}

pub struct ModuleGalleryImage {
    pub stage: String,
    pub stage_srcset: String,
    pub srcset: String,
    pub url: String,
    pub thumbnail: String,
    pub caption: String,
}

#[derive(Debug, Clone)]
pub struct VideoView {
    pub aspect_ratio: f64,
    pub thumbnail: String,
    pub provider: &'static str,
    pub in_gallery: bool,
    pub anchor: String,
    pub published_on: Option<String>,
    pub description: String,
    pub title: String,
    pub embed_url: String,
    pub original_url: String,
    pub rutube: bool,
}

impl VideoView {
    pub fn filmstrip_thumbnail(&self) -> String {
        if self.rutube && !self.thumbnail.is_empty() && !self.thumbnail.contains('?') {
            format!("{}?size=s",self.thumbnail)
        } else { self.thumbnail.clone() }
    }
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
    pub snippet: String,
    pub toc_items: Vec<DocTocItem>,
    pub tech_article_json: String,
    pub nav_items: Vec<DocNavItem>,
    pub docs_ai: bool,
    pub docs_voice: bool,
    pub docs_voice_streaming: bool,
    pub docs_voice_dictation: bool,
}

pub struct DocDirectoryItem {
    pub chapter: String,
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

pub mod forum;

#[derive(Template)]
#[template(path = "legal_page.html")]
pub struct LegalPageTemplate {
    pub lang: String,
    pub title: String,
    pub description: String,
    pub body_html: String,
    pub document_heading: bool,
}

pub struct StaffProvider { pub status: &'static str, pub code: String, pub name: String, pub enabled: bool, pub linked: bool }

#[derive(Template)]
#[template(path="login.html")]
pub struct LoginTemplate {
    pub providers:Vec<StaffProvider>,
    pub lang: String,
    pub login: String,
    pub invalid_credentials: bool,
}

#[derive(Template)]
#[template(path = "admin.html")]
pub struct AdminTemplate {
    pub health: String,
    pub sales: Kopecks,
    pub orders: i64,
    pub payable: Kopecks,
    pub pending_modules: i64,
    pub sla_breached_modules: i64,
    pub quarantined_releases: i64,
    pub scan_blocked_releases: i64,
    pub applications: i64,
    pub receipts: i64,
    pub pending_payouts: i64,
    pub unread: i64,
    pub bank_at: Option<String>,
    pub events: Vec<(String, String, String)>,
    pub acquiring_ready: bool,
}

#[derive(Template)]
#[template(path = "admin_general_settings.html")]
pub struct AdminGeneralSettings {
    pub screenshot: ScreenshotSettings,
    pub screenshot_saved: bool,
    pub seller_mode: String,
    pub saved: bool,
}

#[derive(Template)]
#[template(path = "admin_search_settings.html")]
pub struct AdminSearchSettings {
    pub alice: bool,
    pub indexnow: bool,
    pub webhook: String,
    pub queue: i64,
    pub last_accepted: Option<String>,
    pub last_error: Option<String>,
    pub saved: bool,
}

#[derive(Template)]
#[template(path = "admin_consents.html")]
pub struct AdminConsents {
    pub view: ConsentResults,
}

#[derive(Template)]
#[template(path = "admin_consents_results.html")]
pub struct ConsentResults {
    pub consent_rows: Vec<ConsentView>,
    pub previous: Option<String>,
    pub next: Option<String>,
    pub q: String,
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
    pub attachment: Option<String>,
    pub id: String,
    pub author: String,
    pub body: String,
    pub written_at: String,
    pub translated: bool,
}

#[derive(Template)]
#[template(path = "admin_chat.html")]
pub struct AdminChatTemplate {
    pub attempts:i32,
    pub scores: Vec<(String,i64)>,
    pub articles: Vec<(String,String,String,String,String,String)>,
    pub policy: GuardianPolicy,
    pub review: Vec<(String,String,String,String,String,String)>,
    pub limits: Vec<(String,String,String,String)>,
    pub appeals: Vec<(String,String,String)>,
    pub log: Vec<(String,String,String)>,
    pub usage: (i64,i64,i64),
    pub weekly: Vec<(String,String)>,
    pub digest: Vec<(String,String,i64)>,
    pub delivery_issues:Vec<(String,String,String,String)>,
    pub is_owner: bool,
    pub bridges: Vec<(String,String,bool,bool,String,i64)>,
    pub lang: String,
    pub saved: bool,
    pub enabled: bool,
    pub fresh: bool,
    pub archives: Vec<ChatArchiveView>,
    pub message_limit: i64,
    pub messages: Vec<CommunityMessage>,
}

pub struct ThreadSummary {
    pub unread: bool,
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
    pub unread: bool,
    pub lang: String,
    pub threads: Vec<ThreadSummary>,
}

pub struct SellerReplyTemplateView {
    pub slot: i16,
    pub label: String,
    pub body: String,
    pub resolved_body: String,
}

#[derive(Template)]
#[template(path = "module_thread.html")]
pub struct ModuleThreadTemplate {
    pub screenshot: ScreenshotSettings,
    pub lang: String,
    pub thread_id: Option<String>,
    pub module_id: String,
    pub title: String,
    pub module_slug: String,
    pub seller: String,
    pub form_action: String,
    pub staff: bool,
    pub seller_view: bool,
    pub assistant: bool,
    pub copilot_enabled: bool,
    pub buyer_purchased: bool,
    pub module_version: String,
    pub module_builds: String,
    pub module_php: String,
    pub docs_url: String,
    pub quick_templates: Vec<SellerReplyTemplateView>,
    pub messages: Vec<ThreadMessage>,
}

#[derive(Template)]
#[template(path = "module_thread.html", block = "thread_messages")]
pub struct ModuleThreadMessagesBlockTemplate {
    pub thread_id: Option<String>,
    pub messages: Vec<ThreadMessage>,
}

#[derive(Template)]
#[template(path = "seller_inbox.html")]
pub struct SellerInboxTemplate {
    pub lang: String,
    pub threads: Vec<ThreadSummary>,
}

pub struct ThreadMessage {
    pub id: String,
    pub author: String,
    pub body: String,
    pub written_at: String,
    pub own: bool,
    pub is_read: bool,
    pub reply_to_id: Option<String>,
    pub reply_to_author: Option<String>,
    pub quoted_excerpt: Option<String>,
    pub origin_channel: String,
}

pub struct BlogListItem {
    pub cover: String,
    pub minutes:i32,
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

#[derive(Clone)]
pub struct BlogModule {
    pub slug: String,
    pub title: String,
    pub summary: String,
    pub category: String,
    pub builds_label: String,
    pub price: Kopecks,
    pub cover: Option<String>,
}

#[derive(Template)]
#[template(path = "blog_article.html")]
pub struct BlogArticleTemplate {
    pub post_id: String,
    pub cover: String,
    pub cover_absolute: String,
    pub minutes:i32,
    pub next: Vec<(String,String)>,
    pub lang: String,
    pub article_lang: String,
    pub title: String,
    pub excerpt: String,
    pub content: String,
    pub published: String,
    pub author: String,
    pub author_slug: String,
    pub blog_posting_json: String,
    pub related_modules: Vec<BlogModule>,
    pub recommended: bool,
}

#[derive(Template)]
#[template(path = "admin_blog.html")]
pub struct AdminBlogTemplate {
    pub demand_topics: Vec<(String, i64)>,
    pub inspection:String,
    pub owner: bool,
    pub rules: String,
    pub rules_revision: i64,
    pub rules_history: Vec<(i64,String,String)>,
    pub default_rules: &'static str,
    pub cover: String,
    pub dzen: String,
    pub lang: String,
    pub ai_enabled: bool,
    pub module_options: Vec<(String, String)>,
    pub selected_modules: Vec<String>,
    pub drafts: Vec<(String, String, String)>,
    pub draft_id: String,
    pub draft_lang: String,
    pub draft_title: String,
    pub draft_excerpt: String,
    pub draft_content: String,
    pub editor_name: String,
    pub evidence: Vec<(String,String,String,String,String)>,
    pub assistant_enabled: bool,
    pub listing: bool,
    pub search: String,
    pub since: String,
    pub until: String,
    pub oldest: bool,
    pub previous: String,
    pub following: String,
    pub posts: Vec<(String, String, String, String, String)>,
    pub post_id: String,
    pub post_slug: String,
    pub post_revision: String,
}

#[derive(Template)]
#[template(path = "checkout.html")]
pub struct CheckoutTemplate {
    pub terms: PurchaseTerms,
    pub basket: Option<Basket>,
    pub single_card:bool,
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
    pub allow_deferred_domains: bool,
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
    pub sales:(i64,String,bool,bool,bool,bool),
    pub author_categories:[(&'static str,&'static str,bool,bool,i64);3],pub reconciled:bool,pub agent_device:bool,pub local_agent:bool,

    pub sales_log:Vec<(i64,String,String,bool,bool,bool,bool,bool)>,
    pub catalog:Vec<(String,String)>,
    pub direct:bool,pub agent:bool,pub npd_ready:bool,pub sales_edit:bool,
    pub display:(i64,bool),
    pub trials:Vec<(String,String,String,String)>,
    pub acquiring: Vec<(String,bool,bool,i16)>,
    pub route_revision: i64,
    pub bank_events: Vec<(String,String,String,String)>,
    pub lang: String,
    pub checkout_enabled: bool,
    pub receipt_enabled: bool,
    pub saved: bool,
    pub orders: Vec<DemoOrderView>,
    pub cloud_mode: &'static str,
    pub cloud_terminal: String,
    pub last_notice: Option<String>,
    pub control:(String,i64,bool,String,i64,i64),
    pub checks_ready:bool,
    pub kassir_ready:bool,
    pub history:Vec<(i64,String,&'static str)>,
    pub mspos_verified:bool,
    pub mspos_allowed:bool,
    pub payment_status: &'static str,
    pub accepting: bool,
    pub selected_route: String,
    pub fiscal_mode: &'static str,
    pub cloud_issue: &'static str,
    pub last_receipt: Option<String>,
    pub pending_orders: Vec<(String,String,Kopecks)>,
    pub cloud_orders: i64,
    pub pending_receipts: i64,
}

#[derive(Template)]
#[template(path = "admin_cloud_refund.html", blocks = ["refund_panel"])]
pub struct AdminCloudRefundTemplate {
    pub choices:Vec<(String,String,Kopecks)>,
    pub tracking: bool,
    pub gateway: String,
    pub ofd: String,
    pub lang: String,
    pub order_id: String,
    pub title: String,
    pub paid: Kopecks,
    pub refunded: Kopecks,
    pub remaining: Kopecks,
    pub is_test: bool,
    pub reason: Option<&'static str>,
    pub operations: Vec<(Kopecks,&'static str,String,String,String)>,
    pub recent: Vec<(String,String,Kopecks,Kopecks,bool)>,
    pub receipt: String,
    pub accounting: String,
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
    pub email_links: bool,
}

pub struct AccountLicenseView {
    pub test_copy: bool,
    pub id: String,
    pub module_title: String,
    pub module_slug: String,
    pub license_key: String,
    pub status: String,
    pub status_label: &'static str,
    pub main_domain: String,
    pub test_domain: String,
    pub domain_changes_used: i16,
    pub max_domain_changes: i16,
}

pub struct AccountSubscriptionInvoiceView {
    pub id: String,
    pub cycle: i32,
    pub kind_label: &'static str,
    pub status: String,
    pub status_label: &'static str,
    pub amount: Kopecks,
    pub period_label: String,
    pub fiscal_label: &'static str,
    pub receipt_url: String,
}

pub struct AccountSubscriptionView {
    pub id: String,
    pub module_title: String,
    pub module_slug: String,
    pub plan_title: String,
    pub billing_model: String,
    pub model_label: &'static str,
    pub interval_label: String,
    pub status: String,
    pub status_label: &'static str,
    pub price_kopecks: Kopecks,
    pub period_end: String,
    pub cancel_at_period_end: bool,
    pub auto_renew: bool,
    pub card_last4: String,
    pub last_error: String,
    pub can_resume: bool,
    pub can_renew: bool,
    pub can_manage: bool,
    pub invoices: Vec<AccountSubscriptionInvoiceView>,
}

pub struct DomainPair {
    pub id: String,
    pub order: String,
    pub title: String,
    pub main: String,
    pub test: String,
    pub can_add: bool,
    pub returned: bool,
    pub waiting: bool,
}

pub struct AccountPayment {
    pub id: String,
    pub title: String,
    pub cover: String,
    pub domains: String,
    pub total: Kopecks,
    pub until: String,
    pub checking: bool,
    pub test: bool,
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
    pub provider_status: [&'static str; 3],
    pub yandex_linked: bool,
    pub vk_linked: bool,
    pub sber_linked: bool,
    pub note: &'static str,
    pub library: Vec<activity::LibraryItem>,
    pub orders_page:u32,pub library_page:u32,pub orders_more:bool,pub library_more:bool,
    pub outstanding: Vec<AccountPayment>,
    pub purchases: Vec<(String, String, &'static str, bool, Kopecks, String)>,
    pub domain_pairs: Vec<DomainPair>,
    pub licenses: Vec<AccountLicenseView>,
    pub subscriptions: Vec<AccountSubscriptionView>,
    pub seller: bool,
    pub checkout: Option<String>,
    pub dm_email_notifications: bool,
}

#[derive(Template)]
#[template(path = "admin_passkey.html")]
pub struct AdminPasskeyTemplate {
    pub owner: bool,
    pub lang: String,
    pub has_key: bool,
    pub adding: bool,
}

#[derive(Template)]
#[template(path = "admin_security.html")]
pub struct AdminSecurityTemplate {
    pub notification_email: Option<String>,
    pub email_status: String,
    pub password_only:bool, pub providers:Vec<StaffProvider>,
    pub owner: bool,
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
    pub trust_native_email: bool,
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
    pub email_domains: String,
    pub email_domains_revision: i64,
}

pub mod locale;
pub mod site;
pub mod brand;

#[derive(Template)]
#[template(path = "admin_brand.html")]
pub struct BrandTemplate {
    pub lang: String,
    pub revision: i64,
    pub brand: brand::Brand,
    pub presets: &'static [brand::Preset],
    pub looks: &'static [(&'static str,&'static str)],
    pub master: String,
    pub saved_logos: Vec<brand::SavedBrandLogoView>,
    pub ai_ready: bool,
    pub ai_image_model: String,
}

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
    pub forum_translation: bool,
    pub exchange_translation: bool,
    pub vector: bool,
    pub model: String,
    pub embedding_model: String,
    pub daily_requests: i32,
    pub daily_tokens: i64,
    pub max_daily_tokens: i64,
    pub output_tokens: i32,
    pub reasoning_effort: &'static str,
    pub interactive_effort: &'static str,
    pub docs: bool,
    pub docs_voice: bool,
    pub docs_voice_streaming: bool,
    pub docs_voice_dictation: bool,
    pub audio_model: String,
    pub audio_realtime_model: String,
    pub image_model: String,
}

#[derive(Template)]
#[template(path = "admin_ai.html")]
pub struct AiSettingsTemplate {
    pub revision:i64,
    pub connection:String,
    pub profiles:Vec<TextProfileView>,
    pub translations:&'static str,
    pub editorial:&'static str,
    pub lang: String,
    pub settings: AiSettingsView,
    pub has_key: bool,
    pub vector_status: bool,
    pub index_status: &'static str,
}

pub struct TextProfileView {
    pub id: &'static str,
    pub title: &'static str,
    pub connected: bool,
    pub active: bool,
    pub model: String,
    pub param: String,
    pub options: Vec<String>,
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
    pub published_iso: String,
    pub modified_iso: String,
    pub publish_tg: bool,
    pub publish_max: bool,
    pub publish_vk: bool,
    pub publish_dzen_rss: bool,
    pub cover_url: String,
    pub dzen_category: String,
    pub tags_csv: String,
}

#[derive(Template)]
#[template(path = "news.html")]
pub struct NewsTemplate {
    pub related_modules: Vec<BlogModule>,
    pub recommended: bool,
    pub lang: String,
    pub items: Vec<NewsItem>,
    pub article: bool,
    pub news_article_json: String,
}

#[derive(Template)]
#[template(path = "admin_news.html")]
pub struct AdminNewsTemplate {
    pub letter: String,
    pub dzen_direct: bool,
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

#[derive(Clone, Debug)]
pub struct TransferSourceSummary {
    pub id: String,
    pub address: String,
    pub phase: String,
    pub proved: bool,
    pub token: String,
    pub reason: String,
}

#[derive(Template)]
#[template(path = "seller_transfer.html")]
pub struct SellerTransferTemplate {
    pub lang: String,
    pub categories: Vec<(String, String)>,
    pub sources: Vec<TransferSourceSummary>,
    pub verified_count: usize,
    pub active_queued: i64,
    pub active_total: i64,
    pub vcs_count: i64,
    pub prefix: &'static str,
}

#[derive(Template)]
#[template(path = "partials/transfer_sources.html")]
pub struct TransferSourcesPartialTemplate {
    pub sources: Vec<TransferSourceSummary>,
    pub verified_count: usize,
    pub status_msg: String,
    pub status_tone: String,
}

#[derive(Default)]
pub struct SellerProduct {
    pub demand_topics: Vec<String>,
    pub search_title: String,
    pub search_description: String,
    pub faq: Vec<(String, String)>,
    pub featured: bool,
    pub id: String,
    pub slug: String,
    pub title: String,
    pub summary: String,
    pub gallery: Vec<(String, String, String)>,
    pub gallery_revision: String,
    pub videos: Vec<(String,String,bool)>,
    pub inline_videos: Vec<String>,
    pub featured_video: String,
    pub card_cover: String,
    pub default_cover: String,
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
    pub listing:(String,String,String,String,String),
    pub demand_topic_options: Vec<String>,
    pub specs:Vec<SpecGroup>,
    pub test_copy: bool,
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


#[derive(Default)]
pub struct PurchaseTerms {
    pub update_months: i16,
    pub support_months: i16,
}

#[derive(Default)]
pub struct PurchaseWindow {
    pub owned: bool,
    pub expired: bool,
    pub updates: String,
    pub support: String,
    pub legacy: bool,
    pub changes: Vec<(String, String, String)>,
}

pub struct DownloadGroup {
    pub version: String,
    pub files: Vec<DownloadView>,
}

pub struct DownloadView {
    pub href: String,
    pub version: String,
    pub label: String,
    pub filename: String,
    pub size: String,
    pub size_bytes: i64,
}


#[derive(Template)]
#[template(path = "cloud_order.html")]
pub struct CloudOrderTemplate {
    pub cart_lines:Vec<(String,String,String,Kopecks,bool,String,String)>,
    pub view: &'static str,
    pub ordered: String,
    pub review_url: Option<String>,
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
    pub embedded: bool,
    pub is_test: bool,
    pub paid: bool,
    pub live_poll: bool,
    pub qty: i32,
    pub unit: Kopecks,
    pub total: Kopecks,
    pub refunded: Option<Kopecks>,
    pub domain_pairs: Vec<DomainPair>,
    pub domains: Vec<String>,
    pub receipts: Vec<(String,String,String)>,
    pub receipt_email: String,
    pub receipt_pending: bool,
    pub smoke: bool,
    pub files: Vec<DownloadView>,
    pub license_status: Option<&'static str>,
}

#[derive(Template)]
#[template(path = "cloud_order.html", block = "order_card")]
pub struct CloudOrderCardBlockTemplate {
    pub cart_lines:Vec<(String,String,String,Kopecks,bool,String,String)>,
    pub view: &'static str,
    pub ordered: String,
    pub review_url: Option<String>,
    pub invoice: Option<InvoiceDetails>,
    pub documents: Vec<(String, &'static str, bool)>,
    pub id: String,
    pub slug: String,
    pub module_id: String,
    pub title: String,
    pub status: &'static str,
    pub activation: &'static str,
    pub can_pay: bool,
    pub embedded: bool,
    pub is_test: bool,
    pub paid: bool,
    pub live_poll: bool,
    pub qty: i32,
    pub unit: Kopecks,
    pub total: Kopecks,
    pub refunded: Option<Kopecks>,
    pub domain_pairs: Vec<DomainPair>,
    pub domains: Vec<String>,
    pub receipts: Vec<(String,String,String)>,
    pub receipt_email: String,
    pub receipt_pending: bool,
    pub smoke: bool,
    pub files: Vec<DownloadView>,
    pub license_status: Option<&'static str>,
}

mod integration_text;
pub use integration_text::IntegrationText;

pub struct IntegrationConfig {
    pub builtin: bool,
    pub deferred: bool,
    pub watermark: bool,
    pub endpoint: String,
    pub enabled: bool,
    pub amounts: bool,
    pub domains: bool,
    pub collect: bool,
    pub test_domains: bool,
    pub subscription_events: bool,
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

pub struct PlanPreview {
    pub id: String,
    pub title: String,
    pub code: String,
    pub amount: i64,
    pub interval: String,
    pub enabled: bool,
    pub recommended: bool,
    pub description: String,
    pub subscribers_count: i64,
    pub lines: Vec<String>,
}

pub struct ForensicCheckRow {
    pub id: String,
    pub filename: String,
    pub checked_at: String,
    pub module_title: String,
    pub confidence_pct: i16,
    pub channels_count: usize,
    pub buyer_name: String,
    pub order_id: String,
    pub version: String,
}

pub struct WatermarkKeyHistoryRow {
    pub generation: i32,
    pub fingerprint: String,
    pub created_at: String,
    pub is_active: bool,
}

#[derive(Template)]
#[template(path = "watermark_inspect_result.html")]
pub struct WatermarkInspectResultTemplate {
    pub filename: String,
    pub uploaded_sha256: String,
    pub confidence_pct: i16,
    pub matched_via: String,
    pub found: bool,
    pub buyer_name: String,
    pub buyer_id: String,
    pub order_id: String,
    pub module_title: String,
    pub module_slug: String,
    pub version: String,
    pub issued_at: String,
    pub issue_id: String,
    pub layer1_extra: bool,
    pub layer2_lehmer: bool,
    pub layer3_tardos: bool,
    pub layer4_xml_eocd: bool,
    pub layer4_xml_only: bool,
    pub layer4_eocd_only: bool,
    pub detected_token_hex: String,
    pub extracted_dos_bits_hex: String,
    pub extracted_order_signature_hex: String,
    pub error_message: String,
    pub is_admin_global: bool,
}

#[derive(Template)]
#[template(path = "admin_watermark.html")]
pub struct AdminWatermarkTemplate {
    pub lang: String,
    pub key_ready: bool,
    pub key_source: String,
    pub key_fingerprint: String,
    pub key_generation: i32,
    pub updated_at: String,
    pub auth_settings_ready: bool,
    pub enforce_all_paid: bool,
    pub default_new_modules: bool,
    pub paid_modules_total: i64,
    pub paid_modules_marked: i64,
    pub issues_total: i64,
    pub checks_total: i64,
    pub generated_key_once: String,
    pub notice: String,
    pub error: String,
    pub key_history: Vec<WatermarkKeyHistoryRow>,
    pub recent_checks: Vec<ForensicCheckRow>,
}

#[derive(Template)]
#[template(path = "seller_integrations.html")]
pub struct SellerIntegrationTemplate {
    pub update_months: i16,
    pub support_months: i16,
    pub paid_module: bool,
    pub terms_saved: bool,
    pub plans: Vec<PlanPreview>,
    pub sub_acquiring_ready: bool,
    pub sub_kassir_ready: bool,
    pub sub_autopay_ready: bool,
    pub watermark_key_ready: bool,
    pub watermark_global_enforced: bool,
    pub forensic_checks: Vec<ForensicCheckRow>,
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
    pub collection_json: String,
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

#[cfg(test)]
mod gallery_editor_tests {
    use super::*;

    #[test]
    fn gallery_forms_submit_to_the_author_or_admin_route() {
        for prefix in ["/seller/modules", "/admin/modules"] {
            let editor = SellerProductTemplate { listing: Default::default(), specs:vec![],
            demand_topic_options: Vec::new(),
                test_copy: true,
                lang: "ru".into(),
                item: SellerProduct { id: "example".into(), ..Default::default() },
                prefix, categories: vec![], extra_categories: vec![], volume: vec![],
                promotions: vec![], coupons: vec![], preview: None,
            };
            let html = editor.render().expect("seller gallery");
            assert!(html.contains(&format!("action=\"{prefix}/example/gallery\"")));
        }
    }
}

#[derive(Template)]
#[template(path = "author_application.html")]
pub struct AuthorApplicationTemplate {
    pub quota: i32,
    pub cap: i64,
    pub first_rate: i16,
    pub remaining: i64,
    pub direct: i16,
    pub direct_label: String,
    pub base: i16,
    pub extra: i16,
    pub lang: String,
    pub status: String,
    pub name: String,
    pub proposal: String,
    pub feedback: String,
}
pub struct ApplicationRow {
    pub id: String,
    pub name: String,
    pub account: String,
    pub proposal: String,
    pub date: String,
}
#[derive(Template)]
#[template(path = "admin_applications.html")]
pub struct AdminApplicationsTemplate {
    pub lang: String,
    pub rows: Vec<ApplicationRow>,
}
pub mod recovery;
pub mod monitor;
pub mod activity;

pub struct StaffAccessRow {
    pub id:String,pub name:String,pub email:String,pub owner:bool,pub password_only:bool,
    pub active:bool,pub key:bool,pub outstanding:bool,pub fee:String,
}
#[derive(Template)]
#[template(path="admin_access_list.html")]
pub struct AdminAccessList{pub lang:String,pub rows:Vec<StaffAccessRow>}
#[derive(Template)]
#[template(path="admin_access_result.html")]
pub struct AdminAccessResult{pub lang:String,pub title:String,pub note:String,pub secret:String,pub label:String}
#[derive(Template)]
#[template(path="admin_access_accept.html")]
pub struct AdminAccessAccept{pub lang:String}

#[derive(Template)]
#[template(path = "staff_oauth_resume.html")]
pub struct StaffOAuthResume { pub passkey: bool }

#[derive(Template)]
#[template(path="staff_oauth_result.html")]
pub struct StaffOAuthResult {pub lang:String,pub heading:String,pub message:String,pub token:String,pub destination:String}

pub struct Policy {
    pub mode:String,pub bank:String,pub rev:i64,pub start:String,pub min_business:i64,pub min_tochka:i64,pub min_tbank:i64,pub account:String,
}
pub struct BalanceRow {pub transmitted:String,pub waiting:String,pub seller:String,pub mode:String,pub source:String,pub held:String,pub mature:String,pub booked:String,pub sent:String,pub review:i64,pub lines:i64}
pub struct TrialRow {pub id:String,pub bank:String,pub rail:String,pub position:i16,pub amount:String,pub state:String,pub label:String}
#[derive(Template)]
#[template(path="admin_payouts.html")]
pub struct BankPayouts {pub statement_sync: Vec<(String,String,String,String)>,pub incidents:Vec<(String,String,String)>,pub unmatched:Vec<(String,String,String)>,pub coverage:Vec<(String,String,String,String,i64,bool)>,pub diagnostics:(String,i64,i64,i64),pub reports:Vec<(String,String,String,String,String)>,pub report_lines:Vec<(String,String,String,String)>,pub lang:String,pub bank_tochka:bool,pub bank_tbank:bool,pub banks:Vec<(String,String)>,pub sellers:Vec<(String,String)>,pub checks:Vec<(String,String,String)>,pub instructions:Vec<InstructionRow>,pub pilot:bool,pub policy:Policy,pub balances:Vec<BalanceRow>,pub accounts:Vec<(String,String,String)>,pub rows:Vec<TrialRow>,pub request_id:String}
#[derive(Template)]
#[template(path="author_payouts.html")]
pub struct AuthorPayouts {pub pay:exchange::PayPanel,pub reasons:Vec<(String,String,String)>,pub reports:Vec<(String,String,String,String,String)>,pub report_lines:Vec<(String,String,String,String)>,pub lang:String,pub instructions:Vec<InstructionRow>,pub policy:Policy,pub balances:Vec<BalanceRow>}

pub struct InstructionRow{pub needs_approval:bool,pub has_archive:bool,pub bank_reference:String,pub mask:String,pub id:String,pub order:String,pub seller:String,pub mode:String,pub bank:String,pub amount:String,pub state:String,pub label:String}

#[derive(Template)]
#[template(path = "admin_email_confirm.html")]
pub struct StaffEmailConfirm { pub token: String }

#[derive(Template)]
#[template(path = "admin_inbox_results.html")]
pub struct AdminInboxBlock { pub threads: Vec<ThreadSummary>, pub unread: bool }

#[derive(Template)]
#[template(path = "admin_npd_register.html")]
pub struct AdminNpdRegister {
    pub settlements: Vec<(String,String,String,String,String,Option<i64>,String)>,
    pub offsets: Vec<(String,String,i64,String)>,
    pub pilot: Option<(String,String,String)>,
    pub modules: Vec<(String,String)>,
    pub summaries: Vec<(String,i16,String,String,i64,i64,i64,i64,i64,i64)>,
    pub events: Vec<(String,String,i16,String,String,String,String,i64,String,String)>,
    pub postings: Vec<(String,String,String,i64,String,String)>,
    pub kkt: bool,
    pub acquiring: bool,
}

#[derive(Template)]
#[template(path = "author_npd_register.html")]
pub struct AuthorNpdRegister {
    pub offsets: Vec<(String,String,i64,String)>,
    pub lang: String,
    pub summaries: Vec<(String,i16,String,String,i64,i64,i64,i64,i64,i64)>,
    pub events: Vec<(String,String,i16,String,String,String,String,i64,String,String)>,
    pub drafts: Vec<(String,String,i64,i64)>,
    pub legacy: i64,
}

fn npd_money(value: &i64) -> String {
    match value {
        0 => "0 ₽".into(),
        ..0 => format!("−{}", Kopecks(value.saturating_abs())),
        _ => Kopecks(*value).to_string(),
    }
}

#[derive(Template)]
#[template(path="avatar.html")]
pub struct AvatarEditor {
    pub lang: String,
    pub area: String,
    pub name: String,
    pub photo: String,
}

#[derive(Template)]
#[template(path="support_stages.html")]
pub struct SupportStages {
    pub lang:String,
    pub stages:Vec<(String,String,i32,String,Kopecks,String,bool)>,
}

#[derive(Template)]
#[template(path = "growth_report.html")]
pub struct GrowthReportTemplate {
    pub metrics: Vec<(String, i64)>,
    pub demand: Vec<(&'static str, i64)>,
    pub cohorts: Vec<roadmap::GrowthCohortRow>,
    pub module_conversions: Vec<roadmap::GrowthModuleConversionRow>,
    pub transfer_funnel: Vec<roadmap::GrowthFunnelRow>,
    pub program50_used: i64,
}

#[derive(Template)]
#[template(path = "editorial_plan.html")]
pub struct EditorialPlanTemplate {
    pub today: String,
    pub tasks: Vec<(String,String,String,i64,String,String,bool)>,
    pub ideas: Vec<(String,String,i64)>,
    pub stats: Vec<(String,String,i64,i64,i64,bool)>,
    pub matches: Vec<(String,String,String)>,
    pub checked: String,
    pub message: String,
    pub status: String,
    pub drafts: bool,
    pub vector: bool,
}

#[derive(Clone,serde::Serialize,serde::Deserialize)]
pub struct NewsConfig {
 #[serde(default)] pub follow:bool,
 #[serde(default="covers_default")] pub covers:bool,
 #[serde(default)] pub daily:bool,
 #[serde(default)] pub publish_daily:bool,
 #[serde(default="digest_weekly_default")] pub digest_weekly:bool,
 #[serde(default="digest_weekday_default")] pub digest_weekday:i32,
 pub hour:i32,pub days:i32,
 #[serde(default)] pub mail:bool,
 pub host:String,pub senders:String,
 #[serde(default)] pub web:bool,
 #[serde(default)] pub plan_query:bool,
 #[serde(default)] pub yandex:bool,
 pub folder:String,pub query:String,pub rules:String,pub feeds:String,pub links:String,pub instructions:String,
}
fn covers_default() -> bool { true }
fn digest_weekly_default() -> bool { true }
fn digest_weekday_default() -> i32 { 5 }
pub struct NewsSourceView {
 pub url: String,
 pub title: String,
 pub meta: String,
 pub quote: String,
}
pub struct NewsRun {
 pub time: String,
 pub status: String,
 pub status_kind: String,
 pub stats_line: String,
 pub summary: String,
 pub draft: String,
 pub selected_sources: Vec<NewsSourceView>,
 pub other_sources: Vec<NewsSourceView>,
}
pub struct NewsroomStats {
 pub drafts_7d: i64,
 pub skips_7d: i64,
 pub errors_7d: i64,
 pub has_active: bool,
 pub weekday_label: String,
}
#[derive(Template)]
#[template(path="admin_newsroom.html")]
pub struct NewsroomTemplate {
 pub lang: String,
 pub revision: i64,
 pub c: NewsConfig,
 pub password: bool,
 pub key: bool,
 pub stats: NewsroomStats,
 pub rows: Vec<NewsRun>,
}
#[derive(Template)]
#[template(path="admin_newsroom_live.html")]
pub struct NewsroomLivePartialTemplate {
 pub c: NewsConfig,
 pub stats: NewsroomStats,
 pub rows: Vec<NewsRun>,
}

pub struct BasketItem { pub slug:String, pub title:String, pub price:Kopecks }
#[derive(Template)]
#[template(path="basket.html")]
pub struct Basket { pub lang:String, pub items:Vec<BasketItem>, pub total:Kopecks }

#[derive(Template)]
#[template(path = "fiscal_review.html")]
pub struct FiscalReview {
    pub reference:String,
    pub lang: String,
    pub rows: Vec<ReviewRow>,
}

pub struct ReviewRow {
    pub lines:Vec<String>,
    pub storage:String, pub sign:String, pub stamp:String, pub link:String,
    pub recipient:String, pub address:String, pub origin:String, pub basis:String, pub sent:String,
    pub job: String,
    pub order: String,
    pub kind: String,
    pub sum: String,
    pub fd: String,
    pub status: String,
    pub id: String,
    pub reason: String,
    pub stage: String,
}

#[derive(Template)]
#[template(path = "cart_checkout.html")]
pub struct CartCheckout {
    pub preview:bool,
    pub lang: String,
    pub email: String,
    pub request: String,
    pub lines: Vec<CartModule>,
    pub total: Kopecks,
}

pub struct CartModule {
    pub terms: PurchaseTerms,
    pub product: BasketItem,
    pub cover: String,
    pub domains: bool,
    pub test: bool,
    pub later: bool,
}

#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct ScreenshotSettings {
    pub quality: u8,
    pub speed: u8,
    pub max_side: u16,
}

impl Default for ScreenshotSettings {
    fn default() -> Self {
        Self { quality: 60, speed: 5, max_side: 1920 }
    }
}

impl ScreenshotSettings {
    pub fn valid(&self) -> bool {
        (30..=100).contains(&self.quality)
            && (4..=10).contains(&self.speed)
            && (640..=3072).contains(&self.max_side)
    }
}

#[derive(Clone)]
pub struct SpecGroup{pub id:i64,pub kind:String,pub label:String,pub values:Vec<(i64,String,bool)>}
#[derive(Template)]
#[template(path="admin_specs.html")]
pub struct SpecDesk{pub lang:String,pub groups:Vec<SpecGroup>}

#[derive(Template)]
#[template(path="admin_press.html")]
pub struct PressDesk{
 pub lang:String,pub revision:i64,pub links:bool,pub plans:bool,pub refresh:bool,pub inspections:bool,
 pub launches:String,pub releases:String,pub rows:Vec<(String,String,String,String,String,i64,i64,String)>,
 pub queue:Vec<(String,String,String)>,pub stats:String
}
#[derive(Template)]
#[template(path="admin_vk.html")]
pub struct VkDesk{
 pub lang:String,pub peer:i64,pub connected:bool,pub can_write:bool,pub nonce:i32,
 pub rows:Vec<(i64,String,String)>,pub next:u32,pub previous:u32,pub offset:u32
}


#[derive(Template)]
#[template(path = "subscription_checkout.html")]
pub struct SubscriptionCheckoutTemplate {
    pub tariff_revision: String,
    pub update_offer: bool,
    pub licenses:Vec<(String,String)>,
    pub lang: String,
    pub plan_id: String,
    pub module_slug: String,
    pub module_title: String,
    pub author_name: String,
    pub plan_title: String,
    pub billing_model: String,
    pub model_label: &'static str,
    pub interval_label: String,
    pub interval_short: String,
    pub price: Kopecks,
    pub rights_price: Kopecks,
    pub support_price: Kopecks,
    pub support_schedule_label: &'static str,
    pub service_scope: String,
    pub description: String,
    pub trial_days: i16,
    pub grace_days: i16,
    pub buyer_email: String,
    pub acquiring_ready: bool,
    pub autopay_ready: bool,
    pub is_test: bool,
    pub error: String,
}

pub struct SubReceiptLineView {
    pub label: String,
    pub role_label: &'static str,
    pub amount: Kopecks,
}

#[derive(Template)]
#[template(path = "subscription_invoice.html", blocks = ["invoice_panel"])]
pub struct SubscriptionInvoiceTemplate {
    pub lang: String,
    pub invoice_id: String,
    pub subscription_id: String,
    pub module_slug: String,
    pub module_title: String,
    pub plan_title: String,
    pub kind_label: &'static str,
    pub status: String,
    pub status_label: &'static str,
    pub amount: Kopecks,
    pub period_start: String,
    pub period_end: String,
    pub buyer_email: String,
    pub auto_renew_requested: bool,
    pub is_test: bool,
    pub payable: bool,
    pub acquiring_ready: bool,
    pub payment_hint: String,
    pub last_error: String,
    pub fiscal_status: String,
    pub fiscal_status_label: &'static str,
    pub fiscal_receipt_url: String,
    pub fiscal_number: String,
    pub fiscal_document_number: String,
    pub fiscal_sign: String,
    pub lines: Vec<SubReceiptLineView>,
}

pub struct SellerSubInvoiceRow {
    pub id: String,
    pub cycle: i32,
    pub kind_label: &'static str,
    pub status: String,
    pub status_label: &'static str,
    pub amount: Kopecks,
    pub paid_at: String,
    pub fiscal_label: &'static str,
    pub fiscal_url: String,
}

pub struct SellerSubscriberRow {
    pub id: String,
    pub module_id: String,
    pub module_title: String,
    pub plan_title: String,
    pub model_label: &'static str,
    pub interval_short: String,
    pub buyer_mask: String,
    pub status: String,
    pub status_label: &'static str,
    pub price: Kopecks,
    pub period_end: String,
    pub next_charge_at: String,
    pub grace_until: String,
    pub last_error: String,
    pub card_last4: String,
    pub domains: String,
    pub auto_renew: bool,
    pub total_paid: Kopecks,
    pub fiscal_label: &'static str,
    pub invoices: Vec<SellerSubInvoiceRow>,
}

#[derive(Template)]
#[template(path = "seller_subscriptions.html")]
pub struct SellerSubscriptionsTemplate {
    pub lang: String,
    pub filter: String,
    pub query: String,
    pub page: i64,
    pub has_next: bool,
    pub active_count: i64,
    pub past_due_count: i64,
    pub paused_count: i64,
    pub pending_stages: i64,
    pub mrr_kopecks: Kopecks,
    pub auto_renew_pct: i64,
    pub churn_30d_pct: i64,
    pub policy_mode: String,
    pub sub_acquiring_ready: bool,
    pub sub_kassir_ready: bool,
    pub sub_autopay_ready: bool,
    pub rows: Vec<SellerSubscriberRow>,
    pub modules_links: Vec<(String, String, i64)>,
}

pub struct AdminFiscalJobRow {
    pub invoice_id: String,
    pub kind: String,
    pub installment: i32,
    pub state: String,
    pub state_label: &'static str,
    pub module_title: String,
    pub plan_title: String,
    pub buyer_email: String,
    pub amount: Kopecks,
    pub fiscal_source: String,
    pub fiscal_url: String,
    pub provider_document_id: String,
    pub last_error: String,
    pub created_at: String,
}

pub struct AdminDispatchRow {
    pub invoice_id: String,
    pub request_id: String,
    pub state: String,
    pub module_title: String,
    pub amount: Kopecks,
    pub bank_reference: String,
    pub started_at: String,
}

pub struct AdminSubscriptionRow {
    pub id: String,
    pub module_title: String,
    pub plan_title: String,
    pub model_label: &'static str,
    pub seller_name: String,
    pub buyer_email: String,
    pub status: String,
    pub status_label: &'static str,
    pub price: Kopecks,
    pub interval_short: String,
    pub auto_renew: bool,
    pub period_end: String,
    pub next_charge_at: String,
    pub grace_until: String,
    pub total_paid: Kopecks,
    pub fiscal_label: &'static str,
    pub last_error: String,
}

pub struct AdminPolicyLogRow {
    pub revision: i64,
    pub mode_label: &'static str,
    pub remind_before_days: i16,
    pub changed_at: String,
}

#[derive(Template)]
#[template(path = "admin_subscriptions.html")]
pub struct AdminSubscriptionsTemplate {
    pub reminders:String,pub retry_days:String,
    pub lang: String,
    pub acquiring_ready: bool,
    pub kassir_ready: bool,
    pub autopay_ready: bool,
    pub autopay_env_enabled: bool,
    pub policy_revision: i64,
    pub policy_mode: String,
    pub policy_label: &'static str,
    pub remind_before_days: i16,
    pub policy_edit: bool,
    pub policy_log: Vec<AdminPolicyLogRow>,
    pub notice: String,
    pub filter_status: String,
    pub filter_model: String,
    pub query: String,
    pub page: i64,
    pub has_next: bool,
    pub active_subs: i64,
    pub past_due_subs: i64,
    pub paused_subs: i64,
    pub mrr_kopecks: Kopecks,
    pub auto_renew_pct: i64,
    pub churn_30d_pct: i64,
    pub pending_jobs: i64,
    pub reconcile_jobs: i64,
    pub issued_jobs: i64,
    pub reconcile_dispatches: i64,
    pub subscriptions: Vec<AdminSubscriptionRow>,
    pub jobs: Vec<AdminFiscalJobRow>,
    pub dispatches: Vec<AdminDispatchRow>,
}

#[derive(Debug, Clone)]
pub struct AdminStorageTargetRow {
    pub id: String,
    pub slug: String,
    pub title: String,
    pub provider: String,
    pub provider_label: String,
    pub endpoint_url: String,
    pub region: String,
    pub bucket: String,
    pub key_prefix: String,
    pub path_style: bool,
    pub access_key_id: String,
    pub has_secret: bool,
    pub public_base_url: String,
    pub enabled: bool,
    pub role_write: bool,
    pub role_backup: bool,
    pub use_for_releases: bool,
    pub use_for_media: bool,
    pub priority: i32,
    pub is_primary: bool,
    pub test_state: String,
    pub tested_at: String,
    pub latency_label: String,
    pub test_error: String,
    pub synced_count: i64,
    pub pending_count: i64,
    pub failed_count: i64,
}

#[derive(Debug, Clone)]
pub struct AdminStorageBackupRunRow {
    pub id: String,
    pub trigger_label: String,
    pub status: String,
    pub status_label: String,
    pub targets_count: i32,
    pub total_objects: i32,
    pub uploaded_objects: i32,
    pub skipped_objects: i32,
    pub failed_objects: i32,
    pub size_mb: String,
    pub manifest_key: String,
    pub summary: String,
    pub started_at: String,
}

#[derive(Debug, Clone)]
pub struct AdminStorageAuditRow {
    pub action_label: String,
    pub target_title: String,
    pub details: String,
    pub created_at: String,
}

#[derive(Template)]
#[template(path = "admin_storage.html")]
pub struct AdminStorageTemplate {
    pub lang: String,
    pub notice: String,
    pub error_msg: String,
    pub encryption_ready: bool,
    pub allow_private_endpoints: bool,
    pub policy_revision: i64,
    pub policy_enabled: bool,
    pub write_mode: String,
    pub write_mode_label: String,
    pub serve_mode: String,
    pub serve_mode_label: String,
    pub primary_target_id: String,
    pub primary_serve_title: String,
    pub active_write_summary: String,
    pub backup_mode: String,
    pub backup_mode_label: String,
    pub active_backup_summary: String,
    pub backup_releases: bool,
    pub backup_media: bool,
    pub backup_db_manifest: bool,
    pub backup_retention_days: i32,
    pub backup_interval_hours: i32,
    pub local_cache_evict_after_sync: bool,
    pub last_backup_at: String,
    pub release_files_count: i64,
    pub media_files_count: i64,
    pub pending_replicas: i64,
    pub synced_replicas: i64,
    pub failed_replicas: i64,
    pub targets: Vec<AdminStorageTargetRow>,
    pub backup_runs: Vec<AdminStorageBackupRunRow>,
    pub audit_log: Vec<AdminStorageAuditRow>,
}

#[derive(Template)]
#[template(path="favorites.html")]
pub struct Favorites { pub lang:String }

#[derive(Template)]
#[template(path="release_policy.html")]
pub struct ReleasePolicy {
 pub default_mode:String,
 pub heartbeat:String,
 pub counts:(i64,i64,i64),pub history:Vec<(String,String,String,String)>,
 pub lang:String, pub q:String,
 pub choices:Vec<(String,String,String,String,String)>,
 pub rules:Vec<(String,String,String,bool,bool,bool,String,String,String,String)>,
 pub findings:Vec<(String,String,String,String,String,String,bool,String,bool,String)>,
}

pub struct LabReview {
    pub id:String,
    pub module_id:String,
    pub title:String,
    pub version:String,
    pub previous:String,
    pub phase:String,
    pub status:String,
    pub lab_profile:String,
    pub evidence_tier_label:String,
    pub network_isolation_label:String,
    pub outbound_warning:String,
    pub runs:Vec<String>,
    pub screens:Vec<String>,
    pub draft:String,
    pub pages:Vec<(String,String,String)>,
    pub updated:String,
    pub summary:String,
}
#[derive(Template)]
#[template(path="seller_lab.html")]
pub struct SellerLabTemplate {
    pub lang:String,
    pub reviews:Vec<LabReview>,
}

#[derive(Clone,serde::Serialize,serde::Deserialize)]
#[serde(default)]
pub struct GuardianPolicy {
    pub use_knowledge: bool,
    pub reputation: bool,
    pub score_days: i32,
    pub vote_points: i32,
    pub solution_points: i32,
    pub violation_points: i32,
    pub trusted_points: i32,
    pub articles: bool,
    pub article_days: i32,
    pub article_people: i32,
    pub article_wait: i32,
    pub article_daily: i32,
    pub article_tokens: i32,
    pub article_prompt: String,

    pub model: String,
    pub review_prompt: String,
    pub guide: String,
    pub rules: String,
    pub watch: String,
    pub ai_calls: i32,
    pub confidence: i32,
    pub burst: i32,
    pub pause: i32,
    pub max_actions: i32,
    pub flood: i32,
    pub spam: i32,
    pub abuse: i32,
    pub fraud: i32,
    pub poach: i32,
    pub danger: i32,
    pub bypass: i32,

    pub ai: bool,
    pub mentions: bool,
    pub suggest: bool,
    pub delay: i32,
    pub hourly: i32,
    pub images: bool,
    pub aliases: bool,
    pub reactions: bool,
    pub links: bool,
    pub ip: bool,
    pub auto: bool,
    pub threshold: i32,
    pub period: i32,
    pub minutes: i32,
    pub slow: i32,
    pub days: i32,
    pub reports: i32,
    pub domains: String,
    pub banned: String,
    pub voice: String,
}
impl Default for GuardianPolicy {
    fn default() -> Self {
        Self {
            use_knowledge: true,
            reputation: true,
            score_days: 180,
            vote_points: 1,
            solution_points: 5,
            violation_points: 3,
            trusted_points: 20,
            articles: true,
            article_days: 7,
            article_people: 2,
            article_wait: 60,
            article_daily: 2,
            article_tokens: 1500,
            article_prompt: "Объясни владельцу магазина признаки проблемы, причину, проверенные шаги решения и способ проверить результат. Используй заголовки Markdown и нумерованные шаги. Указывай версию только из обсуждения.".into(),

            model: "".into(),
            review_prompt: "Проверяй оскорбления, навязчивую рекламу, увод заказов, мошенничество и опасные советы. Не путай обсуждение настроек с попыткой обменяться контактами.".into(),
            guide: "Сначала уточни версию OpenCart, PHP и текст ошибки, если данных недостаточно. Рекомендуй только подходящие по версии модули из списка. Используй приведённые выдержки из документации. Если нужна работа специалиста, предложи Биржу.".into(),
            rules: "Не публикуйте контакты, пароли и ключи. Для заказов используйте Биржу. Уважайте собеседников.".into(),
            watch: "обойти гаранта,предоплата в личку".into(),
            ai_calls: 45,
            confidence: 95,
            burst: 30,
            pause: 12,
            max_actions: 10,
            flood: 15,
            spam: 60,
            abuse: 30,
            fraud: 1440,
            poach: 60,
            danger: 60,
            bypass: 60,
            ai: true,
            mentions: true,
            suggest: true,
            delay: 180,
            hourly: 4,
            images: true,
            aliases: true,
            reactions: true,
            links: true,
            ip: true,
            auto: true,
            threshold: 3,
            period: 24,
            minutes: 15,
            slow: 3,
            days: 30,
            reports: 3,
            domains: "miropencart.ru,docs.miropencart.ru,github.com,opencart.com".into(),
            banned: "-".into(),
            voice: "Спокойно,коротко,доброжелательно".into(),
        }
    }
}

mod editorial_mail;
pub use editorial_mail::*;
