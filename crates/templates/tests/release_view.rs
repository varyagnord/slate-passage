use askama::Template;
use miropencart_templates::{Kopecks, admin_modules::*};
fn file(id: &str, label: &str, filename: &str, sha: &str, size: &str) -> ReleaseFileRow {
    ReleaseFileRow {
        scan_file_id: "second".into(),
        scan_result: "blocked".into(),
        release_id: "release".into(),
        file_id: id.into(),
        version: "1.19.0".into(),
        label: label.into(),
        filename: filename.into(),
        size_label: size.into(),
        sha256_short: sha.into(),
        sha256_full: sha.repeat(6)[..64].to_owned(),
        created_at: "07.12.2026 15:17".into(),
        release_status: "approved".into(),
        release_status_label: "Одобрен".into(),
        release_status_tone: "ok".into(),
        quarantine_reason: Default::default(),
        is_current: true,
        scan_status: "warning".into(),
        scan_status_label: "Предупреждение".into(),
        scan_status_tone: "warn".into(),
        scan_notes_count: 1,
        scan_package_format: "OCMOD".into(),
        scan_stats_label: "2887 файлов · 2094 PHP · 3 XML · 24.00 МБ · 2066 мс".into(),
        scan_scanned_at: "22.12.2026 02:52".into(),
        scan_critical_count: 1,
        scan_warning_count: Default::default(),
        scan_ocmod_name: "EasyChat for OpenCart 2.3 and 3 v1.19.0".into(),
        scan_ocmod_targets: Default::default(),
        scan_findings: vec![ScanFindingView {
            severity: "critical".into(),
            severity_label: "Критично".into(),
            severity_tone: "danger".into(),
            code: Default::default(),
            file: "upload/system/library/easychat_bundle_r3/library/attachment/audio_inspector.php"
                .into(),
            line_label: ":178".into(),
            title: "Выполнение системных команд ОС".into(),
            detail: "Запуск внешних процессов требует проверки модератором.".into(),
            snippet: "$process = proc_open($command, $pipes); <script>".into(),
        }],
    }
}
#[test]
fn release_view() {
    for can in [true, false] {
        let mut page = ManagePage {
            id: "module".into(),
            slug: "easychat-opencart".into(),
            title: "EasyChat для OpenCart".into(),
            short_summary: Default::default(),
            description_excerpt: Default::default(),
            cover_url: Default::default(),
            author_name: Default::default(),
            author_username: Default::default(),
            author_email: Default::default(),
            author_legal: Default::default(),
            author_inn: Default::default(),
            author_status: Default::default(),
            author_trust: Default::default(),
            author_trust_code: Default::default(),
            category_id: Default::default(),
            category_name: Default::default(),
            categories: Default::default(),
            status_code: "published".into(),
            status_label: "Опубликован".into(),
            status_tone: "ok".into(),
            sla_badge_label: Default::default(),
            sla_badge_tone: Default::default(),
            public_archive: Default::default(),
            keep_buyer_downloads: Default::default(),
            is_featured: true,
            featured_rank: Default::default(),
            admin_badge: Default::default(),
            is_free: Default::default(),
            price: Kopecks(0),
            previous_price_label: Default::default(),
            commission_pct: Default::default(),
            custom_commission_pct: Default::default(),
            has_custom_commission: Default::default(),
            sales_30d: Default::default(),
            revenue_30d: Kopecks(0),
            refunds_30d: Default::default(),
            anomaly_flags: Default::default(),
            rating: Default::default(),
            reviews_count: Default::default(),
            docs_pages_count: Default::default(),
            locales_ready: Default::default(),
            current_version: Default::default(),
            compatible_builds: Default::default(),
            compatible_php: Default::default(),
            search_title: Default::default(),
            search_description: Default::default(),
            moderation_reason_code: Default::default(),
            moderation_note: Default::default(),
            moderated_at: Default::default(),
            updated_at: "22.12.2026 13:10".into(),
            tab: "releases".into(),
            notice: Default::default(),
            releases: vec![
                file(
                    "first",
                    "OpenCart 4.x",
                    "easychat.ocmod.zip",
                    "985789f9fbe2",
                    "8.68 МБ",
                ),
                file(
                    "second",
                    "OpenCart 2.3–3.x",
                    "EasyChat-OpenCart-OC23-OC3-v1.19.0.ocmod.zip",
                    "75fb0aed8db6",
                    "8.90 МБ",
                ),
            ],
            reviews: Default::default(),
            audit: Default::default(),
            reasons: Default::default(),
            can_moderate: can,
            can_edit_any: can,
            can_pricing: Default::default(),
            can_transfer: Default::default(),
        };
        let html = page.render().unwrap();
        assert_eq!(html.matches("class=\"release-report\"").count(), 1);
        assert_eq!(html.matches("/download\"").count(), 2);
        assert_eq!(html.matches("/scan\"").count(), usize::from(can));
        assert_eq!(html.matches("/status\"").count(), usize::from(can));
        assert_eq!(html.contains("#releases\""), can);
        assert!(!html.contains("<script>"));
        let source = html
            .split("class=\"release-source\"")
            .nth(1)
            .unwrap()
            .split("</span>")
            .next()
            .unwrap();
        assert!(source.contains("EasyChat-OpenCart-OC23-OC3"));
        assert!(!source.contains("easychat.ocmod.zip"));
        page.releases[1].release_id = "other".into();
        page.releases[1].scan_file_id.clear();
        let separate = page.render().unwrap();
        assert_eq!(separate.matches("class=\"release-report\"").count(), 2);
        assert!(separate.contains("Отчёт без привязки к файлу"));
        page.releases.clear();
        assert!(
            page.render()
                .unwrap()
                .contains("после загрузки первого ZIP-архива")
        );
    }
}
