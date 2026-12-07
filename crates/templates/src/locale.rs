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
    pub docs_origin: String,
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
            docs_origin: String::new(),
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
