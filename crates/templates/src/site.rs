use serde::{Deserialize, Serialize};

pub const MENU: &[(&str, &str, &str)] = &[
    ("catalog", "Каталог", "/catalog"),
    ("exchange", "Биржа", "/exchange"),
    ("docs", "Документация", "/docs-portal"),
    ("forum", "Форум", "/forum"),
    ("authors", "Авторы", "/authors"),
    ("blog", "Блог", "/blog"),
    ("news", "Новости", "/news"),
    ("contact-admin", "Администрация", "/contact-admin"),
    ("home", "Главная", "/"),
    ("offer", "Публичная оферта", "/legal/offer"),
    ("privacy", "Политика ПДн", "/legal/privacy"),
    ("refund", "Правила возврата", "/legal/refund-policy"),
];

pub const PAGES: &[(&str, &str)] = &[
    ("exchange", "Биржа"),
    ("docs", "Документация"),
    ("forum", "Форум"),
    ("authors", "Авторы"),
    ("blog", "Блог"),
    ("news", "Новости"),
];

pub type BlockSpec = (&'static str, &'static str, bool);
pub type GroupSpec = (&'static str, &'static str, &'static [BlockSpec]);

pub const GROUPS: &[GroupSpec] = &[
    (
        "home",
        "Главная",
        &[
            ("hero", "Заголовок", true),
            ("featured", "Рекомендуемые модули", false),
            ("newest", "Новинки", false),
            ("chat", "Чат сообщества", false),
        ],
    ),
    (
        "catalog",
        "Каталог",
        &[
            ("results", "Список модулей", true),
            ("advisor", "ИИ-помощник", false),
        ],
    ),
    (
        "module",
        "Карточка модуля",
        &[
            ("overview", "Описание", true),
            ("specs", "Характеристики", false),
            ("reviews", "Отзывы", false),
            ("history", "История версий", false),
        ],
    ),
];

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SiteItem {
    pub id: String,
    pub label: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SiteGroup {
    pub id: String,
    pub items: Vec<SiteItem>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CardVideoMode { Auto, #[default] Click, Off }
impl CardVideoMode {
    pub fn as_str(self) -> &'static str {
        match self { Self::Auto => "auto", Self::Click => "click", Self::Off => "off" }
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct SiteAnnouncementBanner {
    pub id: String,
    pub code: String,
    pub title: String,
    pub body: String,
    pub cta_label: String,
    pub cta_href: String,
    pub severity: String,
    pub audience: String,
    pub dismissible: bool,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct CatalogMenuEntry {
    pub slug: String,
    pub title: String,
    pub description: String,
    pub icon_key: String,
    pub count: i64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SiteLayout {
    #[serde(skip)]
    pub brand: crate::brand::Brand,
    #[serde(skip)]
    pub brand_revision: i64,
    #[serde(skip)]
    pub active_banners: Vec<SiteAnnouncementBanner>,
    #[serde(skip)]
    pub pwa_install_prompt: bool,
    #[serde(skip)]
    pub web_push_enabled: bool,
    #[serde(skip)]
    pub calendar_day: String,
    #[serde(skip)]
    pub catalog_sections: Vec<(String, String)>,
    #[serde(skip)]
    pub catalog_menu: Vec<CatalogMenuEntry>,
    #[serde(skip)]
    pub catalog_summaries: std::collections::HashMap<String, std::collections::HashMap<String, String>>,
    #[serde(skip)]
    pub catalog_translations: std::collections::HashMap<String, std::collections::HashMap<String, String>>,
    #[serde(skip)]
    pub menu_translations: std::collections::HashMap<String, std::collections::HashMap<String, String>>,
    #[serde(default = "enabled")]
    pub card_previews: bool,
    #[serde(default)]
    pub card_video: CardVideoMode,
    pub menu: Vec<SiteItem>,
    pub pages: Vec<SiteItem>,
    pub groups: Vec<SiteGroup>,
}

fn enabled() -> bool { true }

impl Default for SiteLayout {
    fn default() -> Self {
        let item = |id: &str, label: &str, enabled| SiteItem {
            id: id.into(),
            label: label.into(),
            enabled,
        };
        Self {
            brand: Default::default(), brand_revision: 0, calendar_day: String::new(),
            active_banners: Vec::new(), pwa_install_prompt: true, web_push_enabled: true,
            card_previews: true,
            card_video: Default::default(),
            catalog_sections: Vec::new(),
            catalog_menu: Vec::new(),
            catalog_summaries: Default::default(),
            catalog_translations: Default::default(),
            menu_translations: Default::default(),
            menu: MENU
                .iter()
                .enumerate()
                .map(|(i, &(id, label, _))| item(id, label, i < 7))
                .collect(),
            pages: PAGES
                .iter()
                .map(|&(id, label)| item(id, label, true))
                .collect(),
            groups: GROUPS
                .iter()
                .map(|&(id, _, items)| SiteGroup {
                    id: id.into(),
                    items: items
                        .iter()
                        .map(|&(id, label, _)| item(id, label, true))
                        .collect(),
                })
                .collect(),
        }
    }
}

impl SiteLayout {
    pub fn page(&self, id: &str) -> bool {
        self.pages
            .iter()
            .find(|item| item.id == id)
            .is_none_or(|item| item.enabled)
    }

    pub fn blocks(&self, id: &str) -> Vec<SiteItem> {
        self.groups
            .iter()
            .find(|group| group.id == id)
            .map(|group| {
                group
                    .items
                    .iter()
                    .filter(|item| item.enabled)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn block(&self, page: &str, id: &str) -> bool {
        self.blocks(page).iter().any(|item| item.id == id)
    }
}

pub struct SiteLink {
    pub id: String,
    pub label: String,
    pub href: String,
    pub current: &'static str,
}
