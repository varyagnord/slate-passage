use askama::{FastWritable, Template, Values};
use std::fmt;

/// Zero-allocation форматирование денег из копеек (BIGINT) через Askama FastWritable
#[derive(Debug, Clone, Copy, Default)]
pub struct Kopecks(pub i64);

impl FastWritable for Kopecks {
    fn write_into(&self, dest: &mut dyn fmt::Write, _values: &dyn Values) -> askama::Result<()> {
        if self.0 <= 0 {
            dest.write_str("Бесплатно")?;
        } else {
            let rub = self.0 / 100;
            write!(dest, "{rub} ₽")?;
        }
        Ok(())
    }
}

impl fmt::Display for Kopecks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0 <= 0 {
            f.write_str("Бесплатно")
        } else {
            write!(f, "{} ₽", self.0 / 100)
        }
    }
}

/// Современные кастомные фильтры Askama 0.15/0.16+ с #[askama::filter_fn] и &dyn Values
pub mod filters {
    use askama::Values;

    #[askama::filter_fn]
    pub fn protection_label(code: &str, _values: &dyn Values) -> askama::Result<&'static str> {
        Ok(match code {
            "none" => "Открытый исходный код",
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
}

#[derive(Debug, Clone)]
pub struct ModuleCardView {
    pub slug: String,
    pub title: String,
    pub summary: String,
    pub author: String,
    pub is_free: bool,
    pub price: Kopecks,
    pub builds_label: String,
    pub php_label: String,
    pub rating: f64,
    pub reviews_count: i32,
    pub docs_url: String,
}

#[derive(Template)]
#[template(path = "home.html")]
pub struct HomeTemplate {
    pub lang: String,
    pub docs_domain: String,
    pub docs_origin: String,
    pub featured_modules: Vec<ModuleCardView>,
    pub newest_modules: Vec<ModuleCardView>,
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
    pub author_name: String,
    pub is_free: bool,
    pub price: Kopecks,
    pub builds: Vec<String>,
    pub php_versions: Vec<String>,
    pub protection: String,
    pub download_source: String,
    pub version: String,
    pub rating: f64,
    pub reviews_count: i32,
    pub docs_url: String,
    pub docs_pages_count: i64,
    pub volume_discounts: Vec<VolumeDiscountView>,
    pub reviews: Vec<ReviewView>,
}

/// Современный HTMX-рендер только блока отзывов без дублирования шаблона (Askama block = "...")
#[derive(Template)]
#[template(path = "module_detail.html", block = "reviews_list")]
pub struct ModuleReviewsBlockTemplate {
    pub slug: String,
    pub reviews: Vec<ReviewView>,
}

#[derive(Debug, Clone)]
pub struct DocNavItem {
    pub slug: String,
    pub title: String,
    pub is_active: bool,
}

#[derive(Template)]
#[template(path = "docs_portal.html")]
pub struct DocsPortalTemplate {
    pub lang: String,
    pub main_site_url: String,
    pub module_slug: String,
    pub module_title: String,
    pub module_version: String,
    pub active_slug: String,
    pub active_title: String,
    pub active_html: String,
    pub nav_items: Vec<DocNavItem>,
}

#[derive(Template)]
#[template(path = "seller_editor.html")]
pub struct SellerEditorTemplate {
    pub lang: String,
    pub mode: String,
    pub target_title: String,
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
