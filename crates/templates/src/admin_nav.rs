pub struct Section {
    pub label: &'static str,
    pub path: &'static str,
}
pub struct Group {
    pub label: &'static str,
    pub links: &'static [Section],
}

const fn link(label: &'static str, path: &'static str) -> Section {
    Section { label, path }
}

pub const GROUPS: &[Group] = &[
    Group {
        label: "Главное",
        links: &[
            link("Обзор", "/admin"),
            link("Рост маркетплейса", "/admin/growth"),
            link("Состояние сайта", "/admin/health"),
            link("Продвижение", "/admin/promotion"),
            link("ИИ-рост и SEO", "/admin/ai-growth"),
        ],
    },
    Group {
        label: "Финансы и выплаты",
        links: &[
            link("Эквайринг и чеки", "/admin/payments"),
            link("Банки и выплаты", "/admin/payouts"),
            link("Финансы · Эльба", "/admin/elba"),
            link("Биржа и эскроу", "/admin/exchange"),
        ],
    },
    Group {
        label: "Авторы и каталог",
        links: &[
            link("Модули и модерация", "/admin/modules"),
            link("Заявки авторов", "/admin/authors/applications"),
            link("Договоры авторов", "/admin/esignature/settings"),
            link("Разделы каталога", "/admin/categories"),
            link("Аналоги и замены", "/admin/alternatives"),
            link("Витрина", "/admin/presentation"),
        ],
    },
    Group {
        label: "Контент и общение",
        links: &[
            link("Сообщения", "/admin/messages"),
            link("Уведомления (TG / MAX)", "/admin/notifications"),
            link("Объявления и Push/PWA", "/admin/announcements"),
            link("ИИ-редакция и MAX-кнопки", "/admin/editorial"),
            link("План продвижения", "/admin/autopublish/plan"),
            link("Автопубликация и Дзен", "/admin/autopublish"),
            link("Видеошлюз (VK / Rutube)", "/admin/video-gateway"),
            link("Чат сообщества", "/admin/chat"),
            link("Форум", "/admin/forum"),
            link("Блог", "/admin/blog"),
            link("Обзор новостей", "/admin/newsroom"),
            link("Новости сайта", "/admin/news"),
            link("Медиа", "/admin/media"),
        ],
    },
    Group {
        label: "Настройки системы",
        links: &[
            link("Общие настройки", "/admin/settings"),
            link("Бренд и тема", "/admin/brand"),
            link("Способы входа", "/admin/auth"),
            link("Модели ИИ", "/admin/ai"),
            link("Хранилища S3 и бэкапы", "/admin/storage"),
            link("Безопасность", "/admin/security"),
        ],
    },
];

pub fn current(path: &str) -> Option<(&'static Group, &'static Section)> {
    let path = if path.starts_with("/admin/esignature/") || path == "/admin/consents" {
        "/admin/esignature/settings"
    } else {
        path
    };
    GROUPS
        .iter()
        .flat_map(|group| group.links.iter().map(move |link| (group, link)))
        .find(|(_, link)| {
            path == link.path
                || (link.path != "/admin"
                    && path
                        .strip_prefix(link.path)
                        .is_some_and(|tail| tail.starts_with('/')))
        })
}
