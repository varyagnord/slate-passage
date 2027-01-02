//! Automated ZIP/OCMOD security scanner for uploaded OpenCart module releases.
//!
//! Security properties:
//! - Pure in-memory ZIP parsing (never extracts untrusted archives to disk, never shells out).
//! - Hard limits against ZIP bombs (entry cap, per-file read cap, total uncompressed cap, ratio cap).
//! - Detects path traversal (`..`, absolute paths, drive letters, NUL bytes) and Unix symlinks.
//! - Linear-time (`regex_automata::meta::Regex`) static PHP analysis — immune to ReDoS.
//! - OCMOD XML validator (`install.xml` / `*.ocmod.xml`) with XXE/DOCTYPE blocking and target-file extraction.
//! - OpenCart 4.x `install.json` validation and package format detection.

use std::{
    collections::BTreeSet,
    io::Read,
    sync::LazyLock,
    time::{Duration, Instant},
};

use flate2::read::DeflateDecoder;
use regex_automata::{Input, MatchKind, PatternSet, meta::Regex};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::state::AppState;
use sha2::{Digest, Sha256};

pub const SCANNER_VERSION: &str = "ocmod-sec-v2";

const MAX_ZIP_BYTES: usize = 50 * 1024 * 1024;
const MAX_ENTRIES: usize = 24_000;
const MAX_SINGLE_FILE_SCAN_BYTES: usize = 2 * 1024 * 1024;
const MAX_TOTAL_UNCOMPRESSED_BYTES: u64 = 128 * 1024 * 1024;
const MAX_COMPRESSION_RATIO: f64 = 100.0;
const MIN_RATIO_CHECK_BYTES: u64 = 64 * 1024;
const MAX_FINDINGS: usize = 120;
const MAX_OCMOD_TARGETS: usize = 40;

const EOCD_SIG: [u8; 4] = [0x50, 0x4b, 0x05, 0x06];
const CD_SIG: [u8; 4] = [0x50, 0x4b, 0x01, 0x02];
const LFH_SIG: [u8; 4] = [0x50, 0x4b, 0x03, 0x04];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingSeverity {
    Critical,
    Warning,
    Info,
}

