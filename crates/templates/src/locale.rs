use std::{collections::HashMap, sync::LazyLock};

pub const LANGUAGES: &[(&str, &str)] = &[
    ("ru", "Русский"), ("en", "English"), ("de", "Deutsch"), ("es", "Español"),
    ("fr", "Français"), ("uk", "Українська"), ("kk", "Қазақша"), ("be", "Беларуская"),
    ("uz", "Oʻzbekcha"), ("az", "Azərbaycan"), ("hy", "Հայերեն"), ("ka", "ქართული"),
];

#[derive(Clone, Debug)]
pub struct LanguageLink {
    pub code: &'static str,
    pub label: &'static str,
    pub url: String,
}

#[derive(Clone, Debug)]
pub struct Page {
    pub locale: String,
    pub on_docs: bool,
    pub route: String,
    pub active_section: String,
    pub docs_origin: String,
    pub market_origin: String,
    pub news_feed: bool,
    pub signed_in: bool,
    pub canonical: String,
    pub original: String,
    pub original_language: String,
    pub default_url: String,
    pub noindex: bool,
    pub alternates: Vec<LanguageLink>,
    pub languages: Vec<LanguageLink>,
}

impl Default for Page {
    fn default() -> Self {
        Self {
            locale: "ru".into(),
            on_docs: false,
            route: String::new(),
            active_section: String::new(),
            docs_origin: String::new(),
            market_origin: String::new(),
            news_feed: false,
            signed_in: false,
            canonical: String::new(),
            original: String::new(),
            original_language: String::new(),
            default_url: String::new(),
            noindex: false,
            alternates: Vec::new(),
            languages: Vec::new(),
        }
    }
}

impl Page {
    pub fn vitals_group(&self) -> &'static str {
        if self.canonical.is_empty() || self.noindex {return "";}
        if self.on_docs {return "docs";}
        match self.route.trim_start_matches('/').split('/').next().unwrap_or("") {
            "" => "home", "catalog" => "catalog", "module" => "module", "forum" => "forum",
            "blog" | "news" => "article", _ => "",
        }
    }

    pub fn is_catalog_section(&self, slug: &str) -> bool {
        !self.on_docs
            && self
                .route
                .strip_prefix("/catalog/")
                .is_some_and(|rest| rest == slug)
    }
}

pub fn section_for_route(on_docs: bool, route: &str) -> &'static str {
    if on_docs {
        return "docs";
    }
    let clean = route.trim_start_matches('/');
    let first = clean.split('/').next().unwrap_or("");
    match first {
        "" => "home",
        "docs-portal" => "docs",
        "catalog" | "module" | "checkout" => "catalog",
        "forum" => "forum",
        "authors" => "authors",
        "blog" => "blog",
        "news" => "news",
        "contact-admin" => "contact-admin",
        "legal" => match clean.strip_prefix("legal/") {
            Some("offer") => "offer",
            Some("author-offer") => "author-offer",
            Some("author-tax-memo") => "author-tax-memo",
            Some("author-tariffs") => "author-tariffs",
            Some("privacy") => "privacy",
            Some("refund-policy") => "refund",
            _ => "",
        },
        _ => "",
    }
}

pub fn path(lang: &str, path: &str) -> String {
    if lang == "ru" {
        path.to_owned()
    } else {
        format!("/{lang}{path}")
    }
}

type Dictionary = HashMap<String, HashMap<String, String>>;

pub fn translate<'a>(lang: &str, text: &'a str) -> &'a str {
    static LABELS: LazyLock<Dictionary> = LazyLock::new(|| {
        serde_json::from_str(include_str!("../locales/ui.json")).expect("valid interface dictionary")
    });
    LABELS.get(lang).and_then(|labels| labels.get(text)).map_or(text, String::as_str)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_routes_to_nav_sections() {
        assert_eq!(section_for_route(false, "/"), "home");
        assert_eq!(section_for_route(false, "/catalog"), "catalog");
        assert_eq!(section_for_route(false, "/catalog/seo"), "catalog");
        assert_eq!(section_for_route(false, "/module/demo"), "catalog");
        assert_eq!(section_for_route(false, "/checkout/demo"), "catalog");
        assert_eq!(section_for_route(false, "/docs-portal"), "docs");
        assert_eq!(section_for_route(true, "/demo/setup"), "docs");
        assert_eq!(section_for_route(false, "/legal/offer"), "offer");
        let page = Page {
            route: "/catalog/payment".into(),
            ..Page::default()
        };
        assert!(page.is_catalog_section("payment"));
        assert!(!page.is_catalog_section("seo"));
    }
}
