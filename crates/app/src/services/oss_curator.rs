//! v56: Curated Open-Source Free Catalog Policy Engine.
//! Enforces strict GitHub/GitLab HTTPS upstream allowlist, SPDX license gate,
//! LICENSE/NOTICE preservation, release_scanner & RED-lab evidence checks,
//! outbound link cleanup (reusing `services::link_policy`), Featured-shelf protection,
//! and deterministic author ownership/opt-out verification tokens.

use crate::services::link_policy;

pub const ALLOWED_SPDX_LICENSES: &[&str] = &[
    "MIT",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "ISC",
    "Apache-2.0",
    "GPL-2.0-only",
    "GPL-2.0-or-later",
    "GPL-3.0-only",
    "GPL-3.0-or-later",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OssRepoCheck {
    pub ok: bool,
    pub provider: Option<&'static str>,
    pub owner: Option<String>,
    pub repo: Option<String>,
    pub normalized_url: Option<String>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpdxCheck {
    pub ok: bool,
    pub spdx: Option<&'static str>,
    pub obligation_ru: String,
    pub warning_ru: Option<String>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone)]
pub struct OssAuditInput<'a> {
    pub repo_url: &'a str,
    pub spdx_raw: &'a str,
    pub license_file_present: bool,
    pub notice_file_present: bool,
    pub scanner_critical_count: usize,
    pub readme_raw: &'a str,
    pub red_lab_passed: bool,
}

#[derive(Debug, Clone)]
pub struct OssAuditReport {
    pub approved: bool,
    pub repo_check: OssRepoCheck,
    pub license_check: SpdxCheck,
    pub cleaned_readme: String,
    pub stripped_links_count: usize,
    pub blockers: Vec<String>,
    pub warnings: Vec<String>,
}

fn is_valid_git_segment(seg: &str) -> bool {
    !seg.is_empty()
        && seg.len() <= 100
        && seg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        && !seg.starts_with('.')
        && !seg.ends_with('.')
}

pub fn validate_upstream_repo_url(raw: &str) -> OssRepoCheck {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return OssRepoCheck {
            ok: false,
            provider: None,
            owner: None,
            repo: None,
            normalized_url: None,
            reason: Some("Укажите HTTPS-ссылку на репозиторий GitHub или GitLab.".to_owned()),
        };
    }

    let Some(rest) = trimmed.strip_prefix("https://") else {
        return OssRepoCheck {
            ok: false,
            provider: None,
            owner: None,
            repo: None,
            normalized_url: None,
            reason: Some("Разрешён только защищённый протокол HTTPS (https://github.com/... или https://gitlab.com/...).".to_owned()),
        };
    };

    let mut parts = rest.splitn(2, '/');
    let host = parts.next().unwrap_or_default().to_ascii_lowercase();
    let path_part = parts.next().unwrap_or_default();

    let provider = match host.as_str() {
        "github.com" => "github",
        "gitlab.com" => "gitlab",
        _ => {
            return OssRepoCheck {
                ok: false,
                provider: None,
                owner: None,
                repo: None,
                normalized_url: None,
                reason: Some(format!(
                    "Источник {host} запрещён: кураторский каталог принимает только открытые репозитории GitHub или GitLab (без чужих маркетплейсов)."
                )),
            };
        }
    };

    let clean_path = path_part
        .split(['?', '#'])
        .next()
        .unwrap_or_default()
        .trim_matches('/');
    let segs: Vec<&str> = clean_path.split('/').filter(|s| !s.is_empty()).collect();
    if segs.len() < 2 {
        return OssRepoCheck {
            ok: false,
            provider: Some(provider),
            owner: None,
            repo: None,
            normalized_url: None,
            reason: Some("Укажите полный путь репозитория в формате owner/repo.".to_owned()),
        };
    }

    let owner = segs[0];
    let repo = segs[1].strip_suffix(".git").unwrap_or(segs[1]);
    if !is_valid_git_segment(owner) || !is_valid_git_segment(repo) {
        return OssRepoCheck {
            ok: false,
            provider: Some(provider),
            owner: None,
            repo: None,
            normalized_url: None,
            reason: Some("Некорректные символы в имени владельца или репозитория.".to_owned()),
        };
    }

    OssRepoCheck {
        ok: true,
        provider: Some(provider),
        owner: Some(owner.to_owned()),
        repo: Some(repo.to_owned()),
        normalized_url: Some(format!("https://{host}/{owner}/{repo}")),
        reason: None,
    }
}