impl FindingSeverity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Critical => "critical",
            Self::Warning => "warning",
            Self::Info => "info",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ScanFinding {
    pub severity: FindingSeverity,
    pub code: String,
    pub file: String,
    pub line: Option<u32>,
    pub title: String,
    pub detail: String,
    pub snippet: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct OcmodSummary {
    pub name: String,
    pub version: String,
    pub author: String,
    pub code: String,
    pub target_files: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanReport {
    pub scanner_version: String,
    pub status: String,
    pub package_format: String,
    pub entry_count: i32,
    pub php_file_count: i32,
    pub xml_file_count: i32,
    pub total_uncompressed_bytes: i64,
    pub critical_count: i32,
    pub warning_count: i32,
    pub info_count: i32,
    pub ocmod_summary: OcmodSummary,
    pub findings: Vec<ScanFinding>,
    pub duration_ms: i32,
    #[serde(skip)]
    review_files: Vec<String>,
}

fn sha_string(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
impl ScanReport {
    pub(crate) fn review_key(&self) -> Option<(String, String)> {
        if self.status != "blocked"
            || self.review_files.is_empty()
            || self.findings.len() >= MAX_FINDINGS
            || self.findings.iter().any(|f| {
                (f.severity == FindingSeverity::Critical && f.code != "php_os_command_exec")
                    || matches!(
                        f.code.as_str(),
                        "oversized_code_file" | "scanner_task_failed"
                    )
            })
        {
            return None;
        }
        let mut files = self.review_files.clone();
        files.sort();
        let data =
            serde_json::to_vec(&(&self.scanner_version, "php_os_command_exec", &files)).ok()?;
        Some((sha_string(&data), files.join("\n")))
    }

    pub fn primary_block_reason(&self) -> String {
        if let Some(first) = self
            .findings
            .iter()
            .find(|f| f.severity == FindingSeverity::Critical)
        {
            if first.file.is_empty() {
                format!("Автосканер: {}", first.title)
            } else {
                format!("Автосканер: {} ({})", first.title, first.file)
            }
        } else {
            "Автосканер обнаружил критическую угрозу в архиве".to_owned()
        }
    }
}

struct ZipEntryMeta {
    crc: u32,
    name: String,
    compression_method: u16,
    compressed_size: u64,
    uncompressed_size: u64,
    external_attrs: u32,
    local_header_offset: u64,
    is_encrypted: bool,
}

struct PhpRule {
    severity: FindingSeverity,
    code: &'static str,
    title: &'static str,
    detail: &'static str,
    pattern: &'static str,
}

const PHP_RULES: &[PhpRule] = &[
    PhpRule {
        severity: FindingSeverity::Critical,
        code: "php_eval_obfuscated",
        title: "Обфусцированный eval/assert",
        detail: "Динамическое выполнение закодированного PHP-кода (типичный признак веб-шелла или бэкдора).",
        pattern: r"(?i)\b(?:eval|assert)\s*\(\s*(?:base64_decode|gzinflate|gzuncompress|gzdecode|str_rot13|hex2bin|rawurldecode|\$_(?:GET|POST|REQUEST|COOKIE|SERVER))",
    },
    PhpRule {
        severity: FindingSeverity::Critical,
        code: "php_preg_replace_e",
        title: "Устаревший и опасный модификатор /e в preg_replace",
        detail: "Позволяет произвольное выполнение PHP-кода при обработке строк.",
        pattern: r"(?i)\bpreg_replace\s*\(\s*['\x22][^'\x22]{1,240}/[imsxuADU]*e[imsxuADU]*['\x22]",
    },
    PhpRule {
        severity: FindingSeverity::Critical,
        code: "php_create_function",
        title: "Вызов create_function()",
        detail: "Удалена в PHP 8 и часто используется для скрытого выполнения произвольного кода.",
        pattern: r"(?i)\bcreate_function\s*\(",
    },
    PhpRule {
        severity: FindingSeverity::Critical,
        code: "php_os_command_exec",
        title: "Выполнение системных команд ОС",
        detail: "Модули OpenCart не должны вызывать shell_exec, passthru, proc_open, popen, pcntl_exec или system.",
        pattern: r"(?i)(?:^|[^\w$>])\b(?:shell_exec|passthru|proc_open|popen|pcntl_exec|system)\s*\(",
    },
    PhpRule {
        severity: FindingSeverity::Critical,
        code: "php_superglobal_call",
        title: "Динамический вызов функции из пользовательского ввода",
        detail: "Паттерн $_POST[...]() / $_GET[...]() является критическим бэкдором.",
        pattern: r"(?i)\$_(?:GET|POST|REQUEST|COOKIE)\s*\[[^\]]{1,80}\]\s*\(",
    },
    PhpRule {
        severity: FindingSeverity::Critical,
        code: "php_backtick_superglobal",
        title: "Выполнение команд через обратные кавычки с внешним вводом",
        detail: "Использование обратных кавычек с $_GET/$_POST/$_REQUEST/$_COOKIE позволяет удалённое выполнение команд.",
        pattern: r"(?i)`[^`\n]{0,200}\$_(?:GET|POST|REQUEST|COOKIE)",
    },
    PhpRule {
        severity: FindingSeverity::Warning,
        code: "php_eval_usage",
        title: "Использование eval()",
        detail: "Требует ручной проверки модератором: eval() создаёт риск внедрения кода.",
        pattern: r"(?i)(?:^|[^\w$>])\beval\s*\(",
    },
    PhpRule {
        severity: FindingSeverity::Warning,
        code: "php_exec_usage",
        title: "Вызов exec()",
        detail: "Запуск внешних процессов требует проверки безопасности модератором.",
        pattern: r"(?i)(?:^|[^\w$>])\bexec\s*\(",
    },
    PhpRule {
        severity: FindingSeverity::Warning,
        code: "php_unsafe_unserialize",
        title: "Небезопасный unserialize() пользовательского ввода",
        detail: "Десериализация суперглобальных данных может привести к PHP Object Injection.",
        pattern: r"(?i)\bunserialize\s*\(\s*\$_(?:GET|POST|REQUEST|COOKIE)",
    },
    PhpRule {
        severity: FindingSeverity::Warning,
        code: "php_dynamic_include",
        title: "Динамический include/require из пользовательского ввода",
        detail: "Риск Local/Remote File Inclusion (LFI/RFI).",
        pattern: r"(?i)\b(?:include|include_once|require|require_once)\s*(?:\(|\s)\s*\$_(?:GET|POST|REQUEST|COOKIE)",
    },
    PhpRule {
        severity: FindingSeverity::Warning,
        code: "php_raw_sql_superglobal",
        title: "Подстановка $_GET/$_POST напрямую в SQL-запрос",
        detail: "Используйте (int) или $this->db->escape() вместо прямой интерполяции суперглобальных массивов.",
        pattern: r"(?i)->db->query\s*\([^;\n]{0,240}\$_(?:GET|POST|REQUEST|COOKIE)",
    },
    PhpRule {
        severity: FindingSeverity::Warning,
        code: "php_encoded_loader",
        title: "Обнаружен закодированный PHP (IonCube / SourceGuardian / Zend)",
        detail: "Закодированные модули требуют обязательной ручной проверки модератором.",
        pattern: r"(?i)\b(?:ioncube_loader_version|sg_load|zend_loader_enabled)\b",
    },
    PhpRule {
        severity: FindingSeverity::Info,
        code: "php_external_raw_ip",
        title: "Обращение к внешнему IP-адресу в коде",
        detail: "Проверьте назначение сетевого вызова (телеметрия, сервер лицензий или сторонний API).",
        pattern: r"https?://\d{1,3}\.\d{1,3}\.\d{1,3}\.\d{1,3}(?:[:/]|['\x22])",
    },
];

static PHP_REGEX_SET: LazyLock<Option<Regex>> = LazyLock::new(|| {
    let patterns: Vec<&str> = PHP_RULES.iter().map(|r| r.pattern).collect();
    Regex::builder()
        .configure(Regex::config().match_kind(MatchKind::All))
        .build_many(&patterns)
        .ok()
});

const DANGEROUS_EXTENSIONS: &[&str] = &[
    ".phar", ".phtml", ".php3", ".php4", ".php5", ".pht", ".exe", ".dll", ".so", ".dylib",
    ".sh", ".bash", ".bat", ".cmd", ".ps1", ".vbs", ".cgi", ".elf", ".com", ".scr",
];

const CORE_OVERWRITE_PATHS: &[&str] = &[
    "index.php",
    "admin/index.php",
    "config.php",
    "admin/config.php",
    "system/startup.php",
    "system/framework.php",
    ".htaccess",
    "upload/index.php",
    "upload/admin/index.php",
    "upload/config.php",
    "upload/admin/config.php",
    "upload/system/startup.php",
    "upload/system/framework.php",
    "upload/.htaccess",
];

const SENSITIVE_OCMOD_TARGETS: &[&str] = &[
    "system/library/cart/user.php",
    "system/library/session",
    "system/engine/loader.php",
    "system/engine/router.php",
    "system/framework.php",
    "admin/controller/common/login.php",
    "admin/controller/user/user.php",
    "catalog/controller/checkout/",
    "catalog/controller/account/login.php",
];

fn read_u16_le(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..offset.checked_add(2)?)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn sanitize_snippet(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(140)
        .collect();
    cleaned
}

fn push_finding(findings: &mut Vec<ScanFinding>, finding: ScanFinding) {
    if findings.len() < MAX_FINDINGS {
        findings.push(finding);
    } else if matches!(finding.severity, FindingSeverity::Critical) {
        if let Some(slot) = findings.iter_mut().find(|f| !matches!(f.severity, FindingSeverity::Critical)) {
            *slot = finding;
        }
    }
}

fn find_eocd(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 22 {
        return None;
    }
    let min_pos = bytes.len().saturating_sub(22 + 65_535);
    let mut pos = bytes.len() - 22;
    loop {
        if bytes.get(pos..pos + 4) == Some(&EOCD_SIG) {
            if let Some(comment_len) = read_u16_le(bytes, pos + 20) {
                if pos + 22 + usize::from(comment_len) == bytes.len() {
                    return Some(pos);
                }
            }
        }
        if pos == min_pos {
            return None;
        }
        pos -= 1;
    }
}

fn parse_central_directory(bytes: &[u8]) -> Result<Vec<ZipEntryMeta>, String> {
    let eocd_pos = find_eocd(bytes)
        .ok_or_else(|| "Файл не является корректным ZIP-архивом (отсутствует EOCD)".to_owned())?;

    let total_entries = read_u16_le(bytes, eocd_pos + 10)
        .ok_or_else(|| "Повреждённый заголовок EOCD".to_owned())?;
    let cd_size = read_u32_le(bytes, eocd_pos + 12)
        .ok_or_else(|| "Повреждённый размер Central Directory".to_owned())? as usize;
    let cd_offset = read_u32_le(bytes, eocd_pos + 16)
        .ok_or_else(|| "Повреждённое смещение Central Directory".to_owned())? as usize;

    if total_entries == u16::MAX || cd_size == u32::MAX as usize || cd_offset == u32::MAX as usize {
        return Err("Архивы формата ZIP64 не поддерживаются для модулей OpenCart".to_owned());
    }

    if cd_size > 8 * 1024 * 1024 {
        return Err("Каталог ZIP превышает 8 МБ".to_owned());
    }
    if usize::from(total_entries) > MAX_ENTRIES {
        return Err(format!(
            "Превышен лимит файлов в архиве: {} (максимум {})",
            total_entries, MAX_ENTRIES
        ));
    }

    let cd_end = cd_offset
        .checked_add(cd_size)
        .filter(|&end| end <= eocd_pos)
        .ok_or_else(|| "Central Directory выходит за пределы архива".to_owned())?;

    let mut entries = Vec::with_capacity(usize::from(total_entries));
    let mut pos = cd_offset;

    for _ in 0..total_entries {
        if pos + 46 > cd_end || bytes.get(pos..pos + 4) != Some(&CD_SIG) {
            return Err("Повреждённая запись Central Directory в ZIP-архиве".to_owned());
        }
        let flags = read_u16_le(bytes, pos + 8).unwrap_or(0);
        let compression_method = read_u16_le(bytes, pos + 10).unwrap_or(0);
        let compressed_size = u64::from(read_u32_le(bytes, pos + 20).unwrap_or(0));
        let uncompressed_size = u64::from(read_u32_le(bytes, pos + 24).unwrap_or(0));
        let name_len = usize::from(read_u16_le(bytes, pos + 28).unwrap_or(0));
        let extra_len = usize::from(read_u16_le(bytes, pos + 30).unwrap_or(0));
        let comment_len = usize::from(read_u16_le(bytes, pos + 32).unwrap_or(0));
        let external_attrs = read_u32_le(bytes, pos + 38).unwrap_or(0);
        let local_header_offset = u64::from(read_u32_le(bytes, pos + 42).unwrap_or(0));

        let name_start = pos + 46;
        let name_end = name_start
            .checked_add(name_len)
            .filter(|&end| end <= cd_end)
            .ok_or_else(|| "Имя файла выходит за границы Central Directory".to_owned())?;

        let name = String::from_utf8_lossy(&bytes[name_start..name_end]).into_owned();
        let next_pos = name_end
            .checked_add(extra_len)
            .and_then(|v| v.checked_add(comment_len))
            .filter(|&end| end <= cd_end)
            .ok_or_else(|| "Метаданные записи выходят за границы Central Directory".to_owned())?;

        entries.push(ZipEntryMeta {
            crc: read_u32_le(bytes,pos+16).unwrap_or_default(),
            name,
            compression_method,
            compressed_size,
            uncompressed_size,
            external_attrs,
            local_header_offset,
            is_encrypted: (flags & 0x0001) != 0,
        });

        pos = next_pos;
    }

    Ok(entries)
}

fn read_entry_bytes(
    bytes: &[u8],
    entry: &ZipEntryMeta,
    max_bytes: usize,
) -> Result<(Vec<u8>, bool), String> {
    let lfh_offset = usize::try_from(entry.local_header_offset)
        .map_err(|_| "Некорректное смещение локального заголовка ZIP".to_owned())?;
    if lfh_offset + 30 > bytes.len() || bytes.get(lfh_offset..lfh_offset + 4) != Some(&LFH_SIG) {
        return Err("Повреждённый локальный заголовок ZIP-файла".to_owned());
    }
    let name_len = usize::from(read_u16_le(bytes, lfh_offset + 26).unwrap_or(0));
    let extra_len = usize::from(read_u16_le(bytes, lfh_offset + 28).unwrap_or(0));
    let data_start = lfh_offset
        .checked_add(30)
        .and_then(|v| v.checked_add(name_len))
        .and_then(|v| v.checked_add(extra_len))
        .ok_or_else(|| "Переполнение смещения данных ZIP".to_owned())?;
    let comp_len = usize::try_from(entry.compressed_size)
        .map_err(|_| "Некорректный сжатый размер записи".to_owned())?;
    let data_end = data_start
        .checked_add(comp_len)
        .filter(|&end| end <= bytes.len())
        .ok_or_else(|| "Сжатые данные файла выходят за границы архива".to_owned())?;

    let raw = &bytes[data_start..data_end];
    match entry.compression_method {
        0 => {
            let truncated = raw.len() > max_bytes;
            let take = raw.len().min(max_bytes);
            Ok((raw[..take].to_vec(), truncated))
        }
        8 => {
            let mut decoder = DeflateDecoder::new(raw).take((max_bytes as u64) + 1);
            let mut out = Vec::with_capacity(entry.uncompressed_size.min(max_bytes as u64) as usize);
            decoder
                .read_to_end(&mut out)
                .map_err(|_| "Ошибка распаковки Deflate-потока".to_owned())?;
            let truncated = out.len() > max_bytes;
            if truncated {
                out.truncate(max_bytes);
            }
            Ok((out, truncated))
        }
        other => Err(format!("Неподдерживаемый метод сжатия ZIP ({other})")),
    }
}

fn has_path_traversal(name: &str) -> bool {
    if name.contains('\0') || name.starts_with('/') || name.starts_with('\\') {
        return true;
    }
    if name.len() >= 2 && name.as_bytes()[1] == b':' {
        return true;
    }
    name.split(['/', '\\']).any(|seg| seg == "..")
}

fn is_unix_symlink(external_attrs: u32) -> bool {
    let mode = (external_attrs >> 16) & 0o170000;
    mode == 0o120000
}

fn has_double_php_extension(lower_name: &str) -> bool {
    let base = lower_name.rsplit(['/', '\\']).next().unwrap_or(lower_name);
    if !base.ends_with(".php") {
        return false;
    }
    let stem = &base[..base.len() - 4];
    [".jpg", ".jpeg", ".png", ".gif", ".webp", ".svg", ".txt", ".pdf", ".css", ".js"]
        .iter()
        .any(|ext| stem.ends_with(ext))
}

fn scan_php_source(file_path: &str, source: &str, findings: &mut Vec<ScanFinding>) {
    let Some(regex) = PHP_REGEX_SET.as_ref() else {
        return;
    };
    let mut matched = PatternSet::new(regex.pattern_len());
    let mut in_block_comment = false;

    for (idx, raw_line) in source.lines().enumerate() {
        let trimmed = raw_line.trim();
        if in_block_comment {
            if let Some(end) = trimmed.find("*/") {
                in_block_comment = false;
                let rest = trimmed[end + 2..].trim();
                if rest.is_empty() {
                    continue;
                }
            } else {
                continue;
            }
        }
        if trimmed.is_empty() || trimmed.starts_with("//") || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with("/*") {
            if !trimmed.contains("*/") {
                in_block_comment = true;
            }
            continue;
        }

        matched.clear();
        regex.which_overlapping_matches(&Input::new(raw_line), &mut matched);
        if matched.is_empty() {
            continue;
        }
        let line_no = u32::try_from(idx + 1).ok();
        let snippet = sanitize_snippet(raw_line);
        let has_obf_eval = matched.iter().any(|p| p.as_usize() == 0);
        for pat_id in matched.iter() {
            if let Some(rule) = PHP_RULES.get(pat_id.as_usize()) {
                if has_obf_eval && rule.code == "php_eval_usage" {
                    continue;
                }
                push_finding(
                    findings,
                    ScanFinding {
                        severity: rule.severity,
                        code: rule.code.to_owned(),
                        file: file_path.to_owned(),
                        line: line_no,
                        title: rule.title.to_owned(),
                        detail: rule.detail.to_owned(),
                        snippet: snippet.clone(),
                    },
                );
            }
        }
    }
}

fn extract_xml_tag_text(xml: &str, tag: &str) -> String {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    if let Some(start) = xml.find(&open) {
        let rest = &xml[start + open.len()..];
        if let Some(end) = rest.find(&close) {
            let inner = rest[..end]
                .trim()
                .trim_start_matches("<![CDATA[")
                .trim_end_matches("]]>")
                .trim();
            return sanitize_snippet(inner);
        }
    }
    String::new()
}

fn extract_ocmod_file_paths(xml: &str) -> Vec<String> {
    let mut paths = BTreeSet::new();
    let mut cursor = xml;
    while let Some(pos) = cursor.find("<file") {
        let rest = &cursor[pos + 5..];
        let Some(tag_end) = rest.find('>') else {
            break;
        };
        let attrs = &rest[..tag_end];
        if let Some(p_idx) = attrs.find("path=") {
            let val = &attrs[p_idx + 5..];
            if let Some(quote) = val.chars().next().filter(|&c| c == '"' || c == '\'') {
                let after_q = &val[1..];
                if let Some(close_q) = after_q.find(quote) {
                    for part in after_q[..close_q].split(',') {
                        let clean = sanitize_snippet(part);
                        if !clean.is_empty() && paths.len() < MAX_OCMOD_TARGETS {
                            paths.insert(clean);
                        }
                    }
                }
            }
        }
        cursor = &rest[tag_end + 1..];
    }
    paths.into_iter().collect()
}

fn scan_ocmod_xml(
    file_path: &str,
    xml: &str,
    summary: &mut OcmodSummary,
    findings: &mut Vec<ScanFinding>,
) {
    let lower = xml.to_ascii_lowercase();

    if lower.contains("<!doctype") || lower.contains("<!entity") {
        push_finding(
            findings,
            ScanFinding {
                severity: FindingSeverity::Critical,
                code: "xml_xxe_doctype".to_owned(),
                file: file_path.to_owned(),
                line: None,
                title: "Обнаружен <!DOCTYPE / <!ENTITY в XML (риск XXE)".to_owned(),
                detail: "OCMOD-модификаторы не должны содержать DTD или объявления XML-сущностей.".to_owned(),
                snippet: "<!DOCTYPE / <!ENTITY".to_owned(),
            },
        );
    }

    if !lower.contains("<modification") || !lower.contains("</modification>") {
        push_finding(
            findings,
            ScanFinding {
                severity: FindingSeverity::Warning,
                code: "ocmod_invalid_root".to_owned(),
                file: file_path.to_owned(),
                line: None,
                title: "Нестандартная структура OCMOD XML".to_owned(),
                detail: "Отсутствует корневой тег <modification>...</modification>.".to_owned(),
                snippet: String::new(),
            },
        );
    }

    let opens_file = lower.matches("<file ").count() + lower.matches("<file\t").count();
    let closes_file = lower.matches("</file>").count();
    if opens_file != closes_file {
        push_finding(
            findings,
            ScanFinding {
                severity: FindingSeverity::Warning,
                code: "ocmod_unbalanced_tags".to_owned(),
                file: file_path.to_owned(),
                line: None,
                title: "Несбалансированные теги <file> в OCMOD XML".to_owned(),
                detail: format!("Открывающих <file>: {opens_file}, закрывающих </file>: {closes_file}."),
                snippet: String::new(),
            },
        );
    }

    if summary.name.is_empty() {
        summary.name = extract_xml_tag_text(xml, "name");
    }
    if summary.version.is_empty() {
        summary.version = extract_xml_tag_text(xml, "version");
    }
    if summary.author.is_empty() {
        summary.author = extract_xml_tag_text(xml, "author");
    }
    if summary.code.is_empty() {
        summary.code = extract_xml_tag_text(xml, "code");
    }

    let targets = extract_ocmod_file_paths(xml);
    for target in targets {
        let lower_target = target.to_ascii_lowercase();
        if SENSITIVE_OCMOD_TARGETS
            .iter()
            .any(|sens| lower_target.contains(sens))
        {
            push_finding(
                findings,
                ScanFinding {
                    severity: FindingSeverity::Warning,
                    code: "ocmod_sensitive_target".to_owned(),
                    file: file_path.to_owned(),
                    line: None,
                    title: "OCMOD изменяет критичный файл ядра/авторизации/оформления".to_owned(),
                    detail: format!("Затрагиваемый файл OpenCart: {target}"),
                    snippet: target.clone(),
                },
            );
        }
        if !summary.target_files.contains(&target) && summary.target_files.len() < MAX_OCMOD_TARGETS {
            summary.target_files.push(target);
        }
    }

    // Scan embedded PHP inside <add><![CDATA[...]]></add> blocks using the same linear-time PHP rules.
    scan_php_source(file_path, xml, findings);
}

fn scan_install_json(
    file_path: &str,
    content: &str,
    summary: &mut OcmodSummary,
    findings: &mut Vec<ScanFinding>,
) {
    match serde_json::from_str::<Value>(content) {
        Ok(val) => {
            if summary.name.is_empty() {
                if let Some(name) = val.get("name").and_then(Value::as_str) {
                    summary.name = sanitize_snippet(name);
                }
            }
            if summary.version.is_empty() {
                if let Some(ver) = val.get("version").and_then(Value::as_str) {
                    summary.version = sanitize_snippet(ver);
                }
            }
            if summary.author.is_empty() {
                if let Some(author) = val.get("author").and_then(Value::as_str) {
                    summary.author = sanitize_snippet(author);
                }
            }
        }
        Err(_) => {
            push_finding(
                findings,
                ScanFinding {
                    severity: FindingSeverity::Warning,
                    code: "oc4_invalid_install_json".to_owned(),
                    file: file_path.to_owned(),
                    line: None,
                    title: "Некорректный JSON в install.json".to_owned(),
                    detail: "Файл метаданных расширения OpenCart 4.x не парсится как валидный JSON.".to_owned(),
                    snippet: String::new(),
                },
            );
        }
    }
}

/// Pure, deterministic in-memory ZIP/OCMOD security scan.
pub fn scan_zip_bytes(bytes: &[u8]) -> ScanReport {
    let started = Instant::now();
    let mut review_files = Vec::new();
    let mut findings: Vec<ScanFinding> = Vec::new();
    let mut ocmod_summary = OcmodSummary::default();

    if bytes.is_empty() {
        push_finding(
            &mut findings,
            ScanFinding {
                severity: FindingSeverity::Critical,
                code: "zip_empty".to_owned(),
                file: String::new(),
                line: None,
                title: "Пустой архив релиза".to_owned(),
                detail: "Файл архива имеет нулевой размер.".to_owned(),
                snippet: String::new(),
            },
        );
        return finalize_report(findings, ocmod_summary, "unknown", 0, 0, 0, 0, started);
    }

    if bytes.len() > MAX_ZIP_BYTES {
        push_finding(
            &mut findings,
            ScanFinding {
                severity: FindingSeverity::Critical,
                code: "zip_too_large".to_owned(),
                file: String::new(),
                line: None,
                title: "Архив превышает максимальный размер сканирования (50 МБ)".to_owned(),
                detail: format!("Размер файла: {} байт.", bytes.len()),
                snippet: String::new(),
            },
        );
        return finalize_report(findings, ocmod_summary, "unknown", 0, 0, 0, 0, started);
    }

    let entries = match parse_central_directory(bytes) {
        Ok(entries) => entries,
        Err(reason) => {
            push_finding(
                &mut findings,
                ScanFinding {
                    severity: FindingSeverity::Critical,
                    code: "zip_malformed".to_owned(),
                    file: String::new(),
                    line: None,
                    title: "Повреждённый или небезопасный ZIP-архив".to_owned(),
                    detail: reason,
                    snippet: String::new(),
                },
            );
            return finalize_report(findings, ocmod_summary, "unknown", 0, 0, 0, 0, started);
        }
    };

    let mut total_uncompressed: u64 = 0;
    let mut decompressed_bytes = 0u64;
    let mut php_file_count: i32 = 0;
    let mut xml_file_count: i32 = 0;
    let mut has_install_json = false;
    let mut has_ocmod_xml = false;
    let mut bomb_aborted = false;

    for entry in &entries {
        if has_path_traversal(&entry.name) {
            push_finding(
                &mut findings,
                ScanFinding {
                    severity: FindingSeverity::Critical,
                    code: "path_traversal".to_owned(),
                    file: sanitize_snippet(&entry.name),
                    line: None,
                    title: "Опасный путь файла в архиве (Path Traversal)".to_owned(),
                    detail: "Путь содержит '..', абсолютный префикс, букву диска или нулевой байт.".to_owned(),
                    snippet: sanitize_snippet(&entry.name),
                },
            );
            continue;
        }

        if is_unix_symlink(entry.external_attrs) {
            push_finding(
                &mut findings,
                ScanFinding {
                    severity: FindingSeverity::Critical,
                    code: "symlink_entry".to_owned(),
                    file: sanitize_snippet(&entry.name),
                    line: None,
                    title: "Символическая ссылка внутри ZIP-архива".to_owned(),
                    detail: "Симлинки в архивах модулей запрещены политикой безопасности.".to_owned(),
                    snippet: sanitize_snippet(&entry.name),
                },
            );
            continue;
        }

        if entry.name.ends_with('/') {
            continue;
        }

        if entry.is_encrypted {
            push_finding(
                &mut findings,
                ScanFinding {
                    severity: FindingSeverity::Critical,
                    code: "encrypted_zip_entry".to_owned(),
                    file: sanitize_snippet(&entry.name),
                    line: None,
                    title: "Зашифрованный файл внутри архива".to_owned(),
                    detail: "Запароленные ZIP-архивы не могут быть проверены сканером безопасности.".to_owned(),
                    snippet: String::new(),
                },
            );
            continue;
        }

        total_uncompressed = total_uncompressed.saturating_add(entry.uncompressed_size);
        if total_uncompressed > MAX_TOTAL_UNCOMPRESSED_BYTES {
            push_finding(
                &mut findings,
                ScanFinding {
                    severity: FindingSeverity::Critical,
                    code: "zip_bomb_total_size".to_owned(),
                    file: sanitize_snippet(&entry.name),
                    line: None,
                    title: "Превышен лимит распакованного размера архива (ZIP-бомба)".to_owned(),
                    detail: format!(
                        "Суммарный распакованный размер превышает {} МБ.",
                        MAX_TOTAL_UNCOMPRESSED_BYTES / (1024 * 1024)
                    ),
                    snippet: String::new(),
                },
            );
            bomb_aborted = true;
            break;
        }

        if entry.uncompressed_size >= MIN_RATIO_CHECK_BYTES {
            let ratio = entry.uncompressed_size as f64 / entry.compressed_size.max(1) as f64;
            if ratio > MAX_COMPRESSION_RATIO {
                push_finding(
                    &mut findings,
                    ScanFinding {
                        severity: FindingSeverity::Critical,
                        code: "zip_bomb_ratio".to_owned(),
                        file: sanitize_snippet(&entry.name),
                        line: None,
                        title: "Аномальный коэффициент сжатия (признак ZIP-бомбы)".to_owned(),
                        detail: format!(
                            "Коэффициент сжатия {:.1}x превышает порог {:.0}x ({} → {} байт).",
                            ratio, MAX_COMPRESSION_RATIO, entry.compressed_size, entry.uncompressed_size
                        ),
                        snippet: String::new(),
                    },
                );
                bomb_aborted = true;
                break;
            }
        }

        let lower = entry.name.to_ascii_lowercase();
        let trimmed_lower = lower.trim_start_matches("./");

        if DANGEROUS_EXTENSIONS.iter().any(|ext| trimmed_lower.ends_with(ext)) {
            push_finding(
                &mut findings,
                ScanFinding {
                    severity: FindingSeverity::Critical,
                    code: "dangerous_file_type".to_owned(),
                    file: sanitize_snippet(&entry.name),
                    line: None,
                    title: "Запрещённый исполняемый или опасный тип файла".to_owned(),
                    detail: "Исполняемые скрипты, бинарники и .phar/.phtml запрещены в модулях OpenCart.".to_owned(),
                    snippet: sanitize_snippet(&entry.name),
                },
            );
        } else if has_double_php_extension(trimmed_lower) {
            push_finding(
                &mut findings,
                ScanFinding {
                    severity: FindingSeverity::Critical,
                    code: "double_extension_php".to_owned(),
                    file: sanitize_snippet(&entry.name),
                    line: None,
                    title: "Подозрительное двойное расширение (*.jpg.php и др.)".to_owned(),
                    detail: "Часто используется для маскировки вредоносных скриптов.".to_owned(),
                    snippet: sanitize_snippet(&entry.name),
                },
            );
        }

        if CORE_OVERWRITE_PATHS.contains(&trimmed_lower)
            || trimmed_lower.starts_with("system/engine/")
            || trimmed_lower.starts_with("upload/system/engine/")
        {
            push_finding(
                &mut findings,
                ScanFinding {
                    severity: FindingSeverity::Warning,
                    code: "opencart_core_overwrite".to_owned(),
                    file: sanitize_snippet(&entry.name),
                    line: None,
                    title: "Перезапись системного файла ядра OpenCart".to_owned(),
                    detail: "Модули должны использовать OCMOD или Events вместо прямой замены файлов ядра.".to_owned(),
                    snippet: sanitize_snippet(&entry.name),
                },
            );
        }

        let is_php = trimmed_lower.ends_with(".php") || trimmed_lower.ends_with(".phtml");
        let is_ocmod_xml = super::archive_rules::install_xml(&trimmed_lower)
            || trimmed_lower.ends_with(".ocmod.xml");
        let is_install_json =
            super::archive_rules::install_json(&trimmed_lower);
        let is_xml = trimmed_lower.ends_with(".xml");

        if is_php {
            php_file_count = php_file_count.saturating_add(1);
        }
        if is_xml {
            xml_file_count = xml_file_count.saturating_add(1);
        }
        if is_ocmod_xml {
            has_ocmod_xml = true;
        }
        if is_install_json {
            has_install_json = true;
        }

        let should_inspect = is_php || is_ocmod_xml || is_install_json || is_xml;
        if !should_inspect {
            continue;
        }

        match read_entry_bytes(bytes, entry, MAX_SINGLE_FILE_SCAN_BYTES) {
            Ok((content_bytes, truncated)) => {
                // Guard against forged uncompressed_size in ZIP header.
                let actual_len = content_bytes.len() as u64;
                decompressed_bytes = decompressed_bytes.saturating_add(actual_len);
                if decompressed_bytes > MAX_TOTAL_UNCOMPRESSED_BYTES {
                    push_finding(&mut findings, ScanFinding {
                        severity: FindingSeverity::Critical,
                        code: "zip_bomb_actual_size".to_owned(),
                        file: sanitize_snippet(&entry.name),
                        line: None,
                        title: "Превышен лимит распаковки".to_owned(),
                        detail: "Фактический объём данных превышает 128 МБ.".to_owned(),
                        snippet: String::new(),
                    });
                    break;
                }
                if actual_len >= MIN_RATIO_CHECK_BYTES {
                    let actual_ratio = actual_len as f64 / entry.compressed_size.max(1) as f64;
                    if actual_ratio > MAX_COMPRESSION_RATIO {
                        push_finding(
                            &mut findings,
                            ScanFinding {
                                severity: FindingSeverity::Critical,
                                code: "zip_bomb_ratio".to_owned(),
                                file: sanitize_snippet(&entry.name),
                                line: None,
                                title: "Скрытая ZIP-бомба (реальный коэффициент сжатия)".to_owned(),
                                detail: format!(
                                    "Реальный коэффициент распаковки {:.1}x превышает порог {:.0}x.",
                                    actual_ratio, MAX_COMPRESSION_RATIO
                                ),
                                snippet: String::new(),
                            },
                        );
                        bomb_aborted = true;
                        break;
                    }
                }
                if truncated {
                    push_finding(
                        &mut findings,
                        ScanFinding {
                            severity: FindingSeverity::Warning,
                            code: "oversized_code_file".to_owned(),
                            file: sanitize_snippet(&entry.name),
                            line: None,
                            title: "Слишком большой исходный файл (> 2 МБ)".to_owned(),
                            detail: "Просканированы первые 2 МБ файла; требуется ручная проверка."
                                .to_owned(),
                            snippet: String::new(),
                        },
                    );
                }
                let text = String::from_utf8_lossy(&content_bytes);
                if is_php {
                    let start = findings.len();
                    scan_php_source(&entry.name, &text, &mut findings);
                    if !truncated
                        && findings[start..]
                            .iter()
                            .any(|f| f.code == "php_os_command_exec")
                    {
                        review_files.push(format!(
                            "{}  {}",
                            entry.name,
                            sha_string(&content_bytes)
                        ));
                    }
                } else if is_ocmod_xml {
                    scan_ocmod_xml(&entry.name, &text, &mut ocmod_summary, &mut findings);
                } else if is_xml {
                    let lower_xml = text.to_ascii_lowercase();
                    if lower_xml.contains("<!doctype") || lower_xml.contains("<!entity") {
                        push_finding(
                            &mut findings,
                            ScanFinding {
                                severity: FindingSeverity::Critical,
                                code: "xml_xxe_doctype".to_owned(),
                                file: sanitize_snippet(&entry.name),
                                line: None,
                                title: "Обнаружен <!DOCTYPE / <!ENTITY в XML (риск XXE)".to_owned(),
                                detail: "XML-файлы модулей не должны содержать DTD-объявления.".to_owned(),
                                snippet: "<!DOCTYPE / <!ENTITY".to_owned(),
                            },
                        );
                    }
                } else if is_install_json {
                    scan_install_json(&entry.name, &text, &mut ocmod_summary, &mut findings);
                }
            }
            Err(err) => {
                push_finding(
                    &mut findings,
                    ScanFinding {
                        severity: FindingSeverity::Warning,
                        code: "zip_entry_unreadable".to_owned(),
                        file: sanitize_snippet(&entry.name),
                        line: None,
                        title: "Не удалось распаковать файл для анализа".to_owned(),
                        detail: err,
                        snippet: String::new(),
                    },
                );
            }
        }
    }

    if !bomb_aborted && entries.is_empty() {
        push_finding(
            &mut findings,
            ScanFinding {
                severity: FindingSeverity::Warning,
                code: "zip_no_entries".to_owned(),
                file: String::new(),
                line: None,
                title: "Архив не содержит файлов".to_owned(),
                detail: "Проверьте содержимое загруженного релиза.".to_owned(),
                snippet: String::new(),
            },
        );
    }

    let package_format = if has_install_json {
        "oc4_extension"
    } else if has_ocmod_xml {
        "ocmod_archive"
    } else if php_file_count > 0 {
        "php_archive"
    } else {
        "unknown"
    };

    let mut report = finalize_report(
        findings,
        ocmod_summary,
        package_format,
        i32::try_from(entries.len()).unwrap_or(i32::MAX),
        php_file_count,
        xml_file_count,
        i64::try_from(total_uncompressed).unwrap_or(i64::MAX),
        started,
    );
    report.review_files = review_files;
    report
}

#[allow(clippy::too_many_arguments)]
fn finalize_report(
    findings: Vec<ScanFinding>,
    ocmod_summary: OcmodSummary,
    package_format: &str,
    entry_count: i32,
    php_file_count: i32,
    xml_file_count: i32,
    total_uncompressed_bytes: i64,
    started: Instant,
) -> ScanReport {
    let mut critical_count = 0i32;
    let mut warning_count = 0i32;
    let mut info_count = 0i32;
    for f in &findings {
        match f.severity {
            FindingSeverity::Critical => critical_count = critical_count.saturating_add(1),
            FindingSeverity::Warning => warning_count = warning_count.saturating_add(1),
            FindingSeverity::Info => info_count = info_count.saturating_add(1),
        }
    }
    let status = if critical_count > 0 {
        "blocked"
    } else if warning_count > 0 {
        "warning"
    } else {
        "clean"
    };
    let duration_ms = i32::try_from(started.elapsed().as_millis()).unwrap_or(i32::MAX);

    ScanReport {
        scanner_version: SCANNER_VERSION.to_owned(),
        status: status.to_owned(),
        package_format: package_format.to_owned(),
        entry_count,
        php_file_count,
        xml_file_count,
        total_uncompressed_bytes,
        critical_count,
        warning_count,
        info_count,
        ocmod_summary,
        findings,
        review_files: Vec::new(),
        duration_ms,
    }
}

fn is_safe_storage_key(key: &str) -> bool {
    key.len() <= 1024
        && !key.contains(['\\', ':'])
        && !key.chars().any(char::is_control)
        && key.split('/').all(|part| {
            !matches!(part, "" | "." | "..") && part.len() <= 255
        })
}

pub(crate) async fn release_path(root: &std::path::Path, key: &str) -> std::io::Result<std::path::PathBuf> {
    use std::io::{Error, ErrorKind};
    if !is_safe_storage_key(key) {
        return Err(Error::from(ErrorKind::InvalidInput));
    }
    let mut path = root.to_owned();
    for component in key.split('/') {
        path.push(component);
        if tokio::fs::symlink_metadata(&path).await?.is_symlink() {
            return Err(Error::from(ErrorKind::PermissionDenied));
        }
    }
    if !tokio::fs::metadata(&path).await?.is_file() {
        return Err(Error::from(ErrorKind::InvalidData));
    }
    Ok(path)
}

#[test]
fn legacy_release_paths() {
    assert!(is_safe_storage_key("tbank-3.15.3/module.ocmod.zip"));
    assert!(is_safe_storage_key("module.zip"));
    for key in ["", "/tmp/file", "../file", "dir/../x", "dir//x", "./x", "dir/.", "C:\\dir", "dir/\0x"] {
        assert!(!is_safe_storage_key(key));
    }
}

async fn auto_quarantine_enabled(state: &AppState) -> bool {
    sqlx::query_scalar::<_, Option<bool>>(
        "SELECT (value->>'auto_quarantine_critical')::boolean
         FROM site_settings
         WHERE key = 'module_moderation_sla'",
    )
    .fetch_optional(&state.db)
    .await
    .ok()
    .flatten()
    .flatten()
    .unwrap_or(true)
}

/// Scans all files belonging to a `module_releases` record, persists the report,
/// and automatically quarantines the release if critical threats are detected.
pub async fn scan_release_by_id(
    state: &AppState,
    release_id: Uuid,
    triggered_by: Option<Uuid>,
) -> anyhow::Result<Option<ScanReport>> {
    let release_row: Option<(Uuid, String, String, String, Uuid)> = sqlx::query_as(
        "SELECT r.module_id, r.version, r.storage_key, r.release_status, m.seller_id
         FROM module_releases r
         JOIN modules m ON m.id = r.module_id
         WHERE r.id = $1",
    )
    .bind(release_id)
    .fetch_optional(&state.db)
    .await?;

    let Some((module_id, version, fallback_key, current_release_status, seller_id)) = release_row
    else {
        return Ok(None);
    };

    let files: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT id, storage_key
         FROM module_release_files
         WHERE release_id = $1
         ORDER BY id ASC",
    )
    .bind(release_id)
    .fetch_all(&state.db)
    .await?;

    let targets: Vec<(Option<Uuid>, String)> = if files.is_empty() {
        vec![(None, fallback_key)]
    } else {
        files.into_iter().map(|(fid, k)| (Some(fid), k)).collect()
    };

    let mut exceptions = Vec::new();
    let mut blocked = false;
    let mut worst_report: Option<ScanReport> = None;
    let mut worst_file_id: Option<Uuid> = None;

    for (file_id, storage_key) in targets {
        let report = if !is_safe_storage_key(&storage_key) {
            finalize_report(
                vec![ScanFinding {
                    severity: FindingSeverity::Critical,
                    code: "invalid_storage_key".to_owned(),
                    file: sanitize_snippet(&storage_key),
                    line: None,
                    title: "Небезопасный ключ хранения архива".to_owned(),
                    detail: "Ключ файла не прошёл проверку границ директории.".to_owned(),
                    snippet: String::new(),
                }],
                OcmodSummary::default(),
                "unknown",
                0,
                0,
                0,
                0,
                Instant::now(),
            )
        } else {
            let contents = crate::services::storage_hub::read_release_for_scanner(
                state,
                &storage_key,
                MAX_ZIP_BYTES,
            )
            .await;
            match contents {
                Ok(bytes) => tokio::task::spawn_blocking(move || scan_zip_bytes(&bytes))
                    .await
                    .unwrap_or_else(|_| {
                        finalize_report(
                            vec![ScanFinding {
                                severity: FindingSeverity::Warning,
                                code: "scanner_task_failed".to_owned(),
                                file: storage_key.clone(),
                                line: None,
                                title: "Внутренняя ошибка задачи сканирования".to_owned(),
                                detail: "Повторите сканирование вручную.".to_owned(),
                                snippet: String::new(),
                            }],
                            OcmodSummary::default(),
                            "unknown",
                            0,
                            0,
                            0,
                            0,
                            Instant::now(),
                        )
                    }),
                Err(_) => finalize_report(
                    vec![ScanFinding {
                        severity: FindingSeverity::Critical,
                        code: "release_file_missing".to_owned(),
                        file: storage_key.clone(),
                        line: None,
                        title: "Файл архива не найден на диске".to_owned(),
                        detail: "Проверьте наличие файла в хранилище релизов.".to_owned(),
                        snippet: String::new(),
                    }],
                    OcmodSummary::default(),
                    "unknown",
                    0,
                    0,
                    0,
                    0,
                    Instant::now(),
                ),
            }
        };

        if report.status == "blocked" {
            if let Some(key) = report.review_key() {
                exceptions.push(key);
            } else {
                blocked = true;
            }
        }
        let is_worse = match &worst_report {
            None => true,
            Some(prev) => severity_rank(&report.status) > severity_rank(&prev.status),
        };
        if is_worse {
            worst_report = Some(report);
            worst_file_id = file_id;
        }
    }

    let Some(report) = worst_report else {
        return Ok(None);
    };

    let auto_quarantine_cfg = auto_quarantine_enabled(state).await;
    let mut tx = state.db.begin().await?;
    let mut approvals = Vec::new();
    for (fingerprint, files) in exceptions {
        match review_permission(
            &mut tx,
            module_id,
            seller_id,
            &version,
            &fingerprint,
            &files,
        )
        .await?
        {
            Some(pair) => approvals.push(pair),
            None => blocked = true,
        }
    }
    let exempt = !blocked && !approvals.is_empty() && report.status == "blocked";
    if exempt {
        for (rule, review) in approvals {
            record_use(&mut tx, release_id, rule, review).await?;
        }
    }
    let should_auto_quarantine = report.status == "blocked"
        && !exempt
        && auto_quarantine_cfg
        && current_release_status == "approved";
    let ocmod_json = serde_json::to_value(&report.ocmod_summary).unwrap_or_else(|_| json!({}));
    let findings_json = serde_json::to_value(&report.findings).unwrap_or_else(|_| json!([]));

    sqlx::query(
        "INSERT INTO module_release_scans (
            release_id, release_file_id, scanner_version, status, package_format,
            entry_count, php_file_count, xml_file_count, total_uncompressed_bytes,
            critical_count, warning_count, info_count, ocmod_summary, findings,
            duration_ms, auto_quarantined, triggered_by
         )
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17)",
    )
    .bind(release_id)
    .bind(worst_file_id)
    .bind(&report.scanner_version)
    .bind(&report.status)
    .bind(&report.package_format)
    .bind(report.entry_count)
    .bind(report.php_file_count)
    .bind(report.xml_file_count)
    .bind(report.total_uncompressed_bytes)
    .bind(report.critical_count)
    .bind(report.warning_count)
    .bind(report.info_count)
    .bind(&ocmod_json)
    .bind(&findings_json)
    .bind(report.duration_ms)
    .bind(should_auto_quarantine)
    .bind(triggered_by)
    .execute(&mut *tx)
    .await?;

    let ocmod_check_status = if exempt {
        "warn"
    } else if report.critical_count > 0 {
        "error"
    } else if report.warning_count > 0 {
        "warn"
    } else {
        "ok"
    };
    let has_php8_blocker = report.findings.iter().any(|f| {
        matches!(
            f.code.as_str(),
            "php_create_function" | "php_preg_replace_e"
        )
    });
    let php_compat: Vec<&str> = if has_php8_blocker {
        vec!["7.4"]
    } else {
        vec!["7.4", "8.1", "8.2", "8.3"]
    };
    let mut invalidated = false;
    if should_auto_quarantine {
        let block_reason = report.primary_block_reason();
        sqlx::query(
            "UPDATE module_releases
             SET security_scan_status = $2,
                 security_scanned_at = now(),
                 security_scan_notes = $5,
                 ocmod_check_status = $6,
                 php_compat = $7,
                 release_status = 'quarantined',
                 quarantine_reason = $3,
                 reviewed_by = COALESCE($4, reviewed_by),
                 reviewed_at = now()
             WHERE id = $1",
        )
        .bind(release_id)
        .bind(&report.status)
        .bind(&block_reason)
        .bind(triggered_by)
        .bind(&findings_json)
        .bind(ocmod_check_status)
        .bind(&php_compat)
        .execute(&mut *tx)
        .await?;

        // Roll current_version back to the latest remaining approved release if needed.
        let active_version: String =
            sqlx::query_scalar("SELECT current_version FROM modules WHERE id = $1 FOR UPDATE")
                .bind(module_id)
                .fetch_one(&mut *tx)
                .await?;
        if active_version == version {
            let fallback_version: Option<String> = sqlx::query_scalar(
                "SELECT version FROM module_releases
                 WHERE module_id = $1 AND release_status = 'approved'
                 ORDER BY created_at DESC LIMIT 1",
            )
            .bind(module_id)
            .fetch_optional(&mut *tx)
            .await?;
            sqlx::query("UPDATE modules SET current_version = $2, updated_at = now() WHERE id = $1")
                .bind(module_id)
                .bind(fallback_version.as_deref().unwrap_or(""))
                .execute(&mut *tx)
                .await?;
        }

        let actor_id = match triggered_by {
            Some(uid) => uid,
            None => sqlx::query_scalar::<_, Uuid>(
                "SELECT id FROM users WHERE role_code = 'superadmin' AND NOT is_anonymized ORDER BY id ASC LIMIT 1",
            )
            .fetch_optional(&mut *tx)
            .await?
            .unwrap_or(seller_id),
        };

        sqlx::query(
            "INSERT INTO admin_module_audit_log
                (module_id, actor_id, action, reason_code, reason_text, before_state, after_state, notify_author, mail_due)
             VALUES ($1, $2, 'scan_result', 'security_issue', $3, $4, $5, true, now())",
        )
        .bind(module_id)
        .bind(actor_id)
        .bind(&block_reason)
        .bind(json!({"version": version, "release_status": current_release_status}))
        .bind(json!({
            "version": version,
            "release_status": "quarantined",
            "security_scan_status": report.status,
            "critical_count": report.critical_count,
            "warning_count": report.warning_count,
        }))
        .execute(&mut *tx)
        .await?;
        invalidated = true;
    } else {
        sqlx::query(
            "UPDATE module_releases
             SET security_scan_status = $2,
                 security_scanned_at = now(),
                 security_scan_notes = $3,
                 ocmod_check_status = $4,
                 php_compat = $5
             WHERE id = $1",
        )
        .bind(release_id)
        .bind(if exempt {
            "warning"
        } else {
            report.status.as_str()
        })
        .bind(&findings_json)
        .bind(ocmod_check_status)
        .bind(&php_compat)
        .execute(&mut *tx)
        .await?;

        if let Some(actor_id) = triggered_by {
            sqlx::query(
                "INSERT INTO admin_module_audit_log
                    (module_id, actor_id, action, reason_code, reason_text, before_state, after_state, notify_author, mail_due)
                 VALUES ($1, $2, 'scan_result', '', $3, $4, $5, false, NULL)",
            )
            .bind(module_id)
            .bind(actor_id)
            .bind(format!(
                "Ручное сканирование релиза v{}: {} (крит.: {}, предупр.: {})",
                version, report.status, report.critical_count, report.warning_count
            ))
            .bind(json!({"version": version}))
            .bind(json!({
                "security_scan_status": report.status,
                "critical_count": report.critical_count,
                "warning_count": report.warning_count,
            }))
            .execute(&mut *tx)
            .await?;
        }
    }

    tx.commit().await?;

    if invalidated {
        state.presentation.layout.invalidate();
        state.presentation.advisor.invalidate();
        state.cache.bump_catalog();
        state.cache.bump_layout();
    }

    Ok(Some(report))
}

