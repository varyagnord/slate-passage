use std::{collections::HashMap, sync::LazyLock};

pub const LANGUAGES: &[(&str, &str)] = &[
    ("ru", "Русский"), ("en", "English"), ("de", "Deutsch"), ("es", "Español"),
    ("fr", "Français"), ("uk", "Українська"), ("kk", "Қазақша"), ("be", "Беларуская"),
    ("uz", "Oʻzbekcha"), ("az", "Azərbaycan"), ("hy", "Հայերեն"), ("ka", "ქართული"),
    ("ro", "Română (Moldova)"), ("sr", "Српски"),
];

#[derive(Clone, Debug)]
pub struct LanguageLink {
    pub code: &'static str,
    pub label: &'static str,
    pub url: String,
}

#[derive(Clone, Debug)]
pub struct Page {
    pub live_scope: String,
    pub writing_key: String,
    pub locale: String,
    pub on_docs: bool,
    pub route: String,
    pub active_section: String,
    pub docs_origin: String,
    pub market_origin: String,
    pub news_feed: bool,
    pub signed_in: bool,
    pub is_seller: bool,
    pub is_admin: bool,
    pub viewer_photo: String,
    pub viewer_name: String,
    pub canonical: String,
    pub original: String,
    pub original_language: String,
    pub default_url: String,
    pub noindex: bool,
    pub page_number: u32,
    pub prev_url: String,
    pub next_url: String,
    pub alternates: Vec<LanguageLink>,
    pub languages: Vec<LanguageLink>,
}

impl Default for Page {
    fn default() -> Self {
        Self {
            live_scope:String::new(),
            writing_key: String::new(),
            locale: "ru".into(),
            on_docs: false,
            route: String::new(),
            active_section: String::new(),
            docs_origin: String::new(),
            market_origin: String::new(),
            news_feed: false,
            signed_in: false,
            is_seller: false,
            is_admin: false,
            viewer_photo: String::new(),
            viewer_name: String::new(),
            canonical: String::new(),
            original: String::new(),
            original_language: String::new(),
            default_url: String::new(),
            noindex: false,
            page_number: 1,
            prev_url: String::new(),
            next_url: String::new(),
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
            "" => "home", "catalog" => "catalog", "module" => "module", "forum" => "forum", "exchange" => "exchange",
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

    pub fn has_account_menu(&self) -> bool {
        !self.on_docs && (self.signed_in || self.is_admin)
    }

    pub fn in_seller_cabinet(&self) -> bool {
        self.route == "/seller" || self.route.starts_with("/seller/")
    }

    pub fn in_account(&self) -> bool {
        self.route == "/account" || self.route.starts_with("/account/")
    }

    pub fn seller_section(&self) -> &'static str {
        if self.route == "/seller/messages" || self.route.starts_with("/seller/messages/") {
            "messages"
        } else if self.route == "/seller/notifications" || self.route.starts_with("/seller/notifications/") {
            "notifications"
        } else if self.route == "/seller/payouts/npd" || self.route.starts_with("/seller/payouts/npd/") {
            "npd"
        } else if self.route == "/seller/payouts" || self.route.starts_with("/seller/payouts/") {
            "payouts"
        } else if self.route == "/seller/agreements" || self.route.starts_with("/seller/agreements/") {
            "agreements"
        } else if self.route == "/seller/videos" || self.route.starts_with("/seller/videos/") {
            "videos"
        } else if self.route == "/seller/subscriptions" || self.route.starts_with("/seller/subscriptions/") {
            "subscriptions"
        } else if self.route == "/seller/transfer" || self.route.starts_with("/seller/transfer/") {
            "transfer"
        } else if self.route == "/seller/modules" || self.route.starts_with("/seller/modules/") {
            "modules"
        } else {
            ""
        }
    }

    pub fn viewer_initial(&self) -> String {
        self.viewer_name
            .chars()
            .find(|c| c.is_alphanumeric())
            .map(|c| c.to_uppercase().collect::<String>())
            .unwrap_or_else(|| "К".into())
    }

    pub fn role_summary(&self) -> &'static str {
        match (self.is_admin, self.signed_in, self.is_seller) {
            (true, _, true) => "Администратор · Автор",
            (true, true, false) => "Администратор · Покупатель",
            (true, false, false) => "Администратор",
            (false, true, true) => "Покупатель · Автор",
            (false, true, false) => "Покупатель",
            (false, false, true) => "Автор",
            (false, false, false) => "",
        }
    }

    pub fn trigger_label(&self) -> &'static str {
        if self.in_seller_cabinet() {
            "Кабинет автора"
        } else if self.is_admin && !self.signed_in {
            "Админка"
        } else {
            "Кабинет"
        }
    }

    pub fn workspace_count(&self) -> usize {
        usize::from(self.signed_in) + usize::from(self.is_seller) + usize::from(self.is_admin)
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
        "catalog" | "module" | "checkout" | "integrations" => "catalog",
        "forum" => "forum", "exchange" => "exchange",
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

    #[test]
    fn resolves_workspace_switcher_helpers() {
        let admin_seller = Page {
            route: "/seller/payouts/npd".into(),
            is_admin: true,
            is_seller: true,
            viewer_name: "ООО «АЛЬФА - ИТ»".into(),
            ..Page::default()
        };
        assert!(admin_seller.has_account_menu());
        assert!(admin_seller.in_seller_cabinet());
        assert!(!admin_seller.in_account());
        assert_eq!(admin_seller.seller_section(), "npd");
        assert_eq!(admin_seller.viewer_initial(), "О");
        assert_eq!(admin_seller.role_summary(), "Администратор · Автор");
        assert_eq!(admin_seller.trigger_label(), "Кабинет автора");
        assert_eq!(admin_seller.workspace_count(), 2);

        let buyer_author = Page {
            route: "/account".into(),
            signed_in: true,
            is_seller: true,
            viewer_name: "«Иван»".into(),
            ..Page::default()
        };
        assert!(buyer_author.in_account());
        assert_eq!(buyer_author.viewer_initial(), "И");
        assert_eq!(buyer_author.role_summary(), "Покупатель · Автор");
        assert_eq!(buyer_author.trigger_label(), "Кабинет");
        assert_eq!(buyer_author.workspace_count(), 2);

        let guest = Page::default();
        assert!(!guest.has_account_menu());
        assert_eq!(guest.viewer_initial(), "К");
        assert_eq!(guest.workspace_count(), 0);
    }
}
