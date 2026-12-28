pub struct Section {
    pub label: &'static str,
    pub path: &'static str,
    pub icon: &'static str,
}

pub struct Group {
    pub label: &'static str,
    pub links: &'static [Section],
}

const fn link(label: &'static str, path: &'static str, icon: &'static str) -> Section {
    Section { label, path, icon }
}

pub const GROUPS: &[Group] = &[
    Group {
        label: "Главное",
        links: &[
            link("Обзор", "/admin", "M3 10.5 12 3l9 7.5V20a1 1 0 0 1-1 1h-5.5v-6.5h-5V21H4a1 1 0 0 1-1-1z"),
            link("Рост маркетплейса", "/admin/growth", "M3 17l6-6 4 4 8-8M15 7h6v6"),
            link("Состояние сайта", "/admin/health", "M3 12h4l2.5-6 5 12 2.5-6H21"),
            link("Надёжность и Read-Only", "/admin/ops", "M12 2l7 4v6c0 5-3.5 9-7 10-3.5-1-7-5-7-10V6zM9 12l2 2 4-4"),
            link("Продвижение", "/admin/promotion", "M12 3v18M5 10l7-7 7 7M5 21h14"),
            link("ИИ-рост и SEO", "/admin/ai-growth", "M12 3l1.9 5.1L19 10l-5.1 1.9L12 17l-1.9-5.1L5 10l5.1-1.9z"),
        ],
    },
    Group {
        label: "Финансы и выплаты",
        links: &[
            link("Эквайринг и чеки", "/admin/payments", "M3 7h18v10H3zM3 11h18"),
            link("Банки и выплаты", "/admin/payouts", "M3 10h18M5 10v8M10 10v8M14 10v8M19 10v8M3 18h18M12 3l9 5H3z"),
            link("Финансы · Эльба", "/admin/elba", "M6 3h9l4 4v14H6zM15 3v4h4M9 12h6M9 16h6"),
            link("Счета B2B (ООО/ИП)", "/admin/b2b", "M5 3h14v18H5zM8 8h8M8 12h8M8 16h5"),
            link("Промокоды и комплекты", "/admin/promos", "M4 12l8-8h7a1 1 0 0 1 1 1v7l-8 8-8-8zM15.5 8.5h.01"),
            link("Биржа и сделки", "/admin/exchange", "M4 7h16M4 17h16M16 3l4 4-4 4M8 13l-4 4 4 4"),
        ],
    },
    Group {
        label: "Авторы и каталог",
        links: &[
            link("Модули и модерация", "/admin/modules", "M12 3 4 7.5v9L12 21l8-4.5v-9zM4 7.5 12 12l8-4.5M12 12v9"),
            link("Заявки авторов", "/admin/authors/applications", "M16 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2M9 11a4 4 0 1 0 0-8 4 4 0 0 0 0 8M19 8v6M16 11h6"),
            link("Программа 50 авторов", "/admin/authors/program50", "M12 3l2.6 5.3 5.9.9-4.3 4.1 1 5.8L12 16.3 6.8 19.1l1-5.8-4.3-4.1 5.9-.9z"),
            link("Договоры авторов", "/admin/esignature/settings", "M7 3h7l5 5v13H7zM14 3v5h5M10 14l2 2 4-4"),
            link("Разделы каталога", "/admin/categories", "M3 6h7v6H3zM14 6h7v6h-7zM3 15h7v6H3zM14 15h7v6h-7z"),
            link("Открытый каталог (OSS)", "/admin/oss-curator", "M12 3a9 9 0 1 0 9 9M12 7v5l3 3"),
            link("Аналоги и замены", "/admin/alternatives", "M7 7h10M7 12h10M7 17h6M3 7h.01M3 12h.01M3 17h.01"),
            link("Витрина", "/admin/presentation", "M3 5h18v12H3zM8 21h8M12 17v4"),
        ],
    },
    Group {
        label: "Редакция и дистрибуция",
        links: &[
            link("Блог и статьи", "/admin/blog", "M4 20h4l11-11-4-4L4 16zM13.5 6.5l4 4"),
            link("Источники и обзоры", "/admin/newsroom", "M4 5h16v14H4zM8 9h8M8 13h8M8 17h5"),
            link("Новости сайта", "/admin/news", "M5 4h11v16H5zM16 8h3v12h-3M8 8h5M8 12h5M8 16h5"),
            link("Автопубликация и Дзен", "/admin/autopublish", "M21 3 10 14M21 3l-7 18-4-7-7-4z"),
            link("Рассылки и дайджест", "/admin/newsletter", "M4 6h16v12H4zM4 7l8 6 8-6"),
            link("План автопубликаций", "/admin/autopublish/plan", "M4 6h16v14H4zM8 3v4M16 3v4M4 11h16"),
            link("ИИ-редакция и MAX", "/admin/editorial", "M5 5h14v10H9l-4 4zM9 9h6M9 12h4"),
            link("Видеошлюз (VK / Rutube)", "/admin/video-gateway", "M3 6h14v12H3zM17 10l4-2v8l-4-2z"),
            link("Медиатека", "/admin/media", "M4 5h16v14H4zM4 15l4-4 3 3 4-4 5 5M9 9h.01"),
        ],
    },
    Group {
        label: "Общение и уведомления",
        links: &[
            link("Сообщения", "/admin/messages", "M4 5h16v14H4zM4 7l8 6 8-6"),
            link("Тикеты SLA", "/admin/tickets", "M12 8v4l3 2M21 12a9 9 0 1 1-18 0 9 9 0 0 1 18 0z"),
            link("Уведомления (TG / MAX)", "/admin/notifications", "M6 8a6 6 0 0 1 12 0c0 7 3 9 3 9H3s3-2 3-9M10.3 21a2 2 0 0 0 3.4 0"),
            link("Объявления и Push/PWA", "/admin/announcements", "M4 11v2a1 1 0 0 0 1 1h3l7 4V6l-7 4H5a1 1 0 0 0-1 1M19 9a4 4 0 0 1 0 6"),
            link("Чат сообщества", "/admin/chat", "M4 5h16v11H8l-4 4z"),
            link("Форум", "/admin/forum", "M4 6h11v8H7l-3 3zM15 10h5v8l-3-3h-5v-1"),
        ],
    },
    Group {
        label: "Настройки системы",
        links: &[
            link("Общие настройки", "/admin/settings", "M12 8a4 4 0 1 0 0 8 4 4 0 0 0 0-8M4 12h2M18 12h2M12 4v2M12 18v2M6.3 6.3l1.4 1.4M16.3 16.3l1.4 1.4M17.7 6.3l-1.4 1.4M7.7 16.3l-1.4 1.4"),
            link("Бренд и тема", "/admin/brand", "M12 3a9 9 0 1 0 0 18h1.5a2.5 2.5 0 0 0 0-5H12a2 2 0 0 1 0-4h4.5A4.5 4.5 0 0 0 12 3z"),
            link("Способы входа", "/admin/auth", "M15 7a4 4 0 1 1-7.5 2H3v4h3v2h3v-2h.5A4 4 0 0 1 15 7z"),
            link("Модели ИИ", "/admin/ai", "M9 3v3M15 3v3M9 18v3M15 18v3M3 9h3M3 15h3M18 9h3M18 15h3M6 6h12v12H6z"),
            link("Хранилища S3 и бэкапы", "/admin/storage", "M4 6c0 1.7 3.6 3 8 3s8-1.3 8-3-3.6-3-8-3-8 1.3-8 3M4 6v6c0 1.7 3.6 3 8 3s8-1.3 8-3V6M4 12v6c0 1.7 3.6 3 8 3s8-1.3 8-3v-6"),
            link("Безопасность", "/admin/security", "M12 3 5 6v6c0 4.5 3 7.8 7 9 4-1.2 7-4.5 7-9V6z"),
            link("Журнал аудита", "/admin/audit", "M9 5h6M9 3h6a1 1 0 0 1 1 1v2H8V4a1 1 0 0 1 1-1zM5 6h14v15H5zM8 11h8M8 15h5"),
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
        .filter(|(_, link)| {
            path == link.path
                || (link.path != "/admin"
                    && path
                        .strip_prefix(link.path)
                        .is_some_and(|tail| tail.starts_with('/')))
        })
        .max_by_key(|(_, link)| link.path.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn longest_prefix_matches_nested_admin_routes() {
        let (group, section) = current("/admin/autopublish/plan").unwrap();
        assert_eq!(group.label, "Редакция и дистрибуция");
        assert_eq!(section.path, "/admin/autopublish/plan");

        let (g2, s2) = current("/admin/newsroom").unwrap();
        assert_eq!(g2.label, "Редакция и дистрибуция");
        assert_eq!(s2.path, "/admin/newsroom");

        let total: usize = GROUPS.iter().map(|g| g.links.len()).sum();
        assert_eq!(total, 42);
        let mut paths = std::collections::HashSet::new();
        for link in GROUPS.iter().flat_map(|group| group.links) {
            assert!(paths.insert(link.path), "duplicate {}", link.path);
            assert_eq!(current(link.path).unwrap().1.path, link.path);
        }
    }
}