pub fn validate_spdx_license(
    raw: &str,
    license_file_present: bool,
    notice_file_present: bool,
) -> SpdxCheck {
    let normalized = raw.trim();
    let matched = ALLOWED_SPDX_LICENSES
        .iter()
        .copied()
        .find(|allowed| allowed.eq_ignore_ascii_case(normalized));

    let Some(spdx) = matched else {
        return SpdxCheck {
            ok: false,
            spdx: None,
            obligation_ru: String::new(),
            warning_ru: None,
            reason: Some(format!(
                "Лицензия «{}» не входит в белый список SPDX (MIT, BSD, ISC, Apache-2.0, GPL-2.0/3.0). Публикация без явной свободной лицензии запрещена.",
                if normalized.is_empty() {
                    "не указана"
                } else {
                    normalized
                }
            )),
        };
    };

    if !license_file_present {
        return SpdxCheck {
            ok: false,
            spdx: Some(spdx),
            obligation_ru: String::new(),
            warning_ru: None,
            reason: Some("В корне архива должен быть сохранён оригинальный файл LICENSE / COPYING с текстом лицензии и строкой Copyright.".to_owned()),
        };
    }

    let obligation_ru = match spdx {
        "Apache-2.0" => "Сохранить LICENSE, NOTICE (при наличии) и пометить внесённые изменения.".to_owned(),
        s if s.starts_with("GPL-") => "Публиковать только открытый исходный код (без обфускации/ionCube) с сохранением LICENSE и ссылкой на upstream.".to_owned(),
        _ => "Сохранить файл LICENSE и уведомление об авторстве (Copyright) в архиве и карточке.".to_owned(),
    };

    let warning_ru = if spdx == "Apache-2.0" && !notice_file_present {
        Some("Для Apache-2.0 проверьте наличие файла NOTICE в upstream-репозитории и при наличии включите его в архив.".to_owned())
    } else {
        None
    };

    SpdxCheck {
        ok: true,
        spdx: Some(spdx),
        obligation_ru,
        warning_ru,
        reason: None,
    }
}

pub fn audit_oss_candidate(input: OssAuditInput<'_>) -> OssAuditReport {
    let repo_check = validate_upstream_repo_url(input.repo_url);
    let license_check = validate_spdx_license(
        input.spdx_raw,
        input.license_file_present,
        input.notice_file_present,
    );
    let strip = link_policy::strip_disallowed_links(input.readme_raw);

    let mut blockers = Vec::new();
    let mut warnings = Vec::new();

    if let Some(reason) = &repo_check.reason {
        blockers.push(reason.clone());
    }
    if let Some(reason) = &license_check.reason {
        blockers.push(reason.clone());
    }
    if let Some(warn) = &license_check.warning_ru {
        warnings.push(warn.clone());
    }
    if input.scanner_critical_count > 0 {
        blockers.push(format!(
            "Автосканер release_scanner выявил критичных угроз: {}. Публикация заблокирована.",
            input.scanner_critical_count
        ));
    }
    if !input.red_lab_passed {
        blockers.push(
            "Модуль должен пройти установку и проверку логов PHP на офлайн-стенде RED.".to_owned(),
        );
    }
    if strip.cleaned.trim().len() < 40 {
        blockers.push(
            "Сформируйте уникальное русскоязычное описание (от 40 символов) на основе README.md."
                .to_owned(),
        );
    }
    if strip.removed_count > 0 {
        warnings.push(format!(
            "Фильтр ссылок v55 очистил сторонних/недопустимых ссылок из README: {}.",
            strip.removed_count
        ));
    }

    OssAuditReport {
        approved: blockers.is_empty(),
        repo_check,
        license_check,
        cleaned_readme: strip.cleaned,
        stripped_links_count: strip.removed_count,
        blockers,
        warnings,
    }
}

pub fn generate_claim_token() -> anyhow::Result<String> {
    let mut random = [0u8; 24];
    getrandom::fill(&mut random).map_err(|_| anyhow::anyhow!("random unavailable"))?;
    Ok(format!(
        "miro-oss-{}",
        random
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    ))
}

/// Curated OSS modules can never displace verified paid authors on the Featured shelf.
pub fn is_eligible_for_featured_shelf(is_featured: bool, origin_kind: &str) -> bool {
    is_featured && origin_kind != "curated_oss"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_github_and_gitlab_https_repos() {
        let gh = validate_upstream_repo_url("https://github.com/opencart-ru/yml-feed-open.git");
        assert!(gh.ok);
        assert_eq!(gh.provider, Some("github"));
        assert_eq!(
            gh.normalized_url.as_deref(),
            Some("https://github.com/opencart-ru/yml-feed-open")
        );

        let gl = validate_upstream_repo_url("https://gitlab.com/ru-ecom/tg-order-ping");
        assert!(gl.ok);
        assert_eq!(gl.provider, Some("gitlab"));
    }

    #[test]
    fn blocks_competitor_marketplaces_and_http() {
        assert!(!validate_upstream_repo_url("https://liveopencart.ru/opencart-moduli/free-mod").ok);
        assert!(!validate_upstream_repo_url("http://github.com/user/repo").ok);
        assert!(!validate_upstream_repo_url("https://opencart.com/index.php?route=marketplace").ok);
    }

    #[test]
    fn enforces_spdx_allowlist_and_license_file() {
        assert!(validate_spdx_license("MIT", true, false).ok);
        assert!(!validate_spdx_license("MIT", false, false).ok);
        assert!(!validate_spdx_license("NOASSERTION", true, false).ok);
        assert!(!validate_spdx_license("Proprietary", true, false).ok);
        let apache = validate_spdx_license("Apache-2.0", true, false);
        assert!(apache.ok);
        assert!(apache.warning_ru.is_some());
    }

    #[test]
    fn protects_featured_shelf_and_generates_unique_token() {
        assert!(!is_eligible_for_featured_shelf(true, "curated_oss"));
        assert!(is_eligible_for_featured_shelf(true, "author"));
        let t1 = generate_claim_token().unwrap();
        let t2 = generate_claim_token().unwrap();
        assert_ne!(t1, t2);
        assert!(t1.starts_with("miro-oss-"));
    }
}