fn severity_rank(status: &str) -> u8 {
    match status {
        "blocked" => 3,
        "warning" => 2,
        "clean" => 1,
        _ => 0,
    }
}

/// Scans up to `limit` pending releases immediately (used by background worker and manual sweep).
pub async fn scan_pending_releases(
    state: &AppState,
    limit: i64,
    triggered_by: Option<Uuid>,
) -> anyhow::Result<usize> {
    let pending_ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id
         FROM module_releases
         WHERE security_scan_status = 'pending'
         ORDER BY id ASC
         LIMIT $1",
    )
    .bind(limit.clamp(1, 20))
    .fetch_all(&state.db)
    .await?;

    let mut count = 0usize;
    for release_id in pending_ids {
        match scan_release_by_id(state, release_id, triggered_by).await {
            Ok(Some(_)) => count += 1,
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(%error, %release_id, "release security scan failed");
            }
        }
    }
    Ok(count)
}

/// Background worker loop polling pending module releases on the isolated worker pool.
pub async fn run_worker(state: AppState) {
    loop {
        match scan_pending_releases(&state, 4, None).await {
            Ok(n) if n > 0 => {
                tokio::time::sleep(Duration::from_millis(500)).await;
                continue;
            }
            Ok(_) => {}
            Err(error) => tracing::warn!(%error, "release scanner worker error"),
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compression, write::DeflateEncoder};
    use std::io::Write;

    fn check_variants(bytes: &[u8], expected: usize) {
        use crate::services::archive_watermark as wm;
        let key = [64u8; 32];
        let module = Uuid::now_v7();
        let packs = packages(bytes);
        assert_eq!(packs.len(), expected);
        for installer in packs {
            let (p, raw) = package(bytes, installer.code).unwrap();
            let (marked, meta) = wm::watermark_zip_bytes_with_key(&raw, module, &key).unwrap();
            assert_eq!(meta.channels_mask, 15);
            let result = wm::inspect_leaked_zip_with_keys(&marked, &[key]);
            assert_eq!(result.detected_module_id, Some(module));
            assert_eq!(
                result.detected_token_hex.as_ref(),
                Some(&meta.issue_token_hex)
            );
            let original = parse_central_directory(&raw).unwrap();
            let updated = parse_central_directory(&marked).unwrap();
            assert_eq!(original.len(), updated.len());
            for e in original.iter().filter(|e| !e.name.ends_with(".xml")) {
                let to = updated.iter().find(|f| f.name == e.name).unwrap();
                assert_eq!(
                    read_entry_bytes(&raw, e, 32 << 20).unwrap(),
                    read_entry_bytes(&marked, to, 32 << 20).unwrap()
                );
            }
            eprintln!(
                "{}: {} entries, mask {}",
                p.code,
                updated.len(),
                meta.channels_mask
            );
            if let Some(dir) = std::env::var_os("MIRO_PACKAGE_QA_DIR") {
                std::fs::write(
                    std::path::Path::new(&dir).join(format!("{}.zip", p.code)),
                    marked,
                )
                .unwrap();
            }
        }
        assert!(package(bytes, "../OC4").is_none());
    }

    #[test]
    fn versioned_installers() {
        let zip = build_test_zip(&[
            ("upload/a.php", b"<?php", false, None),
            ("upload/b.txt", b"B", true, None),
            ("upload/c.txt", b"C", false, None),
            ("upload/d.txt", b"D", false, None),
        ]);
        let both = build_test_zip(&[
            ("packages/OC3/shop.ocmod.zip", &zip, true, None),
            ("OC23/shop.ocmod.zip", &zip, false, None),
            ("extras/shop.ocmod.zip", &zip, false, None),
        ]);
        if let Some(dir) = std::env::var_os("MIRO_PACKAGE_QA_DIR") {
            std::fs::write(std::path::Path::new(&dir).join("test-bundle.zip"), &both).unwrap();
        }
        check_variants(&both, 2);
        let invalid = build_test_zip(&[
            ("packages/OC3/shop.ocmod.zip", &zip, true, None),
            ("OC3/other.ocmod.zip", &zip, true, None),
        ]);
        assert!(packages(&invalid).is_empty());
        assert!(
            packages(&build_test_zip(&[(
                "OC3/../shop.ocmod.zip",
                &zip,
                false,
                None
            )]))
            .is_empty()
        );
        let mut damaged = both.clone();
        damaged[30] = b'/';
        assert!(packages(&damaged).is_empty());
        if let Some(path) = std::env::var_os("MIRO_PACKAGE_QA_ARCHIVE") {
            check_variants(&std::fs::read(path).unwrap(), 5);
        }
    }

    /// Minimal deterministic ZIP builder for unit tests (supports Store, Deflate, and Unix mode bits).
    fn build_test_zip(entries: &[(&str, &[u8], bool, Option<u32>)]) -> Vec<u8> {
        let mut buf = Vec::new();
        let mut cd = Vec::new();

        for &(name, data, deflate, unix_mode) in entries {
            let local_offset = buf.len() as u32;
            let (method, payload) = if deflate {
                let mut enc = DeflateEncoder::new(Vec::new(), Compression::best());
                enc.write_all(data).unwrap();
                (8u16, enc.finish().unwrap())
            } else {
                (0u16, data.to_vec())
            };
            let crc = simple_crc32(data);
            let name_bytes = name.as_bytes();
            let comp_len = payload.len() as u32;
            let uncomp_len = data.len() as u32;

            // Local file header
            buf.extend_from_slice(&LFH_SIG);
            buf.extend_from_slice(&20u16.to_le_bytes());
            buf.extend_from_slice(&0u16.to_le_bytes());
            buf.extend_from_slice(&method.to_le_bytes());
            buf.extend_from_slice(&0u16.to_le_bytes());
            buf.extend_from_slice(&0u16.to_le_bytes());
            buf.extend_from_slice(&crc.to_le_bytes());
            buf.extend_from_slice(&comp_len.to_le_bytes());
            buf.extend_from_slice(&uncomp_len.to_le_bytes());
            buf.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            buf.extend_from_slice(&0u16.to_le_bytes());
            buf.extend_from_slice(name_bytes);
            buf.extend_from_slice(&payload);

            // Central directory header
            let ext_attr = unix_mode.map(|m| m << 16).unwrap_or(0);
            cd.extend_from_slice(&CD_SIG);
            cd.extend_from_slice(&0x0314u16.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&method.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&crc.to_le_bytes());
            cd.extend_from_slice(&comp_len.to_le_bytes());
            cd.extend_from_slice(&uncomp_len.to_le_bytes());
            cd.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&ext_attr.to_le_bytes());
            cd.extend_from_slice(&local_offset.to_le_bytes());
            cd.extend_from_slice(name_bytes);
        }

        let cd_offset = buf.len() as u32;
        let cd_size = cd.len() as u32;
        buf.extend_from_slice(&cd);

        // End of central directory
        buf.extend_from_slice(&EOCD_SIG);
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        buf.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        buf.extend_from_slice(&cd_size.to_le_bytes());
        buf.extend_from_slice(&cd_offset.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf
    }

    fn simple_crc32(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &b in data {
            crc ^= u32::from(b);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            }
        }
        !crc
    }

    #[test]
    fn large_dependency_tree_is_scanned_to_the_last_file() {
        let names: Vec<_> = (0..20618).map(|i|format!("vendor/lib/{i}.txt")).collect();
        let mut files: Vec<_> = names.iter().map(|name|(name.as_str(),b"x".as_slice(),false,None)).collect();
        files.push(("upload/test.php", b"<?php shell_exec($command);", false, None));
        let report = scan_zip_bytes(&build_test_zip(&files));
        assert!(report.findings.iter().any(|f|f.code=="php_os_command_exec"));
        assert_eq!(report.status, "blocked");
        let too_many = vec![("file",b"x".as_slice(),false,None);MAX_ENTRIES+1];
        assert_eq!(scan_zip_bytes(&build_test_zip(&too_many)).status,"blocked");
    }

    #[test]
    fn clean_ocmod_archive_passes_and_extracts_summary() {
        let xml = br#"<?xml version="1.0" encoding="utf-8"?>
<modification>
  <name>TurboCache Pro</name>
  <code>turbocache_pro</code>
  <version>2.4.1</version>
  <author>Strizh Dev</author>
  <file path="catalog/controller/product/product.php">
    <operation><search><![CDATA[$data['heading']]]></search><add position="after"><![CDATA[$data['cached'] = true;]]></add></operation>
  </file>
</modification>"#;
        let php = br#"<?php
class ControllerExtensionModuleTurboCache extends Controller {
    public function index(): string {
        $id = (int)$this->request->get['product_id'];
        return $this->load->view('extension/module/turbocache', ['id' => $id]);
    }
}"#;
        let zip = build_test_zip(&[
            ("install.xml", xml, true, None),
            ("upload/catalog/controller/extension/module/turbocache.php", php, true, None),
        ]);
        let report = scan_zip_bytes(&zip);
        assert_eq!(report.status, "clean");
        assert_eq!(report.package_format, "ocmod_archive");
        assert_eq!(report.critical_count, 0);
        assert_eq!(report.warning_count, 0);
        assert_eq!(report.php_file_count, 1);
        assert_eq!(report.xml_file_count, 1);
        assert_eq!(report.ocmod_summary.name, "TurboCache Pro");
        assert_eq!(
            report.ocmod_summary.target_files,
            vec!["catalog/controller/product/product.php"]
        );
    }

    #[test]
    fn clean_oc4_extension_detects_format_and_metadata() {
        let json = br#"{"name":"SEO Pro 4","version":"4.1.0","author":"Alpha IT","link":"https://miropencart.ru"}"#;
        let php = br#"<?php namespace Opencart\Catalog\Controller\Extension\SeoPro; class Module {}"#;
        let zip = build_test_zip(&[
            ("install.json", json, true, None),
            ("catalog/controller/module/seo_pro.php", php, false, None),
        ]);
        let report = scan_zip_bytes(&zip);
        assert_eq!(report.status, "clean");
        assert_eq!(report.package_format, "oc4_extension");
        assert_eq!(report.ocmod_summary.name, "SEO Pro 4");
        assert_eq!(report.ocmod_summary.version, "4.1.0");
    }

    #[test]
    fn review_requires_same_file_bytes_path_and_no_other_critical_risk() {
        let key = |path: &str, code: &[u8]| {
            scan_zip_bytes(&build_test_zip(&[(path, code, true, None)])).review_key()
        };
        let php = b"<?php shell_exec($command);";
        let known = key("upload/a.php", php);
        assert!(known.is_some());
        assert_ne!(
            known,
            key("upload/a.php", b"<?php shell_exec($command); // changed")
        );
        assert_ne!(known, key("upload/b.php", php));
        assert!(key("upload/a.php", b"<?php echo 1;").is_none());
        assert!(
            key(
                "upload/a.php",
                b"<?php shell_exec($command); eval(base64_decode($_POST['cmd']));"
            )
            .is_none()
        );
    }

    #[test]
    fn blocks_obfuscated_php_webshell_and_shell_exec_with_line_numbers() {
        let bad_php = b"<?php\n// clean comment\n$x = eval(base64_decode($_POST['cmd']));\nshell_exec('id');\n";
        let zip = build_test_zip(&[("upload/catalog/controller/evil.php", bad_php, true, None)]);
        let report = scan_zip_bytes(&zip);
        assert_eq!(report.status, "blocked");
        assert!(report.critical_count >= 2);
        assert!(report.findings.iter().any(|f| f.code == "php_eval_obfuscated" && f.line == Some(3)));
        assert!(report.findings.iter().any(|f| f.code == "php_os_command_exec" && f.line == Some(4)));
    }

    #[test]
    fn blocks_path_traversal_and_unix_symlinks() {
        let zip = build_test_zip(&[
            ("../../etc/passwd", b"root:x:0:0", false, None),
            ("upload/link.php", b"/etc/shadow", false, Some(0o120777)),
        ]);
        let report = scan_zip_bytes(&zip);
        assert_eq!(report.status, "blocked");
        assert!(report.findings.iter().any(|f| f.code == "path_traversal"));
        assert!(report.findings.iter().any(|f| f.code == "symlink_entry"));
    }

    #[test]
    fn blocks_xxe_doctype_inside_ocmod_xml() {
        let xxe = br#"<?xml version="1.0"?>
<!DOCTYPE foo [ <!ENTITY xxe SYSTEM "file:///etc/passwd"> ]>
<modification><name>Bad</name></modification>"#;
        let zip = build_test_zip(&[("install.xml", xxe, true, None)]);
        let report = scan_zip_bytes(&zip);
        assert_eq!(report.status, "blocked");
        assert!(report.findings.iter().any(|f| f.code == "xml_xxe_doctype"));
    }

    #[test]
    fn blocks_zip_bomb_by_compression_ratio_without_exhausting_ram() {
        // 512 KB of zeros compresses to ~550 bytes (> 900x ratio) -> instantly caught!
        let zeros = vec![0u8; 512 * 1024];
        let zip = build_test_zip(&[("upload/huge.php", &zeros, true, None)]);
        let report = scan_zip_bytes(&zip);
        assert_eq!(report.status, "blocked");
        assert!(report.findings.iter().any(|f| f.code == "zip_bomb_ratio"));
    }

    #[test]
    fn flags_sensitive_ocmod_target_and_ioncube_as_warnings() {
        let xml = br#"<modification><name>AuthHook</name><file path="admin/controller/common/login.php"><operation><search>a</search><add>b</add></operation></file></modification>"#;
        let php = b"<?php if (!function_exists('ioncube_loader_version')) { die('Need IonCube'); }";
        let zip = build_test_zip(&[
            ("install.xml", xml, true, None),
            ("upload/admin/controller/extension/module/auth.php", php, true, None),
        ]);
        let report = scan_zip_bytes(&zip);
        assert_eq!(report.status, "warning");
        assert_eq!(report.critical_count, 0);
        assert!(report.warning_count >= 2);
        assert!(report.findings.iter().any(|f| f.code == "ocmod_sensitive_target"));
        assert!(report.findings.iter().any(|f| f.code == "php_encoded_loader"));
    }

    #[test]
    fn handles_corrupted_non_zip_bytes_gracefully() {
        let report = scan_zip_bytes(b"not a zip archive at all");
        assert_eq!(report.status, "blocked");
        assert!(report.findings.iter().any(|f| f.code == "zip_malformed"));
    }
}

pub(crate) async fn review_permission(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    module: Uuid,
    seller: Uuid,
    version: &str,
    key: &str,
    files: &str,
) -> sqlx::Result<Option<(Uuid, Uuid)>> {
    sqlx::query("INSERT INTO release_observations(module_id,seller_id,version,fingerprint,files) VALUES($1,$2,$3,$4,$5)
        ON CONFLICT(seller_id,module_id,fingerprint) DO UPDATE SET seen_at=now(),version=excluded.version")
        .bind(module).bind(seller).bind(version).bind(key).bind(files).execute(&mut **tx).await?;
    sqlx::query_as("SELECT a.rule_id,a.review_id FROM allowed_release_reviews a JOIN release_rules r ON r.id=a.rule_id JOIN release_reviews v ON v.id=a.review_id
      WHERE a.module_id=$1 AND a.seller_id=$2 AND a.fingerprint=$3 AND r.revoked_at IS NULL AND v.revoked_at IS NULL FOR SHARE OF r,v")
        .bind(module).bind(seller).bind(key).fetch_optional(&mut **tx).await
}

pub(crate) async fn record_use(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    release: Uuid,
    rule: Uuid,
    review: Uuid,
) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO release_rule_usage(release_id,rule_id,review_id) VALUES($1,$2,$3) ON CONFLICT DO NOTHING")
        .bind(release).bind(rule).bind(review).execute(&mut **tx).await?;
    Ok(())
}

// Only exact installer slots are addressable. No arbitrary path or recursive extraction.
#[derive(Debug, Clone)]
pub(crate) struct Package {
    pub code: &'static str,
    pub build: &'static str,
    pub filename: String,
    pub size: i64,
}

const SLOTS: [(&str, &str); 7] = [
    ("OC4", "4.x"),
    ("OC3", "3.x"),
    ("OC23", "2.3"),
    ("OC22", "2.2"),
    ("OC21", "2.1"),
    ("OC20", "2.0"),
    ("OC15", "1.5"),
];

fn package_slots(bytes: &[u8]) -> Option<Vec<(Package, ZipEntryMeta)>> {
    let mut slots = Vec::new();
    let mut total = 0u64;
    for entry in parse_central_directory(bytes).ok()? {
        let path = entry.name.strip_prefix("packages/").unwrap_or(&entry.name);
        let Some((folder, name)) = path.split_once('/') else {
            continue;
        };
        let Some(&(code, build)) = SLOTS.iter().find(|(s, _)| *s == folder) else {
            continue;
        };
        if !name.to_ascii_lowercase().ends_with(".zip") {
            continue;
        }
        if name.len() > 120
            || name.starts_with('.')
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
            || !(name.ends_with(".ocmod.zip") || (code == "OC15" && name.ends_with(".zip")))
            || entry.is_encrypted
            || is_unix_symlink(entry.external_attrs)
            || !matches!(entry.compression_method, 0 | 8)
            || !(22..=32 * 1024 * 1024).contains(&entry.uncompressed_size)
            || slots
                .iter()
                .any(|(p, _): &(Package, ZipEntryMeta)| p.code == code)
        {
            return None;
        }
        total = total.checked_add(entry.uncompressed_size)?;
        if total > 64 * 1024 * 1024 {
            return None;
        }
        let pos = usize::try_from(entry.local_header_offset).ok()?;
        let len = usize::from(read_u16_le(bytes, pos + 26)?);
        if bytes.get(pos..pos + 4)? != LFH_SIG
            || bytes.get(pos + 30..pos + 30 + len)? != entry.name.as_bytes()
            || read_u16_le(bytes, pos + 6)? & 1 != 0
            || read_u16_le(bytes, pos + 8)? != entry.compression_method
        {
            return None;
        }
        slots.push((
            Package {
                code,
                build,
                filename: name.to_owned(),
                size: entry.uncompressed_size as i64,
            },
            entry,
        ));
    }
    slots.sort_by_key(|(p, _)| SLOTS.iter().position(|(code, _)| *code == p.code));
    Some(slots)
}

fn checked_package(bytes: &[u8], entry: &ZipEntryMeta) -> Option<Vec<u8>> {
    let (body, truncated) =
        read_entry_bytes(bytes, entry, entry.uncompressed_size as usize).ok()?;
    if truncated
        || body.len() as u64 != entry.uncompressed_size
        || super::archive_watermark::crc32_ieee(&body) != entry.crc
        || !body.starts_with(&LFH_SIG)
    {
        return None;
    }
    let inner = parse_central_directory(&body).ok()?;
    // The four-channel format requires at least four entries for its ordering channel.
    if inner.len()<4
        || !inner
            .iter()
            .any(|i| i.name == "install.json" || i.name.starts_with("upload/"))
        || inner.iter().any(|i| {
            i.is_encrypted
                || has_path_traversal(&i.name)
                || is_unix_symlink(i.external_attrs)
                || i.name.to_ascii_lowercase().ends_with(".zip")
        })
    {
        return None;
    }
    Some(body)
}

pub(crate) fn packages(bytes: &[u8]) -> Vec<Package> {
    package_slots(bytes)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(p, e)| checked_package(bytes, &e).map(|_| p))
        .collect()
}

pub(crate) fn package(bytes: &[u8], code: &str) -> Option<(Package, Vec<u8>)> {
    let (p, e) = package_slots(bytes)?
        .into_iter()
        .find(|(p, _)| p.code == code)?;
    Some((p, checked_package(bytes, &e)?))
}
