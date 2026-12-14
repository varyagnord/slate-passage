use std::time::Duration;

use axum::{
    Form,
    extract::{Extension, Path, Query, State},
    http::HeaderMap,
    response::{Redirect, Response},
};
use miropencart_templates::{
    Kopecks,
    admin_modules::{
        AuditRow, HubPage, HubResults, ManagePage, ModuleQueueRow, QueueTab, ReasonOption,
        ReleaseFileRow, ReviewDrawer, ReviewRow, ScanFindingView, SlaOverview,
    },
};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use super::{
    admin_access::OWNER,
    auth::AdminSession,
    downloads, session,
};
use crate::{
    error::{AppError, HtmlTemplate},
    services::mail,
    state::AppState,
};

pub const REASONS: &[ReasonOption] = &[
    ReasonOption { code: "incomplete_desc", label: "Неполное описание, скриншоты или инструкция" },
    ReasonOption { code: "broken_archive", label: "Некорректный или битый архив установщика" },
    ReasonOption { code: "compatibility", label: "Не подтверждена совместимость с указанными версиями OpenCart" },
    ReasonOption { code: "license_violation", label: "Нарушение правил площадки или авторских прав" },
    ReasonOption { code: "security_issue", label: "Подозрительный или небезопасный код в релизе" },
    ReasonOption { code: "price_anomaly", label: "Некорректная цена или несоответствие тарифу" },
    ReasonOption { code: "author_request", label: "Снято по запросу автора" },
    ReasonOption { code: "other", label: "Другая причина (указать в комментарии)" },
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ModerationAction {
    Approve,
    RequestChanges,
    Reject,
    SuspendSoft,
    SuspendHard,
    Restore,
}

impl ModerationAction {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "approve" => Some(Self::Approve),
            "request_changes" => Some(Self::RequestChanges),
            "reject" => Some(Self::Reject),
            "suspend_soft" => Some(Self::SuspendSoft),
            "suspend_hard" => Some(Self::SuspendHard),
            "restore" => Some(Self::Restore),
            _ => None,
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::Approve => "approve",
            Self::RequestChanges => "request_changes",
            Self::Reject => "reject",
            Self::SuspendSoft => "suspend_soft",
            Self::SuspendHard => "suspend_hard",
            Self::Restore => "restore",
        }
    }

    pub fn requires_reason(self) -> bool {
        matches!(
            self,
            Self::RequestChanges | Self::Reject | Self::SuspendSoft | Self::SuspendHard
        )
    }

    pub fn target_state(self) -> (&'static str, bool, bool, bool) {
        // (status, public_archive, keep_buyer_downloads, is_suspended)
        match self {
            Self::Approve | Self::Restore => ("published", false, true, false),
            Self::RequestChanges => ("draft", false, true, false),
            Self::Reject => ("rejected", false, true, false),
            Self::SuspendSoft => ("archived", true, true, true),
            Self::SuspendHard => ("archived", false, false, true),
        }
    }
}

pub fn normalize_view(raw: &str) -> &'static str {
    match raw.trim() {
        "pending" => "pending",
        "security" => "security",
        "anomalies" => "anomalies",
        "published" => "published",
        "featured" => "featured",
        "archived" => "archived",
        "rejected" => "rejected",
        "mine" => "mine",
        _ => "all",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlaPolicy {
    pub target_hours: i64,
    pub warn_hours: i64,
    pub auto_quarantine_critical: bool,
}

impl Default for SlaPolicy {
    fn default() -> Self {
        Self {
            target_hours: 24,
            warn_hours: 16,
            auto_quarantine_critical: true,
        }
    }
}

impl SlaPolicy {
    pub fn clamped(target_hours: i64, warn_hours: i64, auto_quarantine_critical: bool) -> Self {
        let target = target_hours.clamp(1, 168);
        let warn = warn_hours.clamp(1, target);
        Self {
            target_hours: target,
            warn_hours: warn,
            auto_quarantine_critical,
        }
    }
}

pub fn format_wait_duration(seconds: i64) -> String {
    let secs = seconds.max(0);
    let mins = secs / 60;
    if mins < 60 {
        return format!("{} мин", mins.max(1));
    }
    let hours = mins / 60;
    let rem_mins = mins % 60;
    if hours < 48 {
        if rem_mins == 0 {
            format!("{hours} ч")
        } else {
            format!("{hours} ч {rem_mins} м")
        }
    } else {
        let days = hours / 24;
        let rem_hours = hours % 24;
        if rem_hours == 0 {
            format!("{days} д")
        } else {
            format!("{days} д {rem_hours} ч")
        }
    }
}

pub fn compute_sla_badge(
    status: &str,
    wait_seconds: Option<i64>,
    policy: SlaPolicy,
) -> (String, &'static str) {
    if status != "pending_review" {
        return (String::new(), "");
    }
    let secs = wait_seconds.unwrap_or(0).max(0);
    let dur = format_wait_duration(secs);
    if secs >= policy.target_hours.saturating_mul(3600) {
        (format!("SLA просрочен · {dur}"), "danger")
    } else if secs >= policy.warn_hours.saturating_mul(3600) {
        (format!("Риск SLA · {dur}"), "warn")
    } else {
        (format!("В SLA · {dur}"), "ok")
    }
}

fn package_format_label(code: &str) -> &'static str {
    match code {
        "oc4_extension" => "OC 4.x",
        "ocmod_archive" => "OCMOD",
        "php_archive" => "PHP",
        _ => "Архив",
    }
}

fn finding_severity_meta(sev: &str) -> (&'static str, &'static str) {
    match sev {
        "critical" => ("Критично", "danger"),
        "warning" => ("Внимание", "warn"),
        _ => ("Инфо", "muted"),
    }
}

pub fn parse_scan_findings(value: &Value) -> Vec<ScanFindingView> {
    let Some(arr) = value.as_array() else {
        return Vec::new();
    };
    arr.iter()
        .take(50)
        .filter_map(|item| {
            let sev = item.get("severity").and_then(Value::as_str).unwrap_or("info");
            let (severity_label, severity_tone) = finding_severity_meta(sev);
            let title = item.get("title").and_then(Value::as_str)?.to_owned();
            let code = item
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let file = item
                .get("file")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let line_label = item
                .get("line")
                .and_then(Value::as_u64)
                .map(|n| format!(":{n}"))
                .unwrap_or_default();
            let detail = item
                .get("detail")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let snippet = item
                .get("snippet")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            Some(ScanFindingView {
                severity: sev.to_owned(),
                severity_label,
                severity_tone,
                code,
                file,
                line_label,
                title,
                detail,
                snippet,
            })
        })
        .collect()
}

fn parse_ocmod_summary(value: &Value) -> (String, Vec<String>) {
    let name = value
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_owned();
    let version = value
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let author = value
        .get("author")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let mut header = name;
    if !version.is_empty() {
        if !header.is_empty() {
            header.push(' ');
        }
        header.push('v');
        header.push_str(version);
    }
    if !author.is_empty() {
        if !header.is_empty() {
            header.push_str(" · ");
        }
        header.push_str(author);
    }
    let targets = value
        .get("target_files")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .take(40)
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();
    (header, targets)
}

async fn load_sla_policy(state: &AppState) -> SlaPolicy {
    let row: Option<(Option<i64>, Option<i64>, Option<bool>)> = sqlx::query_as(
        "SELECT (value->>'target_hours')::bigint,
                (value->>'warn_hours')::bigint,
                (value->>'auto_quarantine_critical')::boolean
         FROM site_settings
         WHERE key = 'module_moderation_sla'",
    )
    .fetch_optional(&state.db)
    .await
    .ok()
    .flatten();
    match row {
        Some((t, w, aq)) => SlaPolicy::clamped(t.unwrap_or(24), w.unwrap_or(16), aq.unwrap_or(true)),
        None => SlaPolicy::default(),
    }
}

async fn load_sla_overview(state: &AppState, policy: SlaPolicy) -> Result<SlaOverview, AppError> {
    let target_secs = policy.target_hours.saturating_mul(3600);
    let warn_secs = policy.warn_hours.saturating_mul(3600);
    let stats: (i64, i64, i64, Option<f64>, i64, i64) = sqlx::query_as(
        "SELECT
            (SELECT count(*)::bigint FROM modules WHERE status = 'pending_review'),
            (SELECT count(*)::bigint FROM modules
             WHERE status = 'pending_review'
               AND extract(epoch FROM (now() - coalesce(sla_submitted_at, updated_at))) >= $1),
            (SELECT count(*)::bigint FROM modules
             WHERE status = 'pending_review'
               AND extract(epoch FROM (now() - coalesce(sla_submitted_at, updated_at))) >= $2
               AND extract(epoch FROM (now() - coalesce(sla_submitted_at, updated_at))) < $1),
            (SELECT avg(greatest(0, extract(epoch FROM (now() - coalesce(sla_submitted_at, updated_at)))))::float8
             FROM modules WHERE status = 'pending_review'),
            (SELECT count(*)::bigint FROM module_releases WHERE security_scan_status = 'pending'),
            (SELECT count(*)::bigint FROM module_releases WHERE security_scan_status IN ('warning', 'blocked'))",
    )
    .bind(target_secs)
    .bind(warn_secs)
    .fetch_one(&state.db)
    .await?;

    let avg_wait_label = match stats.3 {
        Some(avg) if stats.0 > 0 => format_wait_duration(avg.round() as i64),
        _ => "—".into(),
    };

    Ok(SlaOverview {
        target_hours: policy.target_hours,
        warn_hours: policy.warn_hours,
        auto_quarantine_critical: policy.auto_quarantine_critical,
        pending_count: stats.0,
        breached_count: stats.1,
        at_risk_count: stats.2,
        avg_wait_label,
        scan_pending_count: stats.4,
        scan_alert_count: stats.5,
    })
}

pub fn normalize_trust_tier(raw: &str) -> Option<&'static str> {
    match raw.trim() {
        "standard" => Some("standard"),
        "trusted" => Some("trusted"),
        "probation" => Some("probation"),
        "suspended" => Some("suspended"),
        _ => None,
    }
}

pub fn normalize_release_status(raw: &str) -> Option<&'static str> {
    match raw.trim() {
        "approved" => Some("approved"),
        "quarantined" => Some("quarantined"),
        "revoked" => Some("revoked"),
        _ => None,
    }
}

pub fn parse_commission_bps(raw: &str) -> Result<Option<i16>, AppError> {
    let trimmed = raw.trim().replace(',', ".");
    if trimmed.is_empty() {
        return Ok(None);
    }
    let bad = || {
        AppError::BadRequest(
            "Укажите комиссию от 0 до 50% (до двух знаков после запятой) или оставьте поле пустым для ставки по умолчанию."
                .into(),
        )
    };
    let (whole, frac) = trimmed.split_once('.').unwrap_or((&trimmed, ""));
    if whole.is_empty()
        || whole.len() > 2
        || frac.len() > 2
        || !whole.bytes().chain(frac.bytes()).all(|b| b.is_ascii_digit())
    {
        return Err(bad());
    }
    let whole_n: i32 = whole.parse().map_err(|_| bad())?;
    let frac_n: i32 = if frac.is_empty() {
        0
    } else if frac.len() == 1 {
        frac.parse::<i32>().map_err(|_| bad())? * 10
    } else {
        frac.parse::<i32>().map_err(|_| bad())?
    };
    let bps = whole_n * 100 + frac_n;
    if !(0..=5000).contains(&bps) {
        return Err(bad());
    }
    Ok(Some(bps as i16))
}

fn format_bps_pct(bps: i16) -> String {
    if bps % 100 == 0 {
        format!("{}%", bps / 100)
    } else if bps % 10 == 0 {
        format!("{:.1}%", f64::from(bps) / 100.0)
    } else {
        format!("{:.2}%", f64::from(bps) / 100.0)
    }
}

fn format_bps_input(bps: i16) -> String {
    if bps % 100 == 0 {
        format!("{}", bps / 100)
    } else if bps % 10 == 0 {
        format!("{:.1}", f64::from(bps) / 100.0)
    } else {
        format!("{:.2}", f64::from(bps) / 100.0)
    }
}

pub fn detect_anomaly_flags(
    status: &str,
    sales_30d: i64,
    refunds_30d: i64,
    price_kopecks: i64,
    previous_price_kopecks: Option<i64>,
    price_changed_recent: bool,
    quarantined_releases: i64,
    author_trust: &str,
) -> Vec<&'static str> {
    let mut flags = Vec::new();
    let total_orders = sales_30d.saturating_add(refunds_30d);
    if refunds_30d >= 2 && total_orders > 0 && refunds_30d.saturating_mul(100) >= total_orders.saturating_mul(15) {
        flags.push("Высокие возвраты");
    }
    if price_changed_recent
        && let Some(prev) = previous_price_kopecks
        && prev > 0
        && (price_kopecks >= prev.saturating_mul(2) || price_kopecks.saturating_mul(10) <= prev.saturating_mul(3))
    {
        flags.push("Резкая смена цены");
    }
    if quarantined_releases > 0 {
        flags.push("Релиз на карантине");
    }
    if status == "published" && matches!(author_trust, "probation" | "suspended") {
        flags.push("Автор на проверке");
    }
    flags
}

fn release_status_meta(code: &str) -> (&'static str, &'static str) {
    match code {
        "approved" => ("Одобрен", "ok"),
        "quarantined" => ("На карантине", "warn"),
        "revoked" => ("Отозван", "danger"),
        _ => ("Неизвестно", "muted"),
    }
}

fn scan_status_meta(code: &str) -> (&'static str, &'static str) {
    match code {
        "clean" => ("Проверен", "ok"),
        "warning" => ("Предупреждение", "warn"),
        "blocked" => ("Заблокирован", "danger"),
        _ => ("Ожидает сканирования", "muted"),
    }
}

#[derive(Debug, Default)]
pub struct BulkCommand {
    pub ids: Vec<Uuid>,
    pub action: String,
    pub reason_text: String,
    pub category_id: Option<Uuid>,
    pub return_to: String,
}

pub fn parse_bulk_form(body: &str) -> Result<BulkCommand, AppError> {
    let mut cmd = BulkCommand::default();
    let mut seen = std::collections::HashSet::new();
    for (k, v) in url::form_urlencoded::parse(body.as_bytes()) {
        match k.as_ref() {
            "ids" => {
                let raw = v.trim();
                if raw.is_empty() {
                    continue;
                }
                let id = Uuid::parse_str(raw)
                    .map_err(|_| AppError::BadRequest("Некорректный идентификатор модуля.".into()))?;
                if seen.insert(id) {
                    cmd.ids.push(id);
                }
            }
            "action" => cmd.action = v.trim().to_owned(),
            "reason_text" => cmd.reason_text = v.trim().to_owned(),
            "category_id" => {
                let raw = v.trim();
                if !raw.is_empty() {
                    cmd.category_id = Some(
                        Uuid::parse_str(raw)
                            .map_err(|_| AppError::BadRequest("Некорректный раздел каталога.".into()))?,
                    );
                }
            }
            "return_to" => cmd.return_to = v.trim().to_owned(),
            _ => {}
        }
    }
    if cmd.ids.is_empty() {
        return Err(AppError::BadRequest(
            "Выберите хотя бы один модуль для массового действия.".into(),
        ));
    }
    if cmd.ids.len() > 50 {
        return Err(AppError::BadRequest(
            "За один раз можно обработать не более 50 модулей.".into(),
        ));
    }
    if cmd.reason_text.chars().count() > 500 {
        return Err(AppError::BadRequest(
            "Причина для массового действия не должна превышать 500 символов.".into(),
        ));
    }
    Ok(cmd)
}

pub fn normalize_pricing(raw: &str) -> &'static str {
    match raw.trim() {
        "paid" => "paid",
        "free" => "free",
        _ => "all",
    }
}

pub fn normalize_tab(raw: &str) -> &'static str {
    match raw.trim() {
        "content" => "content",
        "releases" => "releases",
        "finance" => "finance",
        "reviews" => "reviews",
        "audit" => "audit",
        _ => "overview",
    }
}

pub fn normalize_badge(raw: &str) -> Option<&'static str> {
    match raw.trim() {
        "" => Some(""),
        "verified" => Some("verified"),
        "editors_choice" => Some("editors_choice"),
        "partner" => Some("partner"),
        _ => None,
    }
}

pub fn normalize_reason_code(raw: &str) -> &'static str {
    REASONS
        .iter()
        .find(|r| r.code == raw.trim())
        .map_or("", |r| r.code)
}

pub fn reason_label(code: &str) -> &'static str {
    REASONS
        .iter()
        .find(|r| r.code == code)
        .map_or("", |r| r.label)
}

pub fn badge_label(code: &str) -> &'static str {
    match code {
        "verified" => "Проверено",
        "editors_choice" => "Выбор редакции",
        "partner" => "Партнёр",
        _ => "",
    }
}

pub fn status_meta(status: &str, public_archive: bool, keep_buyer_downloads: bool) -> (String, &'static str) {
    match status {
        "published" => ("Опубликован".into(), "ok"),
        "pending_review" => ("На модерации".into(), "warn"),
        "draft" => ("Черновик".into(), "muted"),
        "rejected" => ("Отклонён".into(), "danger"),
        "archived" if public_archive && keep_buyer_downloads => {
            ("Снят (доступ покупателям)".into(), "warn")
        }
        "archived" if !keep_buyer_downloads => ("Заблокирован".into(), "danger"),
        _ => ("В архиве".into(), "muted"),
    }
}

pub fn action_label(action: &str) -> &'static str {
    match action {
        "approve" => "Опубликован",
        "request_changes" => "Возвращён на доработку",
        "reject" => "Отклонён",
        "suspend_soft" => "Снят с продаж (скачивание открыто)",
        "suspend_hard" => "Жёсткая блокировка",
        "restore" => "Восстановлен на витрине",
        "merchandising" => "Обновлена витрина / категория",
        "edit_content" => "Правка карточки администратором",
        "edit_gallery" => "Правка галереи администратором",
        "edit_pricing_rules" => "Правка скидок администратором",
        "upload_release" => "Загружен архив релиза администратором",
        "commission_change" => "Изменена комиссия",
        "transfer_owner" => "Перенос владельца модуля",
        "rollback_release" => "Откат активной версии релиза",
        "quarantine_release" => "Релиз помещён в карантин",
        "approve_release" => "Релиз одобрен к выдаче",
        "revoke_release" => "Релиз отозван",
        "trust_tier_change" => "Изменён уровень доверия автора",
        "bulk_moderate" => "Массовое действие модератора",
        "delete_review" => "Удалён отзыв модератором",
        "scan_result" => "Результат сканера ZIP/OCMOD",
        "sla_settings" => "Изменены настройки SLA и сканера",
        _ => "Изменение",
    }
}

fn legal_label(code: Option<&str>) -> &'static str {
    match code {
        Some("ooo") => "ООО",
        Some("ip") => "ИП",
        Some("self_employed_npd" | "self_employed") => "Самозанятый",
        _ => "Автор",
    }
}

fn seller_status_label(code: &str) -> &'static str {
    match code {
        "approved" => "Подтверждён",
        "pending" => "Заявка на проверке",
        "suspended" => "Приостановлен",
        "rejected" => "Отклонён",
        _ => "Без статуса",
    }
}

fn trust_label(code: &str) -> &'static str {
    match code {
        "trusted" => "Доверенный",
        "probation" => "Усиленная проверка",
        "suspended" => "Ограничен",
        _ => "Стандарт",
    }
}

fn format_bytes(bytes: i64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.2} МБ", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.1} КБ", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} Б")
    }
}

fn strip_html_excerpt(html: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    let mut last_space = true;
    for ch in html.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                if !last_space {
                    out.push(' ');
                    last_space = true;
                }
            }
            _ if !in_tag => {
                let ws = ch.is_whitespace();
                if ws {
                    if !last_space {
                        out.push(' ');
                        last_space = true;
                    }
                } else {
                    out.push(ch);
                    last_space = false;
                    if out.chars().count() >= max_chars {
                        out.push('…');
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out.trim().to_owned()
}

fn summarize_diff(before: &Value, after: &Value) -> String {
    let (Some(b), Some(a)) = (before.as_object(), after.as_object()) else {
        return String::new();
    };
    let mut parts = Vec::new();
    for (k, new_val) in a {
        let old_val = b.get(k);
        if old_val != Some(new_val) {
            let old_s = old_val.map_or_else(|| "—".into(), format_json_scalar);
            let new_s = format_json_scalar(new_val);
            parts.push(format!("{k}: {old_s} → {new_s}"));
        }
    }
    parts.join(" · ")
}

fn format_json_scalar(v: &Value) -> String {
    match v {
        Value::Null => "—".into(),
        Value::Bool(b) => if *b { "да" } else { "нет" }.into(),
        Value::String(s) => if s.is_empty() { "—".into() } else { s.clone() },
        other => other.to_string(),
    }
}

pub async fn has_permission(state: &AppState, actor: &AdminSession, perm: &str) -> Result<bool, AppError> {
    if actor.user_id == OWNER {
        return Ok(true);
    }
    Ok(sqlx::query_scalar(
        "SELECT coalesce(
            (SELECT allowed FROM user_permission_overrides WHERE user_id = u.id AND permission_code = $2),
            EXISTS(SELECT 1 FROM role_permissions WHERE role_code = u.role_code AND permission_code = $2)
         ) FROM users u WHERE u.id = $1",
    )
    .bind(actor.user_id)
    .bind(perm)
    .fetch_optional(&state.db)
    .await?
    .unwrap_or(false))
}

async fn require_permission(state: &AppState, actor: &AdminSession, perm: &str) -> Result<(), AppError> {
    if has_permission(state, actor, perm).await? {
        Ok(())
    } else {
        Err(AppError::Forbidden)
    }
}

pub async fn record_audit(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    module_id: Uuid,
    actor_id: Uuid,
    action: &str,
    reason_code: &str,
    reason_text: &str,
    before_state: Value,
    after_state: Value,
    notify_author: bool,
) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO admin_module_audit_log
            (module_id, actor_id, action, reason_code, reason_text, before_state, after_state, notify_author, mail_due)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, CASE WHEN $8 THEN now() ELSE NULL END)",
    )
    .bind(module_id)
    .bind(actor_id)
    .bind(action)
    .bind(reason_code)
    .bind(reason_text)
    .bind(before_state)
    .bind(after_state)
    .bind(notify_author)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

fn invalidate_public_caches(state: &AppState) {
    state.cache.bump_catalog();
    state.cache.bump_layout();
    state.presentation.layout.invalidate();
    state.presentation.advisor.invalidate();
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct HubQuery {
    pub view: String,
    pub q: String,
    pub category: String,
    pub pricing: String,
    pub page: u32,
    pub notice: String,
}

#[derive(sqlx::FromRow)]
struct QueueDbRow {
    id: Uuid,
    slug: String,
    title: String,
    cover_url: String,
    seller_id: Uuid,
    author_name: String,
    author_username: String,
    author_legal: Option<String>,
    author_trust: String,
    category_name: String,
    status: String,
    public_archive: bool,
    keep_buyer_downloads: bool,
    is_featured: bool,
    featured_rank: i32,
    admin_badge: String,
    is_free: bool,
    price_kopecks: i64,
    previous_price_kopecks: Option<i64>,
    price_changed_recent: bool,
    custom_commission_bps: Option<i16>,
    sales_30d: i64,
    refunds_30d: i64,
    rating: f64,
    reviews_count: i32,
    current_version: String,
    releases_count: i64,
    quarantined_releases: i64,
    worst_scan_status: String,
    sla_wait_seconds: Option<i64>,
    updated_at: String,
    moderation_note: String,
}

fn build_hub_url(view: &str, q: &str, category: &str, pricing: &str, page: u32) -> String {
    let mut ser = url::form_urlencoded::Serializer::new(String::new());
    if view != "all" {
        ser.append_pair("view", view);
    }
    if !q.is_empty() {
        ser.append_pair("q", q);
    }
    if !category.is_empty() {
        ser.append_pair("category", category);
    }
    if pricing != "all" {
        ser.append_pair("pricing", pricing);
    }
    if page > 1 {
        ser.append_pair("page", &page.to_string());
    }
    let qs = ser.finish();
    if qs.is_empty() {
        "/admin/modules".into()
    } else {
        format!("/admin/modules?{qs}")
    }
}

pub async fn hub(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Query(query): Query<HubQuery>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let can_read = has_permission(&state, &actor, "modules.read").await?
        || has_permission(&state, &actor, "modules.moderate").await?;
    if !can_read {
        return Err(AppError::Forbidden);
    }
    let can_moderate = has_permission(&state, &actor, "modules.moderate").await?;
    let can_edit_any = has_permission(&state, &actor, "modules.edit_any").await?;

    let view = normalize_view(&query.view);
    let pricing = normalize_pricing(&query.pricing);
    let q: String = query.q.trim().chars().take(80).collect();
    let category_uuid = Uuid::parse_str(query.category.trim()).ok();
    let category_str = category_uuid.map(|u| u.to_string()).unwrap_or_default();
    let page = query.page.clamp(1, 5000);
    let offset = i64::from(page - 1) * 30;

    let sla_policy = load_sla_policy(&state).await;
    let sla_target_secs = sla_policy.target_hours.saturating_mul(3600);
    let security_sql = format!(
        "(EXISTS (SELECT 1 FROM module_releases r WHERE r.module_id = m.id AND r.security_scan_status IN ('warning', 'blocked'))
          OR (m.status = 'pending_review' AND extract(epoch FROM (now() - coalesce(m.sla_submitted_at, m.updated_at))) >= {sla_target_secs}))"
    );
    let anomaly_sql = "(
        EXISTS (SELECT 1 FROM module_releases r WHERE r.module_id = m.id AND r.release_status = 'quarantined')
        OR (m.status = 'published' AND u.seller_trust_tier IN ('probation', 'suspended'))
        OR (m.previous_price_kopecks IS NOT NULL AND m.previous_price_kopecks > 0
            AND m.price_changed_at >= now() - interval '14 days'
            AND (m.price_kopecks >= m.previous_price_kopecks * 2 OR m.price_kopecks * 10 <= m.previous_price_kopecks * 3))
        OR (
            (SELECT count(DISTINCT o.id)
             FROM order_items oi
             JOIN orders o ON o.id = oi.order_id
             LEFT JOIN cloudpayments_orders cp ON cp.order_id = o.id
             LEFT JOIN business_orders bo ON bo.order_id = o.id
             WHERE oi.module_id = m.id AND o.status = 'refunded'
               AND o.paid_at >= now() - interval '30 days'
               AND NOT coalesce(cp.is_test OR cp.smoke, bo.is_test, false)) >= 2
        )
    )";

    let counts_sql = format!(
        "SELECT
            count(*)::bigint,
            count(*) FILTER (WHERE m.status = 'pending_review')::bigint,
            count(*) FILTER (WHERE {security_sql})::bigint,
            count(*) FILTER (WHERE {anomaly_sql})::bigint,
            count(*) FILTER (WHERE m.status = 'published')::bigint,
            count(*) FILTER (WHERE m.is_featured AND m.status = 'published')::bigint,
            count(*) FILTER (WHERE m.status = 'archived')::bigint,
            count(*) FILTER (WHERE m.status IN ('rejected', 'draft') AND m.moderation_note <> '')::bigint,
            count(*) FILTER (WHERE m.seller_id = $1)::bigint
         FROM modules m
         JOIN users u ON u.id = m.seller_id"
    );
    let counts: (i64, i64, i64, i64, i64, i64, i64, i64, i64) =
        sqlx::query_as(sqlx::AssertSqlSafe(counts_sql))
            .bind(actor.user_id)
            .fetch_one(&state.db)
            .await?;

    let filtered_sql = format!(
        "SELECT count(*)::bigint
         FROM modules m
         JOIN users u ON u.id = m.seller_id
         WHERE (
            $1 = 'all'
            OR ($1 = 'pending' AND m.status = 'pending_review')
            OR ($1 = 'security' AND {security_sql})
            OR ($1 = 'anomalies' AND {anomaly_sql})
            OR ($1 = 'published' AND m.status = 'published')
            OR ($1 = 'featured' AND m.is_featured AND m.status = 'published')
            OR ($1 = 'archived' AND m.status = 'archived')
            OR ($1 = 'rejected' AND m.status IN ('rejected', 'draft') AND m.moderation_note <> '')
            OR ($1 = 'mine' AND m.seller_id = $2)
         )
         AND ($3 = '' OR strpos(lower(m.title), lower($3)) > 0
             OR strpos(lower(m.slug), lower($3)) > 0
             OR strpos(lower(u.display_name), lower($3)) > 0
             OR strpos(lower(u.username), lower($3)) > 0
             OR strpos(lower(coalesce(u.seller_inn, '')), lower($3)) > 0)
         AND ($4::uuid IS NULL OR m.category_id = $4)
         AND ($5 = 'all' OR ($5 = 'free' AND m.is_free) OR ($5 = 'paid' AND NOT m.is_free))"
    );
    let total_filtered: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(filtered_sql))
        .bind(view)
        .bind(actor.user_id)
        .bind(&q)
        .bind(category_uuid)
        .bind(pricing)
        .fetch_one(&state.db)
        .await?;

    let rows_sql = format!(
        "SELECT
            m.id, m.slug, m.title, coalesce(m.cover_url, '') AS cover_url,
            m.seller_id, u.display_name AS author_name, u.username AS author_username,
            u.seller_legal_type AS author_legal, u.seller_trust_tier AS author_trust,
            c.name_ru AS category_name, m.status, m.public_archive, m.keep_buyer_downloads,
            m.is_featured, m.featured_rank, m.admin_badge, m.is_free, m.price_kopecks,
            m.previous_price_kopecks,
            coalesce(m.price_changed_at >= now() - interval '14 days', false) AS price_changed_recent,
            m.custom_commission_bps,
            coalesce((
                SELECT sum(oi.qty)::bigint
                FROM order_items oi
                JOIN orders o ON o.id = oi.order_id
                LEFT JOIN cloudpayments_orders cp ON cp.order_id = o.id
                LEFT JOIN business_orders bo ON bo.order_id = o.id
                WHERE oi.module_id = m.id AND o.status = 'paid' AND o.provider <> 'free'
                  AND o.paid_at >= now() - interval '30 days'
                  AND NOT coalesce(cp.is_test OR cp.smoke, bo.is_test, false)
            ), 0)::bigint AS sales_30d,
            coalesce((
                SELECT count(DISTINCT o.id)::bigint
                FROM order_items oi
                JOIN orders o ON o.id = oi.order_id
                LEFT JOIN cloudpayments_orders cp ON cp.order_id = o.id
                LEFT JOIN business_orders bo ON bo.order_id = o.id
                WHERE oi.module_id = m.id AND o.status = 'refunded'
                  AND o.paid_at >= now() - interval '30 days'
                  AND NOT coalesce(cp.is_test OR cp.smoke, bo.is_test, false)
            ), 0)::bigint AS refunds_30d,
            m.rating_avg::float8 AS rating, m.reviews_count, m.current_version,
            (SELECT count(*)::bigint FROM module_releases r WHERE r.module_id = m.id) AS releases_count,
            (SELECT count(*)::bigint FROM module_releases r WHERE r.module_id = m.id AND r.release_status = 'quarantined') AS quarantined_releases,
            coalesce((
                SELECT r.security_scan_status
                FROM module_releases r
                WHERE r.module_id = m.id
                ORDER BY CASE r.security_scan_status
                    WHEN 'blocked' THEN 0
                    WHEN 'warning' THEN 1
                    WHEN 'pending' THEN 2
                    ELSE 3
                END, r.created_at DESC
                LIMIT 1
            ), '') AS worst_scan_status,
            CASE WHEN m.status = 'pending_review'
                 THEN greatest(0, extract(epoch FROM (now() - coalesce(m.sla_submitted_at, m.updated_at))))::bigint
                 ELSE NULL END AS sla_wait_seconds,
            to_char(m.updated_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI') AS updated_at,
            m.moderation_note
         FROM modules m
         JOIN users u ON u.id = m.seller_id
         JOIN categories c ON c.id = m.category_id
         WHERE (
            $1 = 'all'
            OR ($1 = 'pending' AND m.status = 'pending_review')
            OR ($1 = 'security' AND {security_sql})
            OR ($1 = 'anomalies' AND {anomaly_sql})
            OR ($1 = 'published' AND m.status = 'published')
            OR ($1 = 'featured' AND m.is_featured AND m.status = 'published')
            OR ($1 = 'archived' AND m.status = 'archived')
            OR ($1 = 'rejected' AND m.status IN ('rejected', 'draft') AND m.moderation_note <> '')
            OR ($1 = 'mine' AND m.seller_id = $2)
         )
         AND ($3 = '' OR strpos(lower(m.title), lower($3)) > 0
             OR strpos(lower(m.slug), lower($3)) > 0
             OR strpos(lower(u.display_name), lower($3)) > 0
             OR strpos(lower(u.username), lower($3)) > 0
             OR strpos(lower(coalesce(u.seller_inn, '')), lower($3)) > 0)
         AND ($4::uuid IS NULL OR m.category_id = $4)
         AND ($5 = 'all' OR ($5 = 'free' AND m.is_free) OR ($5 = 'paid' AND NOT m.is_free))
         ORDER BY
            CASE WHEN $1 IN ('pending', 'security') AND m.status = 'pending_review' THEN 0
                 WHEN m.status = 'pending_review' THEN 0
                 ELSE 1 END,
            CASE WHEN $1 IN ('pending', 'security') AND m.status = 'pending_review'
                 THEN coalesce(m.sla_submitted_at, m.updated_at)
                 ELSE NULL END ASC NULLS LAST,
            m.featured_rank DESC,
            m.updated_at DESC,
            m.id DESC
         LIMIT 31 OFFSET $6"
    );
    let mut db_rows: Vec<QueueDbRow> = sqlx::query_as(sqlx::AssertSqlSafe(rows_sql))
    .bind(view)
    .bind(actor.user_id)
    .bind(&q)
    .bind(category_uuid)
    .bind(pricing)
    .bind(offset)
    .fetch_all(&state.db)
    .await?;

    let has_more = db_rows.len() > 30;
    db_rows.truncate(30);

    let tabs = vec![
        QueueTab {
            code: "all",
            label: "Все",
            count: counts.0,
            href: build_hub_url("all", &q, &category_str, pricing, 1),
            active: view == "all",
            urgent: false,
        },
        QueueTab {
            code: "pending",
            label: "На модерации",
            count: counts.1,
            href: build_hub_url("pending", &q, &category_str, pricing, 1),
            active: view == "pending",
            urgent: counts.1 > 0,
        },
        QueueTab {
            code: "security",
            label: "Сканер и SLA",
            count: counts.2,
            href: build_hub_url("security", &q, &category_str, pricing, 1),
            active: view == "security",
            urgent: counts.2 > 0,
        },
        QueueTab {
            code: "anomalies",
            label: "Аномалии и риски",
            count: counts.3,
            href: build_hub_url("anomalies", &q, &category_str, pricing, 1),
            active: view == "anomalies",
            urgent: counts.3 > 0,
        },
        QueueTab {
            code: "published",
            label: "Опубликованы",
            count: counts.4,
            href: build_hub_url("published", &q, &category_str, pricing, 1),
            active: view == "published",
            urgent: false,
        },
        QueueTab {
            code: "featured",
            label: "Рекомендуемые",
            count: counts.5,
            href: build_hub_url("featured", &q, &category_str, pricing, 1),
            active: view == "featured",
            urgent: false,
        },
        QueueTab {
            code: "archived",
            label: "Снятые / Архив",
            count: counts.6,
            href: build_hub_url("archived", &q, &category_str, pricing, 1),
            active: view == "archived",
            urgent: false,
        },
        QueueTab {
            code: "rejected",
            label: "На доработке / Отклонены",
            count: counts.7,
            href: build_hub_url("rejected", &q, &category_str, pricing, 1),
            active: view == "rejected",
            urgent: false,
        },
        QueueTab {
            code: "mine",
            label: "Модули площадки",
            count: counts.8,
            href: build_hub_url("mine", &q, &category_str, pricing, 1),
            active: view == "mine",
            urgent: false,
        },
    ];

    let rows: Vec<ModuleQueueRow> = db_rows
        .into_iter()
        .map(|r| {
            let (status_label, status_tone) =
                status_meta(&r.status, r.public_archive, r.keep_buyer_downloads);
            let (sla_badge_label, sla_badge_tone) =
                compute_sla_badge(&r.status, r.sla_wait_seconds, sla_policy);
            let (scan_status_label, scan_status_tone) = if r.worst_scan_status.is_empty() {
                ("", "muted")
            } else {
                scan_status_meta(&r.worst_scan_status)
            };
            let has_custom_commission = r.custom_commission_bps.is_some();
            let commission_pct = format_bps_pct(r.custom_commission_bps.unwrap_or(1500));
            let anomaly_flags = detect_anomaly_flags(
                &r.status,
                r.sales_30d,
                r.refunds_30d,
                r.price_kopecks,
                r.previous_price_kopecks,
                r.price_changed_recent,
                r.quarantined_releases,
                &r.author_trust,
            );
            ModuleQueueRow {
                id: r.id.to_string(),
                slug: r.slug,
                title: r.title,
                cover_url: r.cover_url,
                author_name: r.author_name,
                author_username: r.author_username,
                author_legal: legal_label(r.author_legal.as_deref()).into(),
                author_trust: trust_label(&r.author_trust).into(),
                category_name: r.category_name,
                status_code: r.status,
                status_label,
                status_tone,
                sla_badge_label,
                sla_badge_tone,
                scan_status_label,
                scan_status_tone,
                is_featured: r.is_featured,
                featured_rank: r.featured_rank,
                admin_badge_label: badge_label(&r.admin_badge),
                keep_buyer_downloads: r.keep_buyer_downloads,
                is_free: r.is_free,
                price: Kopecks(r.price_kopecks),
                commission_pct,
                has_custom_commission,
                sales_30d: r.sales_30d,
                refunds_30d: r.refunds_30d,
                rating: if r.reviews_count > 0 {
                    format!("{:.1}", r.rating)
                } else {
                    "—".into()
                },
                reviews_count: r.reviews_count,
                current_version: r.current_version,
                releases_count: r.releases_count,
                quarantined_releases: r.quarantined_releases,
                anomaly_flags,
                updated_at: r.updated_at,
                moderation_note: r.moderation_note,
                is_own: r.seller_id == actor.user_id,
            }
        })
        .collect();

    let previous = (page > 1).then(|| build_hub_url(view, &q, &category_str, pricing, page - 1));
    let next = has_more.then(|| build_hub_url(view, &q, &category_str, pricing, page + 1));

    let categories: Vec<(String, String)> = sqlx::query_as(
        "SELECT id::text, name_ru FROM categories WHERE published ORDER BY sort_order, name_ru",
    )
    .fetch_all(&state.db)
    .await?;

    let results = HubResults {
        tabs,
        rows,
        categories: categories.clone(),
        total_filtered,
        view: view.into(),
        q,
        category: category_str,
        pricing: pricing.into(),
        page,
        previous,
        next,
        can_moderate,
        can_edit_any,
    };

    if headers.get("hx-request").is_some_and(|v| v == "true")
        && !headers
            .get("hx-history-restore-request")
            .is_some_and(|v| v == "true")
    {
        return Ok(session::no_store(HtmlTemplate(results)));
    }

    let notice = match query.notice.as_str() {
        "approved" => "Модуль опубликован на витрине, кэш обновлён.",
        "request_changes" => "Модуль возвращён автору на доработку.",
        "rejected" => "Модуль отклонён, запись сохранена в журнале аудита.",
        "suspend_soft" => "Продажи остановлены; прежние покупатели сохранили доступ к скачиванию.",
        "suspend_hard" => "Модуль жёстко заблокирован (витрина и скачивания закрыты).",
        "restored" => "Модуль восстановлен на витрине.",
        "merchandising" => "Параметры витрины и категория сохранены.",
        "bulk_done" => "Массовое действие выполнено, аудит записан, кэш обновлён.",
        "sla_saved" => "Настройки SLA модерации и автокарантина сохранены.",
        "scan_batch_done" => "Очередь ZIP/OCMOD-архивов просканирована.",
        _ => "",
    }
    .into();

    let sla = load_sla_overview(&state, sla_policy).await?;
    Ok(session::no_store(HtmlTemplate(HubPage {
        results,
        sla,
        categories,
        notice,
        can_moderate,
        can_edit_any,
    })))
}

#[derive(sqlx::FromRow)]
struct ReleaseDbRow {
    release_id: Uuid,
    file_id: Uuid,
    version: String,
    label: String,
    filename: String,
    file_size_bytes: i64,
    sha256_hex: String,
    created_at: String,
    release_status: String,
    quarantine_reason: String,
    security_scan_status: String,
    security_scan_notes: Value,
    scan_package_format: String,
    scan_entry_count: i32,
    scan_php_count: i32,
    scan_xml_count: i32,
    scan_uncompressed_bytes: i64,
    scan_critical_count: i32,
    scan_warning_count: i32,
    scan_duration_ms: i32,
    scan_ocmod_summary: Value,
    scan_findings: Value,
    scan_scanned_at: String,
}

async fn load_releases(
    state: &AppState,
    module_id: Uuid,
    current_version: &str,
) -> Result<Vec<ReleaseFileRow>, AppError> {
    let rows: Vec<ReleaseDbRow> = sqlx::query_as(
        "SELECT
            r.id AS release_id,
            f.id AS file_id,
            r.version,
            f.label,
            f.filename,
            f.file_size_bytes,
            f.sha256_hex,
            to_char(r.created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI') AS created_at,
            r.release_status,
            r.quarantine_reason,
            r.security_scan_status,
            r.security_scan_notes,
            coalesce(s.package_format, 'unknown') AS scan_package_format,
            coalesce(s.entry_count, 0) AS scan_entry_count,
            coalesce(s.php_file_count, 0) AS scan_php_count,
            coalesce(s.xml_file_count, 0) AS scan_xml_count,
            coalesce(s.total_uncompressed_bytes, 0)::bigint AS scan_uncompressed_bytes,
            coalesce(s.critical_count, 0) AS scan_critical_count,
            coalesce(s.warning_count, 0) AS scan_warning_count,
            coalesce(s.duration_ms, 0) AS scan_duration_ms,
            coalesce(s.ocmod_summary, '{}'::jsonb) AS scan_ocmod_summary,
            coalesce(s.findings, '[]'::jsonb) AS scan_findings,
            coalesce(to_char(s.scanned_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI'), '') AS scan_scanned_at
         FROM module_release_files f
         JOIN module_releases r ON r.id = f.release_id
         LEFT JOIN LATERAL (
             SELECT package_format, entry_count, php_file_count, xml_file_count,
                    total_uncompressed_bytes, critical_count, warning_count, duration_ms,
                    ocmod_summary, findings, scanned_at
             FROM module_release_scans
             WHERE release_id = r.id
             ORDER BY scanned_at DESC
             LIMIT 1
         ) s ON true
         WHERE r.module_id = $1
         UNION ALL
         SELECT
            r.id AS release_id,
            r.id AS file_id,
            r.version,
            'Установщик' AS label,
            regexp_replace(r.storage_key, '^.*/', '') AS filename,
            r.file_size_bytes,
            r.sha256_hex,
            to_char(r.created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI') AS created_at,
            r.release_status,
            r.quarantine_reason,
            r.security_scan_status,
            r.security_scan_notes,
            coalesce(s.package_format, 'unknown') AS scan_package_format,
            coalesce(s.entry_count, 0) AS scan_entry_count,
            coalesce(s.php_file_count, 0) AS scan_php_count,
            coalesce(s.xml_file_count, 0) AS scan_xml_count,
            coalesce(s.total_uncompressed_bytes, 0)::bigint AS scan_uncompressed_bytes,
            coalesce(s.critical_count, 0) AS scan_critical_count,
            coalesce(s.warning_count, 0) AS scan_warning_count,
            coalesce(s.duration_ms, 0) AS scan_duration_ms,
            coalesce(s.ocmod_summary, '{}'::jsonb) AS scan_ocmod_summary,
            coalesce(s.findings, '[]'::jsonb) AS scan_findings,
            coalesce(to_char(s.scanned_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI'), '') AS scan_scanned_at
         FROM module_releases r
         LEFT JOIN LATERAL (
             SELECT package_format, entry_count, php_file_count, xml_file_count,
                    total_uncompressed_bytes, critical_count, warning_count, duration_ms,
                    ocmod_summary, findings, scanned_at
             FROM module_release_scans
             WHERE release_id = r.id
             ORDER BY scanned_at DESC
             LIMIT 1
         ) s ON true
         WHERE r.module_id = $1
           AND NOT EXISTS (SELECT 1 FROM module_release_files f WHERE f.release_id = r.id)
         ORDER BY version DESC, filename",
    )
    .bind(module_id)
    .fetch_all(&state.db)
    .await?;

    Ok(rows
        .into_iter()
        .map(|r| {
            let scan_findings = parse_scan_findings(&r.scan_findings);
            let scan_notes_count = if !scan_findings.is_empty() {
                scan_findings.len()
            } else {
                r.security_scan_notes.as_array().map_or(0, Vec::len)
            };
            let (scan_ocmod_name, scan_ocmod_targets) = parse_ocmod_summary(&r.scan_ocmod_summary);
            let scan_stats_label = if r.scan_scanned_at.is_empty() {
                String::new()
            } else {
                format!(
                    "{} файлов · {} PHP · {} XML · {} · {} мс",
                    r.scan_entry_count,
                    r.scan_php_count,
                    r.scan_xml_count,
                    format_bytes(r.scan_uncompressed_bytes),
                    r.scan_duration_ms
                )
            };
            let sha256_short = r.sha256_hex.chars().take(12).collect();
            let (release_status_label, release_status_tone) = release_status_meta(&r.release_status);
            let (scan_status_label, scan_status_tone) = scan_status_meta(&r.security_scan_status);
            let is_current = r.version == current_version;
            ReleaseFileRow {
                release_id: r.release_id.to_string(),
                file_id: r.file_id.to_string(),
                version: r.version,
                label: r.label,
                filename: r.filename,
                size_label: format_bytes(r.file_size_bytes),
                sha256_short,
                sha256_full: r.sha256_hex,
                created_at: r.created_at,
                release_status: r.release_status,
                release_status_label,
                release_status_tone,
                quarantine_reason: r.quarantine_reason,
                is_current,
                scan_status: r.security_scan_status,
                scan_status_label,
                scan_status_tone,
                scan_notes_count,
                scan_package_format: package_format_label(&r.scan_package_format),
                scan_stats_label,
                scan_scanned_at: r.scan_scanned_at,
                scan_critical_count: r.scan_critical_count,
                scan_warning_count: r.scan_warning_count,
                scan_ocmod_name,
                scan_ocmod_targets,
                scan_findings,
            }
        })
        .collect())
}

async fn load_audit(state: &AppState, module_id: Uuid, limit: i64) -> Result<Vec<AuditRow>, AppError> {
    let rows: Vec<(String, String, String, String, String, Value, Value, bool)> = sqlx::query_as(
        "SELECT to_char(l.created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI'),
                u.display_name, l.action, l.reason_code, l.reason_text,
                l.before_state, l.after_state, l.notify_author
         FROM admin_module_audit_log l
         JOIN users u ON u.id = l.actor_id
         WHERE l.module_id = $1
         ORDER BY l.created_at DESC, l.id DESC
         LIMIT $2",
    )
    .bind(module_id)
    .bind(limit)
    .fetch_all(&state.db)
    .await?;

    Ok(rows
        .into_iter()
        .map(|(at, actor, action, reason_code, reason_text, before, after, notified)| AuditRow {
            at,
            actor,
            action_label: action_label(&action),
            reason_label: reason_label(&reason_code),
            reason_text,
            diff_summary: summarize_diff(&before, &after),
            notified,
        })
        .collect())
}

#[derive(sqlx::FromRow)]
struct ModuleGovernanceRow {
    id: Uuid,
    slug: String,
    title: String,
    short_summary: String,
    description_html: String,
    cover_url: String,
    author_name: String,
    author_username: String,
    author_email: String,
    author_legal: Option<String>,
    author_inn: String,
    author_status: String,
    author_trust: String,
    category_id: Uuid,
    category_name: String,
    status: String,
    public_archive: bool,
    keep_buyer_downloads: bool,
    is_featured: bool,
    featured_rank: i32,
    admin_badge: String,
    is_free: bool,
    price_kopecks: i64,
    previous_price_kopecks: Option<i64>,
    price_changed_recent: bool,
    custom_commission_bps: Option<i16>,
    rating: f64,
    reviews_count: i32,
    current_version: String,
    compatible_builds: Vec<String>,
    compatible_php: Vec<String>,
    search_title: String,
    search_description: String,
    moderation_reason_code: String,
    moderation_note: String,
    moderated_at: String,
    sla_wait_seconds: Option<i64>,
    updated_at: String,
}

async fn load_module_row(state: &AppState, id: Uuid) -> Result<ModuleGovernanceRow, AppError> {
    sqlx::query_as(
        "SELECT
            m.id, m.slug, m.title, m.short_summary, m.description_html,
            coalesce(m.cover_url, '') AS cover_url,
            u.display_name AS author_name, u.username AS author_username,
            coalesce(u.email, '') AS author_email, u.seller_legal_type AS author_legal,
            coalesce(u.seller_inn, '') AS author_inn, u.seller_status AS author_status,
            u.seller_trust_tier AS author_trust,
            m.category_id, c.name_ru AS category_name,
            m.status, m.public_archive, m.keep_buyer_downloads,
            m.is_featured, m.featured_rank, m.admin_badge,
            m.is_free, m.price_kopecks, m.previous_price_kopecks,
            coalesce(m.price_changed_at >= now() - interval '14 days', false) AS price_changed_recent,
            m.custom_commission_bps,
            m.rating_avg::float8 AS rating, m.reviews_count,
            m.current_version, m.compatible_builds, m.compatible_php,
            coalesce(e.search_title, '') AS search_title,
            coalesce(e.search_description, '') AS search_description,
            m.moderation_reason_code, m.moderation_note,
            coalesce(to_char(m.moderated_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI'), '') AS moderated_at,
            CASE WHEN m.status = 'pending_review'
                 THEN greatest(0, extract(epoch FROM (now() - coalesce(m.sla_submitted_at, m.updated_at))))::bigint
                 ELSE NULL END AS sla_wait_seconds,
            to_char(m.updated_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI') AS updated_at
         FROM modules m
         JOIN users u ON u.id = m.seller_id
         JOIN categories c ON c.id = m.category_id
         LEFT JOIN module_editorial e ON e.module_id = m.id AND e.lang = m.source_lang
         WHERE m.id = $1",
    )
    .bind(id)
    .fetch_optional(&state.db)
    .await?
    .ok_or(AppError::NotFound)
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct DrawerQuery {
    pub return_to: String,
}

fn safe_return_url(raw: &str) -> String {
    if raw.starts_with("/admin/modules") && !raw.starts_with("//") {
        raw.to_owned()
    } else {
        "/admin/modules".into()
    }
}

pub async fn drawer(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Path(id): Path<Uuid>,
    Query(query): Query<DrawerQuery>,
) -> Result<Response, AppError> {
    let can_read = has_permission(&state, &actor, "modules.read").await?
        || has_permission(&state, &actor, "modules.moderate").await?;
    if !can_read {
        return Err(AppError::Forbidden);
    }
    let can_moderate = has_permission(&state, &actor, "modules.moderate").await?;
    let can_edit_any = has_permission(&state, &actor, "modules.edit_any").await?;

    let row = load_module_row(&state, id).await?;
    let (releases, recent_audit) = tokio::try_join!(
        load_releases(&state, id, &row.current_version),
        load_audit(&state, id, 6),
    )?;
    let sla_policy = load_sla_policy(&state).await;
    let (status_label, status_tone) =
        status_meta(&row.status, row.public_archive, row.keep_buyer_downloads);
    let (sla_badge_label, sla_badge_tone) =
        compute_sla_badge(&row.status, row.sla_wait_seconds, sla_policy);

    Ok(session::no_store(HtmlTemplate(ReviewDrawer {
        id: row.id.to_string(),
        slug: row.slug,
        title: row.title,
        short_summary: row.short_summary,
        description_excerpt: strip_html_excerpt(&row.description_html, 600),
        cover_url: row.cover_url,
        author_name: row.author_name,
        author_username: row.author_username,
        author_legal: legal_label(row.author_legal.as_deref()).into(),
        author_inn: row.author_inn,
        author_status: seller_status_label(&row.author_status).into(),
        author_trust: trust_label(&row.author_trust).into(),
        category_id: row.category_id.to_string(),
        category_name: row.category_name,
        status_code: row.status,
        status_label,
        status_tone,
        sla_badge_label,
        sla_badge_tone,
        public_archive: row.public_archive,
        keep_buyer_downloads: row.keep_buyer_downloads,
        is_featured: row.is_featured,
        featured_rank: row.featured_rank,
        admin_badge: row.admin_badge,
        is_free: row.is_free,
        price: Kopecks(row.price_kopecks),
        current_version: row.current_version,
        compatible_builds: row.compatible_builds,
        compatible_php: row.compatible_php,
        updated_at: row.updated_at,
        moderation_reason_code: row.moderation_reason_code,
        moderation_note: row.moderation_note,
        releases,
        recent_audit,
        reasons: REASONS,
        can_moderate,
        can_edit_any,
        return_url: safe_return_url(&query.return_to),
    })))
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct ManageQuery {
    pub tab: String,
    pub notice: String,
}

pub async fn manage(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Path(id): Path<Uuid>,
    Query(query): Query<ManageQuery>,
) -> Result<Response, AppError> {
    let can_read = has_permission(&state, &actor, "modules.read").await?
        || has_permission(&state, &actor, "modules.moderate").await?;
    if !can_read {
        return Err(AppError::Forbidden);
    }
    let can_moderate = has_permission(&state, &actor, "modules.moderate").await?;
    let can_edit_any = has_permission(&state, &actor, "modules.edit_any").await?;
    let can_pricing = has_permission(&state, &actor, "modules.pricing").await?;
    let can_transfer = has_permission(&state, &actor, "modules.transfer").await?;

    let row = load_module_row(&state, id).await?;
    let tab = normalize_tab(&query.tab);

    let (releases, audit, reviews, categories, metrics, docs_pages_count, locales_ready) = tokio::try_join!(
        load_releases(&state, id, &row.current_version),
        load_audit(&state, id, 50),
        async {
            let items: Vec<(Uuid, String, i16, String, bool, Option<String>, String)> = sqlx::query_as(
                "SELECT r.id, u.display_name, r.rating, r.body, r.is_verified_buyer, r.seller_reply,
                        to_char(r.created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY')
                 FROM module_reviews r
                 JOIN users u ON u.id = r.author_id
                 WHERE r.module_id = $1
                 ORDER BY r.created_at DESC, r.id DESC
                 LIMIT 50",
            )
            .bind(id)
            .fetch_all(&state.db)
            .await?;
            Ok::<_, AppError>(
                items
                    .into_iter()
                    .map(|(rid, author, rating, body, verified, reply, created_at)| ReviewRow {
                        id: rid.to_string(),
                        author,
                        rating,
                        body,
                        verified,
                        reply: reply.unwrap_or_default(),
                        created_at,
                    })
                    .collect::<Vec<_>>(),
            )
        },
        async {
            let cats: Vec<(String, String)> = sqlx::query_as(
                "SELECT id::text, name_ru FROM categories WHERE published ORDER BY sort_order, name_ru",
            )
            .fetch_all(&state.db)
            .await?;
            Ok::<_, AppError>(cats)
        },
        async {
            let stats: (i64, i64, i64) = sqlx::query_as(
                "SELECT
                    coalesce(sum(oi.qty) FILTER (WHERE o.status = 'paid'), 0)::bigint,
                    coalesce(sum(oi.line_total_kopecks) FILTER (WHERE o.status = 'paid'), 0)::bigint,
                    count(DISTINCT o.id) FILTER (WHERE o.status = 'refunded')::bigint
                 FROM order_items oi
                 JOIN orders o ON o.id = oi.order_id
                 LEFT JOIN cloudpayments_orders cp ON cp.order_id = o.id
                 LEFT JOIN business_orders bo ON bo.order_id = o.id
                 WHERE oi.module_id = $1 AND o.provider <> 'free'
                   AND o.paid_at >= now() - interval '30 days'
                   AND NOT coalesce(cp.is_test OR cp.smoke, bo.is_test, false)",
            )
            .bind(id)
            .fetch_one(&state.db)
            .await?;
            Ok::<_, AppError>(stats)
        },
        async {
            let count: i64 = sqlx::query_scalar(
                "SELECT count(*)::bigint FROM module_docs_pages WHERE module_id = $1 AND is_published",
            )
            .bind(id)
            .fetch_one(&state.db)
            .await?;
            Ok::<_, AppError>(count)
        },
        async {
            let langs: Vec<String> = sqlx::query_scalar(
                "SELECT lang FROM public_locale_ready WHERE NOT on_docs AND path = '/module/' || $1 ORDER BY lang",
            )
            .bind(&row.slug)
            .fetch_all(&state.db)
            .await?;
            Ok::<_, AppError>(langs)
        },
    )?;

    let sla_policy = load_sla_policy(&state).await;
    let (status_label, status_tone) =
        status_meta(&row.status, row.public_archive, row.keep_buyer_downloads);
    let (sla_badge_label, sla_badge_tone) =
        compute_sla_badge(&row.status, row.sla_wait_seconds, sla_policy);
    let has_custom_commission = row.custom_commission_bps.is_some();
    let commission_pct = format_bps_pct(row.custom_commission_bps.unwrap_or(1500));
    let custom_commission_pct = row
        .custom_commission_bps
        .map(format_bps_input)
        .unwrap_or_default();
    let quarantined_count = releases
        .iter()
        .filter(|r| r.release_status == "quarantined")
        .count() as i64;
    let anomaly_flags = detect_anomaly_flags(
        &row.status,
        metrics.0,
        metrics.2,
        row.price_kopecks,
        row.previous_price_kopecks,
        row.price_changed_recent,
        quarantined_count,
        &row.author_trust,
    );
    let previous_price_label = row
        .previous_price_kopecks
        .map(|p| Kopecks(p).to_string())
        .unwrap_or_default();
    let notice = match query.notice.as_str() {
        "approved" => "Модуль опубликован на витрине, кэш обновлён.",
        "request_changes" => "Модуль возвращён автору на доработку.",
        "rejected" => "Модуль отклонён.",
        "suspend_soft" => "Продажи остановлены; доступ прежним покупателям сохранён.",
        "suspend_hard" => "Модуль жёстко заблокирован (витрина и скачивания закрыты).",
        "restored" => "Модуль восстановлен на витрине.",
        "merchandising" => "Настройки витрины, категории и бейджа сохранены.",
        "commission" => "Индивидуальная комиссия модуля обновлена и зафиксирована в аудите.",
        "trust_tier" => "Уровень доверия автора обновлён.",
        "transferred" => "Права на модуль перенесены новому автору; история выплат сохранена.",
        "release_status" => "Статус релиза обновлён, кэш выдачи сброшен.",
        "release_rollback" => "Активная версия модуля переключена на выбранный одобренный релиз.",
        "review_deleted" => "Отзыв удалён, рейтинг модуля пересчитан.",
        "release_scanned" => "Релиз просканирован автосканером ZIP/OCMOD, отчёт обновлён.",
        _ => "",
    }
    .into();

    Ok(session::no_store(HtmlTemplate(ManagePage {
        id: row.id.to_string(),
        slug: row.slug,
        title: row.title,
        short_summary: row.short_summary,
        description_excerpt: strip_html_excerpt(&row.description_html, 1200),
        cover_url: row.cover_url,
        author_name: row.author_name,
        author_username: row.author_username,
        author_email: row.author_email,
        author_legal: legal_label(row.author_legal.as_deref()).into(),
        author_inn: row.author_inn,
        author_status: seller_status_label(&row.author_status).into(),
        author_trust: trust_label(&row.author_trust).into(),
        author_trust_code: row.author_trust,
        category_id: row.category_id.to_string(),
        category_name: row.category_name,
        categories,
        status_code: row.status,
        status_label,
        status_tone,
        sla_badge_label,
        sla_badge_tone,
        public_archive: row.public_archive,
        keep_buyer_downloads: row.keep_buyer_downloads,
        is_featured: row.is_featured,
        featured_rank: row.featured_rank,
        admin_badge: row.admin_badge,
        is_free: row.is_free,
        price: Kopecks(row.price_kopecks),
        previous_price_label,
        commission_pct,
        custom_commission_pct,
        has_custom_commission,
        sales_30d: metrics.0,
        revenue_30d: Kopecks(metrics.1),
        refunds_30d: metrics.2,
        anomaly_flags,
        rating: if row.reviews_count > 0 {
            format!("{:.2}", row.rating)
        } else {
            "—".into()
        },
        reviews_count: row.reviews_count,
        docs_pages_count,
        locales_ready,
        current_version: row.current_version,
        compatible_builds: row.compatible_builds,
        compatible_php: row.compatible_php,
        search_title: row.search_title,
        search_description: row.search_description,
        moderation_reason_code: row.moderation_reason_code,
        moderation_note: row.moderation_note,
        moderated_at: row.moderated_at,
        updated_at: row.updated_at,
        tab: tab.into(),
        notice,
        releases,
        reviews,
        audit,
        reasons: REASONS,
        can_moderate,
        can_edit_any,
        can_pricing,
        can_transfer,
    })))
}

#[derive(Deserialize)]
pub struct ModerateForm {
    action: String,
    #[serde(default)]
    reason_code: String,
    #[serde(default)]
    reason_text: String,
    #[serde(default)]
    notify_author: Option<String>,
    #[serde(default)]
    return_to: String,
}

pub async fn moderate(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Path(id): Path<Uuid>,
    Form(form): Form<ModerateForm>,
) -> Result<Response, AppError> {
    require_permission(&state, &actor, "modules.moderate").await?;
    let action = ModerationAction::parse(&form.action)
        .ok_or_else(|| AppError::BadRequest("Неизвестное действие модерации.".into()))?;
    let reason_code = normalize_reason_code(&form.reason_code);
    let reason_text = form.reason_text.trim();
    if reason_text.chars().count() > 1500 {
        return Err(AppError::BadRequest(
            "Комментарий не должен превышать 1500 символов.".into(),
        ));
    }
    if action.requires_reason() && reason_code.is_empty() && reason_text.is_empty() {
        return Err(AppError::BadRequest(
            "Для этого действия выберите причину или напишите комментарий автору.".into(),
        ));
    }
    let notify_author = form.notify_author.is_some();
    let (new_status, new_public_archive, new_keep_downloads, is_suspended) = action.target_state();

    let mut tx = state.db.begin().await?;
    let prev: (String, bool, bool, String, String) = sqlx::query_as(
        "SELECT status, public_archive, keep_buyer_downloads, moderation_reason_code, moderation_note
         FROM modules WHERE id = $1 FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;

    let effective_note = if !reason_text.is_empty() {
        reason_text.to_owned()
    } else if !reason_code.is_empty() {
        reason_label(reason_code).to_owned()
    } else {
        String::new()
    };

    sqlx::query(
        "UPDATE modules
         SET status = $2,
             public_archive = $3,
             keep_buyer_downloads = $4,
             moderation_reason_code = CASE WHEN $5 = 'published' THEN '' ELSE $6 END,
             moderation_note = CASE WHEN $5 = 'published' THEN '' ELSE $7 END,
             moderated_by = $8,
             moderated_at = now(),
             suspended_at = CASE WHEN $9 THEN now() ELSE NULL END,
             updated_at = now()
         WHERE id = $1",
    )
    .bind(id)
    .bind(new_status)
    .bind(new_public_archive)
    .bind(new_keep_downloads)
    .bind(new_status)
    .bind(reason_code)
    .bind(&effective_note)
    .bind(actor.user_id)
    .bind(is_suspended)
    .execute(&mut *tx)
    .await?;

    record_audit(
        &mut tx,
        id,
        actor.user_id,
        action.code(),
        reason_code,
        &effective_note,
        json!({
            "status": prev.0,
            "public_archive": prev.1,
            "keep_buyer_downloads": prev.2,
        }),
        json!({
            "status": new_status,
            "public_archive": new_public_archive,
            "keep_buyer_downloads": new_keep_downloads,
        }),
        notify_author,
    )
    .await?;

    tx.commit().await?;
    invalidate_public_caches(&state);

    let notice_key = match action {
        ModerationAction::Approve => "approved",
        ModerationAction::RequestChanges => "request_changes",
        ModerationAction::Reject => "rejected",
        ModerationAction::SuspendSoft => "suspend_soft",
        ModerationAction::SuspendHard => "suspend_hard",
        ModerationAction::Restore => "restored",
    };

    let target = if form.return_to.starts_with("/admin/modules/") {
        format!("/admin/modules/{id}/manage?notice={notice_key}")
    } else {
        let base = safe_return_url(&form.return_to);
        if base.contains('?') {
            format!("{base}&notice={notice_key}")
        } else {
            format!("{base}?notice={notice_key}")
        }
    };
    Ok(session::no_store(Redirect::to(&target)))
}

#[derive(Deserialize)]
pub struct MerchandisingForm {
    category_id: Uuid,
    #[serde(default)]
    is_featured: Option<String>,
    #[serde(default)]
    featured_rank: i32,
    #[serde(default)]
    admin_badge: String,
    #[serde(default)]
    return_to: String,
}

pub async fn merchandising(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Path(id): Path<Uuid>,
    Form(form): Form<MerchandisingForm>,
) -> Result<Response, AppError> {
    require_permission(&state, &actor, "modules.edit_any").await?;
    let badge = normalize_badge(&form.admin_badge)
        .ok_or_else(|| AppError::BadRequest("Некорректный бейдж карточки.".into()))?;
    let featured = form.is_featured.is_some();
    let rank = form.featured_rank.clamp(-100, 1000);

    let mut tx = state.db.begin().await?;
    let valid_cat: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM categories WHERE id = $1 AND published FOR SHARE")
            .bind(form.category_id)
            .fetch_optional(&mut *tx)
            .await?;
    if valid_cat.is_none() {
        return Err(AppError::BadRequest("Выберите опубликованную категорию.".into()));
    }

    let prev: (Uuid, bool, i32, String) = sqlx::query_as(
        "SELECT category_id, is_featured, featured_rank, admin_badge FROM modules WHERE id = $1 FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;

    sqlx::query(
        "UPDATE modules
         SET category_id = $2, is_featured = $3, featured_rank = $4, admin_badge = $5, updated_at = now()
         WHERE id = $1",
    )
    .bind(id)
    .bind(form.category_id)
    .bind(featured)
    .bind(rank)
    .bind(badge)
    .execute(&mut *tx)
    .await?;

    sqlx::query("DELETE FROM module_extra_categories WHERE module_id = $1 AND category_id = $2")
        .bind(id)
        .bind(form.category_id)
        .execute(&mut *tx)
        .await?;

    record_audit(
        &mut tx,
        id,
        actor.user_id,
        "merchandising",
        "",
        "",
        json!({
            "category_id": prev.0.to_string(),
            "is_featured": prev.1,
            "featured_rank": prev.2,
            "admin_badge": prev.3,
        }),
        json!({
            "category_id": form.category_id.to_string(),
            "is_featured": featured,
            "featured_rank": rank,
            "admin_badge": badge,
        }),
        false,
    )
    .await?;

    tx.commit().await?;
    invalidate_public_caches(&state);

    let target = if form.return_to.starts_with("/admin/modules/") {
        format!("/admin/modules/{id}/manage?notice=merchandising")
    } else {
        let base = safe_return_url(&form.return_to);
        if base.contains('?') {
            format!("{base}&notice=merchandising")
        } else {
            format!("{base}?notice=merchandising")
        }
    };
    Ok(session::no_store(Redirect::to(&target)))
}

pub async fn download_release(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Path((id, file_id)): Path<(Uuid, Uuid)>,
) -> Result<Response, AppError> {
    let allowed = has_permission(&state, &actor, "modules.moderate").await?
        || has_permission(&state, &actor, "modules.read").await?;
    if !allowed {
        return Err(AppError::Forbidden);
    }
    downloads::admin_download(&state, id, file_id).await
}

pub async fn bulk_action(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    body: String,
) -> Result<Response, AppError> {
    let cmd = parse_bulk_form(&body)?;
    let mut tx = state.db.begin().await?;

    match cmd.action.as_str() {
        "approve" => {
            require_permission(&state, &actor, "modules.moderate").await?;
            sqlx::query(
                "WITH prev AS (
                    SELECT id, status FROM modules WHERE id = ANY($1) ORDER BY id FOR UPDATE
                 ),
                 upd AS (
                    UPDATE modules m
                    SET status = 'published', public_archive = false, keep_buyer_downloads = true,
                        moderation_reason_code = '', moderation_note = '',
                        moderated_by = $2, moderated_at = now(), suspended_at = NULL, updated_at = now()
                    FROM prev
                    WHERE m.id = prev.id
                    RETURNING m.id
                 )
                 INSERT INTO admin_module_audit_log
                    (module_id, actor_id, action, reason_code, reason_text, before_state, after_state, notify_author, mail_due)
                 SELECT prev.id, $2, 'bulk_moderate', '', $3,
                        jsonb_build_object('status', prev.status),
                        '{\"status\":\"published\",\"bulk_action\":\"approve\"}'::jsonb,
                        false, NULL
                 FROM prev JOIN upd ON upd.id = prev.id",
            )
            .bind(&cmd.ids)
            .bind(actor.user_id)
            .bind(&cmd.reason_text)
            .execute(&mut *tx)
            .await?;
        }
        "suspend_soft" => {
            require_permission(&state, &actor, "modules.moderate").await?;
            if cmd.reason_text.is_empty() {
                return Err(AppError::BadRequest(
                    "Для массового снятия с продаж укажите причину.".into(),
                ));
            }
            sqlx::query(
                "WITH prev AS (
                    SELECT id, status FROM modules WHERE id = ANY($1) ORDER BY id FOR UPDATE
                 ),
                 upd AS (
                    UPDATE modules m
                    SET status = 'archived', public_archive = true, keep_buyer_downloads = true,
                        moderation_reason_code = 'other', moderation_note = $3,
                        moderated_by = $2, moderated_at = now(), suspended_at = now(), updated_at = now()
                    FROM prev
                    WHERE m.id = prev.id
                    RETURNING m.id
                 )
                 INSERT INTO admin_module_audit_log
                    (module_id, actor_id, action, reason_code, reason_text, before_state, after_state, notify_author, mail_due)
                 SELECT prev.id, $2, 'bulk_moderate', 'other', $3,
                        jsonb_build_object('status', prev.status),
                        '{\"status\":\"archived\",\"public_archive\":true,\"bulk_action\":\"suspend_soft\"}'::jsonb,
                        true, now()
                 FROM prev JOIN upd ON upd.id = prev.id",
            )
            .bind(&cmd.ids)
            .bind(actor.user_id)
            .bind(&cmd.reason_text)
            .execute(&mut *tx)
            .await?;
        }
        "feature" | "unfeature" => {
            require_permission(&state, &actor, "modules.edit_any").await?;
            let featured = cmd.action == "feature";
            let after_state = json!({"is_featured": featured, "bulk_action": cmd.action});
            sqlx::query(
                "WITH prev AS (
                    SELECT id, is_featured FROM modules WHERE id = ANY($1) ORDER BY id FOR UPDATE
                 ),
                 upd AS (
                    UPDATE modules m
                    SET is_featured = $2, updated_at = now()
                    FROM prev
                    WHERE m.id = prev.id
                    RETURNING m.id
                 )
                 INSERT INTO admin_module_audit_log
                    (module_id, actor_id, action, reason_code, reason_text, before_state, after_state, notify_author, mail_due)
                 SELECT prev.id, $3, 'merchandising', '', $4,
                        jsonb_build_object('is_featured', prev.is_featured),
                        $5,
                        false, NULL
                 FROM prev JOIN upd ON upd.id = prev.id",
            )
            .bind(&cmd.ids)
            .bind(featured)
            .bind(actor.user_id)
            .bind(&cmd.reason_text)
            .bind(after_state)
            .execute(&mut *tx)
            .await?;
        }
        "set_category" => {
            require_permission(&state, &actor, "modules.edit_any").await?;
            let category_id = cmd.category_id.ok_or_else(|| {
                AppError::BadRequest("Выберите целевой раздел каталога для переноса.".into())
            })?;
            let valid: Option<Uuid> =
                sqlx::query_scalar("SELECT id FROM categories WHERE id = $1 AND published FOR SHARE")
                    .bind(category_id)
                    .fetch_optional(&mut *tx)
                    .await?;
            if valid.is_none() {
                return Err(AppError::BadRequest("Выберите опубликованный раздел.".into()));
            }
            let after_state = json!({"category_id": category_id.to_string(), "bulk_action": "set_category"});
            sqlx::query(
                "WITH prev AS (
                    SELECT id, category_id FROM modules WHERE id = ANY($1) ORDER BY id FOR UPDATE
                 ),
                 upd AS (
                    UPDATE modules m
                    SET category_id = $2, updated_at = now()
                    FROM prev
                    WHERE m.id = prev.id
                    RETURNING m.id
                 ),
                 del_extra AS (
                    DELETE FROM module_extra_categories
                    WHERE module_id = ANY($1) AND category_id = $2
                 )
                 INSERT INTO admin_module_audit_log
                    (module_id, actor_id, action, reason_code, reason_text, before_state, after_state, notify_author, mail_due)
                 SELECT prev.id, $3, 'merchandising', '', $4,
                        jsonb_build_object('category_id', prev.category_id::text),
                        $5,
                        false, NULL
                 FROM prev JOIN upd ON upd.id = prev.id",
            )
            .bind(&cmd.ids)
            .bind(category_id)
            .bind(actor.user_id)
            .bind(&cmd.reason_text)
            .bind(after_state)
            .execute(&mut *tx)
            .await?;
        }
        _ => {
            return Err(AppError::BadRequest("Неизвестное массовое действие.".into()));
        }
    }

    tx.commit().await?;
    invalidate_public_caches(&state);
    let base = safe_return_url(&cmd.return_to);
    let target = if base.contains('?') {
        format!("{base}&notice=bulk_done")
    } else {
        format!("{base}?notice=bulk_done")
    };
    Ok(session::no_store(Redirect::to(&target)))
}

#[derive(Deserialize)]
pub struct CommissionForm {
    #[serde(default)]
    commission_pct: String,
    #[serde(default)]
    reason_text: String,
    #[serde(default)]
    notify_author: Option<String>,
}

pub async fn set_commission(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Path(id): Path<Uuid>,
    Form(form): Form<CommissionForm>,
) -> Result<Response, AppError> {
    require_permission(&state, &actor, "modules.pricing").await?;
    let next_bps = parse_commission_bps(&form.commission_pct)?;
    let reason = form.reason_text.trim();
    if reason.is_empty() || reason.chars().count() > 500 {
        return Err(AppError::BadRequest(
            "Укажите основание для изменения комиссии (от 1 до 500 символов).".into(),
        ));
    }

    let mut tx = state.db.begin().await?;
    let prev_bps: Option<i16> = sqlx::query_scalar(
        "SELECT custom_commission_bps FROM modules WHERE id = $1 FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;

    sqlx::query("UPDATE modules SET custom_commission_bps = $2, updated_at = now() WHERE id = $1")
        .bind(id)
        .bind(next_bps)
        .execute(&mut *tx)
        .await?;

    record_audit(
        &mut tx,
        id,
        actor.user_id,
        "commission_change",
        "",
        reason,
        json!({"custom_commission_bps": prev_bps}),
        json!({"custom_commission_bps": next_bps}),
        form.notify_author.is_some(),
    )
    .await?;

    tx.commit().await?;
    invalidate_public_caches(&state);
    Ok(session::no_store(Redirect::to(&format!(
        "/admin/modules/{id}/manage?tab=finance&notice=commission"
    ))))
}

#[derive(Deserialize)]
pub struct TrustTierForm {
    trust_tier: String,
    #[serde(default)]
    reason_text: String,
    #[serde(default)]
    notify_author: Option<String>,
}

pub async fn set_trust_tier(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Path(id): Path<Uuid>,
    Form(form): Form<TrustTierForm>,
) -> Result<Response, AppError> {
    require_permission(&state, &actor, "modules.moderate").await?;
    let next_tier = normalize_trust_tier(&form.trust_tier)
        .ok_or_else(|| AppError::BadRequest("Некорректный уровень доверия автора.".into()))?;
    let reason = form.reason_text.trim();
    if reason.is_empty() || reason.chars().count() > 500 {
        return Err(AppError::BadRequest(
            "Укажите причину изменения уровня доверия (до 500 символов).".into(),
        ));
    }

    let mut tx = state.db.begin().await?;
    let (seller_id, prev_tier): (Uuid, String) = sqlx::query_as(
        "SELECT m.seller_id, u.seller_trust_tier
         FROM modules m
         JOIN users u ON u.id = m.seller_id
         WHERE m.id = $1
         FOR UPDATE OF u",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;

    sqlx::query("UPDATE users SET seller_trust_tier = $2, updated_at = now() WHERE id = $1")
        .bind(seller_id)
        .bind(next_tier)
        .execute(&mut *tx)
        .await?;

    record_audit(
        &mut tx,
        id,
        actor.user_id,
        "trust_tier_change",
        "",
        reason,
        json!({"seller_id": seller_id.to_string(), "seller_trust_tier": prev_tier}),
        json!({"seller_id": seller_id.to_string(), "seller_trust_tier": next_tier}),
        form.notify_author.is_some(),
    )
    .await?;

    tx.commit().await?;
    Ok(session::no_store(Redirect::to(&format!(
        "/admin/modules/{id}/manage?tab=finance&notice=trust_tier"
    ))))
}

#[derive(Deserialize)]
pub struct TransferForm {
    target_author: String,
    #[serde(default)]
    reason_text: String,
    #[serde(default)]
    notify_author: Option<String>,
}

pub async fn transfer_owner(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Path(id): Path<Uuid>,
    Form(form): Form<TransferForm>,
) -> Result<Response, AppError> {
    require_permission(&state, &actor, "modules.transfer").await?;
    let target_raw = form.target_author.trim().trim_start_matches('@');
    let reason = form.reason_text.trim();
    if target_raw.is_empty() || target_raw.len() > 80 {
        return Err(AppError::BadRequest(
            "Укажите username или UUID нового автора-владельца.".into(),
        ));
    }
    if reason.is_empty() || reason.chars().count() > 500 {
        return Err(AppError::BadRequest(
            "Укажите основание передачи прав на модуль (например, номер тикета или соглашения).".into(),
        ));
    }

    let mut tx = state.db.begin().await?;
    let (old_seller_id, old_username): (Uuid, String) = sqlx::query_as(
        "SELECT m.seller_id, u.username
         FROM modules m
         JOIN users u ON u.id = m.seller_id
         WHERE m.id = $1
         FOR UPDATE OF m",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;

    let target_uuid = Uuid::parse_str(target_raw).ok();
    let target: Option<(Uuid, String, String)> = sqlx::query_as(
        "SELECT id, username, seller_status
         FROM users
         WHERE NOT is_anonymized
           AND (($1::uuid IS NOT NULL AND id = $1) OR lower(username) = lower($2))
         LIMIT 1",
    )
    .bind(target_uuid)
    .bind(target_raw)
    .fetch_optional(&mut *tx)
    .await?;

    let Some((new_seller_id, new_username, seller_status)) = target else {
        return Err(AppError::BadRequest("Пользователь-получатель не найден.".into()));
    };
    if new_seller_id == old_seller_id {
        return Err(AppError::BadRequest("Этот пользователь уже является владельцем модуля.".into()));
    }
    if seller_status != "approved" && new_seller_id != OWNER {
        return Err(AppError::BadRequest(
            "Передать модуль можно только подтверждённому автору (seller_status = approved).".into(),
        ));
    }

    // Preserve historical order_items.seller_id so past accounting and payouts remain immutable.
    sqlx::query("UPDATE modules SET seller_id = $2, updated_at = now() WHERE id = $1")
        .bind(id)
        .bind(new_seller_id)
        .execute(&mut *tx)
        .await?;

    record_audit(
        &mut tx,
        id,
        actor.user_id,
        "transfer_owner",
        "",
        reason,
        json!({"seller_id": old_seller_id.to_string(), "username": old_username}),
        json!({"seller_id": new_seller_id.to_string(), "username": new_username}),
        form.notify_author.is_some(),
    )
    .await?;

    tx.commit().await?;
    invalidate_public_caches(&state);
    Ok(session::no_store(Redirect::to(&format!(
        "/admin/modules/{id}/manage?tab=finance&notice=transferred"
    ))))
}

#[derive(Deserialize)]
pub struct ReleaseStatusForm {
    release_status: String,
    #[serde(default)]
    reason_text: String,
    #[serde(default)]
    notify_author: Option<String>,
}

pub async fn set_release_status(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Path((id, release_id)): Path<(Uuid, Uuid)>,
    Form(form): Form<ReleaseStatusForm>,
) -> Result<Response, AppError> {
    require_permission(&state, &actor, "modules.moderate").await?;
    let next_status = normalize_release_status(&form.release_status)
        .ok_or_else(|| AppError::BadRequest("Некорректный статус релиза.".into()))?;
    let reason = form.reason_text.trim();
    if next_status != "approved" && reason.is_empty() {
        return Err(AppError::BadRequest(
            "Укажите причину помещения релиза в карантин или отзыва.".into(),
        ));
    }
    if reason.chars().count() > 500 {
        return Err(AppError::BadRequest("Причина не должна превышать 500 символов.".into()));
    }

    let mut tx = state.db.begin().await?;
    let (version, prev_status, current_version, scan): (String, String, String, String) = sqlx::query_as(
        "SELECT r.version, r.release_status, m.current_version, r.security_scan_status
         FROM module_releases r
         JOIN modules m ON m.id = r.module_id
         WHERE r.id = $1 AND r.module_id = $2
         FOR UPDATE OF r, m",
    )
    .bind(release_id)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;

    if next_status=="approved" && (scan=="pending" || (scan=="blocked" && reason.is_empty())) {
        return Err(AppError::BadRequest("Дождитесь проверки архива и укажите основание ручного допуска при блокировке.".into()));
    }
    sqlx::query(
        "UPDATE module_releases
         SET release_status = $2,
             security_scan_status = CASE WHEN $2='approved' AND security_scan_status='blocked' THEN 'warning' ELSE security_scan_status END,
             quarantine_reason = CASE WHEN $2 = 'approved' THEN '' ELSE $3 END,
             reviewed_by = $4,
             reviewed_at = now()
         WHERE id = $1",
    )
    .bind(release_id)
    .bind(next_status)
    .bind(reason)
    .bind(actor.user_id)
    .execute(&mut *tx)
    .await?;

    // If the currently published version was quarantined or revoked, automatically roll back to the latest approved release.
    let mut switched_to: Option<String> = None;
    if next_status != "approved" && version == current_version {
        let fallback: Option<String> = sqlx::query_scalar(
            "SELECT version FROM module_releases
             WHERE module_id = $1 AND release_status = 'approved'
             ORDER BY created_at DESC, id DESC
             LIMIT 1",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
        sqlx::query("UPDATE modules SET current_version = $2, updated_at = now() WHERE id = $1")
            .bind(id).bind(fallback.as_deref().unwrap_or("")).execute(&mut *tx).await?;
        switched_to = fallback;
    } else if next_status=="approved" && current_version.is_empty() {
        sqlx::query("UPDATE modules SET current_version=$2,updated_at=now() WHERE id=$1")
            .bind(id).bind(&version).execute(&mut *tx).await?;
        switched_to=Some(version.clone());
    }

    let action = match next_status {
        "approved" => "approve_release",
        "quarantined" => "quarantine_release",
        _ => "revoke_release",
    };
    record_audit(
        &mut tx,
        id,
        actor.user_id,
        action,
        "",
        reason,
        json!({"version": version, "release_status": prev_status,"security_scan_status":scan}),
        json!({"version": version, "release_status": next_status, "fallback_version": switched_to}),
        form.notify_author.is_some(),
    )
    .await?;

    tx.commit().await?;
    invalidate_public_caches(&state);
    Ok(session::no_store(Redirect::to(&format!(
        "/admin/modules/{id}/manage?tab=releases&notice=release_status"
    ))))
}

#[derive(Deserialize)]
pub struct RollbackForm {
    #[serde(default)]
    reason_text: String,
    #[serde(default)]
    notify_author: Option<String>,
}

pub async fn rollback_release(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Path((id, release_id)): Path<(Uuid, Uuid)>,
    Form(form): Form<RollbackForm>,
) -> Result<Response, AppError> {
    require_permission(&state, &actor, "modules.moderate").await?;
    let reason = form.reason_text.trim();
    if reason.chars().count() > 500 {
        return Err(AppError::BadRequest("Комментарий не должен превышать 500 символов.".into()));
    }

    let mut tx = state.db.begin().await?;
    let (target_version, release_status, prev_version): (String, String, String) = sqlx::query_as(
        "SELECT r.version, r.release_status, m.current_version
         FROM module_releases r
         JOIN modules m ON m.id = r.module_id
         WHERE r.id = $1 AND r.module_id = $2
         FOR UPDATE OF m",
    )
    .bind(release_id)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;

    if release_status != "approved" {
        return Err(AppError::BadRequest(
            "Сделать текущей можно только одобренную версию релиза.".into(),
        ));
    }

    sqlx::query("UPDATE modules SET current_version = $2, updated_at = now() WHERE id = $1")
        .bind(id)
        .bind(&target_version)
        .execute(&mut *tx)
        .await?;

    record_audit(
        &mut tx,
        id,
        actor.user_id,
        "rollback_release",
        "",
        if reason.is_empty() {
            "Активная версия переключена модератором"
        } else {
            reason
        },
        json!({"current_version": prev_version}),
        json!({"current_version": target_version}),
        form.notify_author.is_some(),
    )
    .await?;

    tx.commit().await?;
    invalidate_public_caches(&state);
    Ok(session::no_store(Redirect::to(&format!(
        "/admin/modules/{id}/manage?tab=releases&notice=release_rollback"
    ))))
}

#[derive(Deserialize)]
pub struct DeleteReviewForm {
    #[serde(default)]
    reason_text: String,
}

pub async fn delete_review(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Path((id, review_id)): Path<(Uuid, Uuid)>,
    Form(form): Form<DeleteReviewForm>,
) -> Result<Response, AppError> {
    require_permission(&state, &actor, "modules.moderate").await?;
    let reason = form.reason_text.trim();
    if reason.is_empty() || reason.chars().count() > 500 {
        return Err(AppError::BadRequest(
            "Укажите причину удаления отзыва (до 500 символов).".into(),
        ));
    }

    let mut tx = state.db.begin().await?;
    let deleted: Option<(Uuid, i16, String)> = sqlx::query_as(
        "DELETE FROM module_reviews WHERE id = $1 AND module_id = $2 RETURNING author_id, rating, body",
    )
    .bind(review_id)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((author_id, rating, body)) = deleted else {
        return Err(AppError::NotFound);
    };

    sqlx::query(
        "UPDATE modules SET (rating_avg, reviews_count) = (
            SELECT coalesce(round(avg(rating), 2), 0), count(*)::int
            FROM module_reviews WHERE module_id = $1 AND (is_verified_buyer OR reviewed_free)
         ), updated_at = now() WHERE id = $1",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?;

    let excerpt: String = body.chars().take(160).collect();
    record_audit(
        &mut tx,
        id,
        actor.user_id,
        "delete_review",
        "",
        reason,
        json!({"review_id": review_id.to_string(), "author_id": author_id.to_string(), "rating": rating, "excerpt": excerpt}),
        json!({"deleted": true}),
        false,
    )
    .await?;

    tx.commit().await?;
    state.cache.bump_reviews();
    invalidate_public_caches(&state);
    Ok(session::no_store(Redirect::to(&format!(
        "/admin/modules/{id}/manage?tab=reviews&notice=review_deleted"
    ))))
}

#[derive(Deserialize)]
pub struct SlaSettingsForm {
    pub target_hours: i64,
    pub warn_hours: i64,
    #[serde(default)]
    pub auto_quarantine_critical: Option<String>,
    #[serde(default)]
    pub return_to: String,
}

pub async fn save_sla_settings(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Form(form): Form<SlaSettingsForm>,
) -> Result<Redirect, AppError> {
    require_permission(&state, &actor, "modules.moderate").await?;
    let policy = SlaPolicy::clamped(
        form.target_hours,
        form.warn_hours,
        form.auto_quarantine_critical.is_some(),
    );
    let payload = json!({
        "target_hours": policy.target_hours,
        "warn_hours": policy.warn_hours,
        "auto_quarantine_critical": policy.auto_quarantine_critical,
    });
    sqlx::query(
        "INSERT INTO site_settings (key, value, updated_at)
         VALUES ('module_moderation_sla', $1, now())
         ON CONFLICT (key) DO UPDATE SET value = excluded.value, updated_at = now()",
    )
    .bind(payload)
    .execute(&state.db)
    .await?;

    let ret = safe_return_url(&form.return_to);
    let sep = if ret.contains('?') { '&' } else { '?' };
    Ok(Redirect::to(&format!("{ret}{sep}notice=sla_saved")))
}

pub async fn scan_release(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Path((module_id, release_id)): Path<(Uuid, Uuid)>,
) -> Result<Redirect, AppError> {
    require_permission(&state, &actor, "modules.moderate").await?;
    let owns_release: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM module_releases WHERE id = $1 AND module_id = $2",
    )
    .bind(release_id)
    .bind(module_id)
    .fetch_optional(&state.db)
    .await?;
    if owns_release.is_none() {
        return Err(AppError::NotFound);
    }

    crate::services::release_scanner::scan_release_by_id(&state, release_id, Some(actor.user_id))
        .await
        .map_err(AppError::from)?;

    Ok(Redirect::to(&format!(
        "/admin/modules/{module_id}/manage?tab=releases&notice=release_scanned"
    )))
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct ScanPendingForm {
    pub return_to: String,
}

pub async fn scan_pending_batch(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Form(form): Form<ScanPendingForm>,
) -> Result<Redirect, AppError> {
    require_permission(&state, &actor, "modules.moderate").await?;
    crate::services::release_scanner::scan_pending_releases(&state, 10, Some(actor.user_id))
        .await
        .map_err(AppError::from)?;

    let ret = safe_return_url(&form.return_to);
    let sep = if ret.contains('?') { '&' } else { '?' };
    Ok(Redirect::to(&format!("{ret}{sep}notice=scan_batch_done")))
}

async fn deliver_one(state: &AppState) -> anyhow::Result<bool> {
    let next: Option<(Uuid, Uuid, Uuid, String, String, String, String, Option<String>, String)> =
        sqlx::query_as(
            "WITH next AS (
                SELECT id FROM admin_module_audit_log
                WHERE mail_due IS NOT NULL AND mail_due <= now()
                ORDER BY mail_due
                LIMIT 1
                FOR UPDATE SKIP LOCKED
             )
             UPDATE admin_module_audit_log l
             SET mail_due = now() + interval '10 minutes'
             FROM next, modules m, users u
             WHERE l.id = next.id AND m.id = l.module_id AND u.id = m.seller_id
             RETURNING l.id, m.id, m.seller_id, m.title, m.slug, l.action, l.reason_text,
                       CASE WHEN u.email_verified_at IS NOT NULL AND NOT u.is_anonymized THEN u.email END,
                       u.preferred_lang",
        )
        .fetch_optional(&state.db)
        .await?;

    let Some((log_id, module_id, seller_id, title, slug, action, reason_text, email, lang)) = next else {
        return Ok(false);
    };
    let summary = if reason_text.trim().is_empty() {
        format!("Статус: {action}")
    } else {
        format!("Действие: {action} · {}", reason_text.trim())
    };
    let _ = crate::services::author_notifications::enqueue_event(
        &state.db,
        seller_id,
        crate::services::author_notifications::AuthorEventKind::Moderation,
        Some(&format!("mod:{log_id}")),
        &format!("Модерация модуля «{title}»"),
        &summary,
        &format!("/seller/modules/{module_id}"),
    )
    .await;
    if let Some(email) = email {
        mail::send_module_moderation(
            &state.config.primary_origin,
            &email,
            &lang,
            &title,
            &slug,
            &action,
            &reason_text,
        )
        .await?;
    }
    sqlx::query("UPDATE admin_module_audit_log SET mail_due = NULL WHERE id = $1")
        .bind(log_id)
        .execute(&state.db)
        .await?;
    Ok(true)
}

pub async fn deliver_notices(state: AppState) {
    loop {
        match deliver_one(&state).await {
            Ok(true) => continue,
            Ok(false) => {}
            Err(error) => tracing::warn!(%error, "module moderation notification delayed"),
        }
        tokio::time::sleep(Duration::from_secs(30)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moderation_actions_enforce_reasons_and_safe_kill_switch_modes() {
        assert!(!ModerationAction::Approve.requires_reason());
        assert!(!ModerationAction::Restore.requires_reason());
        assert!(ModerationAction::RequestChanges.requires_reason());
        assert!(ModerationAction::Reject.requires_reason());
        assert!(ModerationAction::SuspendSoft.requires_reason());
        assert!(ModerationAction::SuspendHard.requires_reason());

        // Soft kill-switch hides from storefront while keeping buyer downloads enabled.
        assert_eq!(
            ModerationAction::SuspendSoft.target_state(),
            ("archived", true, true, true)
        );
        // Hard kill-switch blocks both storefront and downloads.
        assert_eq!(
            ModerationAction::SuspendHard.target_state(),
            ("archived", false, false, true)
        );
        // Approve/restore re-publishes cleanly.
        assert_eq!(
            ModerationAction::Approve.target_state(),
            ("published", false, true, false)
        );
    }

    #[test]
    fn validates_badges_views_and_return_urls() {
        assert_eq!(normalize_badge("verified"), Some("verified"));
        assert_eq!(normalize_badge("editors_choice"), Some("editors_choice"));
        assert_eq!(normalize_badge("partner"), Some("partner"));
        assert_eq!(normalize_badge(""), Some(""));
        assert_eq!(normalize_badge("injected"), None);

        assert_eq!(normalize_view("pending"), "pending");
        assert_eq!(normalize_view("unknown"), "all");

        assert_eq!(safe_return_url("/admin/modules?view=pending"), "/admin/modules?view=pending");
        assert_eq!(safe_return_url("//evil.example/phish"), "/admin/modules");
        assert_eq!(safe_return_url("https://evil.example"), "/admin/modules");
    }

    #[test]
    fn strips_html_safely_and_summarizes_audit_diff() {
        let text = strip_html_excerpt("<p>Быстрый <strong>кэш</strong> для OpenCart</p>", 100);
        assert_eq!(text, "Быстрый кэш для OpenCart");

        let diff = summarize_diff(
            &json!({"status": "pending_review", "is_featured": false}),
            &json!({"status": "published", "is_featured": true}),
        );
        assert!(diff.contains("status: pending_review → published"));
        assert!(diff.contains("is_featured: нет → да"));
    }

    #[test]
    fn parses_commission_bps_precisely_without_float_drift() {
        assert_eq!(parse_commission_bps("").unwrap(), None);
        assert_eq!(parse_commission_bps("0").unwrap(), Some(0));
        assert_eq!(parse_commission_bps("10").unwrap(), Some(1000));
        assert_eq!(parse_commission_bps("12.5").unwrap(), Some(1250));
        assert_eq!(parse_commission_bps("12,75").unwrap(), Some(1275));
        assert_eq!(parse_commission_bps("50").unwrap(), Some(5000));
        assert!(parse_commission_bps("50.01").is_err());
        assert!(parse_commission_bps("-5").is_err());
        assert!(parse_commission_bps("12.345").is_err());
        assert!(parse_commission_bps("abc").is_err());
    }

    #[test]
    fn detects_refund_price_quarantine_and_trust_anomalies() {
        let normal = detect_anomaly_flags("published", 20, 1, 150_000, Some(140_000), true, 0, "standard");
        assert!(normal.is_empty());

        let risky = detect_anomaly_flags("published", 8, 2, 350_000, Some(150_000), true, 1, "probation");
        assert!(risky.contains(&"Высокие возвраты"));
        assert!(risky.contains(&"Резкая смена цены"));
        assert!(risky.contains(&"Релиз на карантине"));
        assert!(risky.contains(&"Автор на проверке"));

        let dump = detect_anomaly_flags("published", 5, 0, 20_000, Some(100_000), true, 0, "trusted");
        assert_eq!(dump, vec!["Резкая смена цены"]);
    }

    #[test]
    fn parses_bulk_form_with_dedup_and_validation() {
        let id1 = Uuid::now_v7();
        let id2 = Uuid::now_v7();
        let body = format!(
            "action=approve&ids={id1}&ids={id2}&ids={id1}&reason_text=OK&return_to=%2Fadmin%2Fmodules%3Fview%3Dpending"
        );
        let cmd = parse_bulk_form(&body).unwrap();
        assert_eq!(cmd.action, "approve");
        assert_eq!(cmd.ids, vec![id1, id2]);
        assert_eq!(cmd.reason_text, "OK");
        assert_eq!(cmd.return_to, "/admin/modules?view=pending");

        assert!(parse_bulk_form("action=approve").is_err());
        assert!(parse_bulk_form("action=approve&ids=not-a-uuid").is_err());
    }

    #[test]
    fn validates_trust_tiers_and_release_statuses() {
        assert_eq!(normalize_trust_tier("trusted"), Some("trusted"));
        assert_eq!(normalize_trust_tier("probation"), Some("probation"));
        assert_eq!(normalize_trust_tier("unknown"), None);

        assert_eq!(normalize_release_status("approved"), Some("approved"));
        assert_eq!(normalize_release_status("quarantined"), Some("quarantined"));
        assert_eq!(normalize_release_status("revoked"), Some("revoked"));
        assert_eq!(normalize_release_status("bad"), None);
    }

    #[test]
    fn computes_sla_badges_and_clamps_policy_bounds() {
        let policy = SlaPolicy::clamped(24, 99, true);
        assert_eq!(policy.target_hours, 24);
        assert_eq!(policy.warn_hours, 24);

        let std_policy = SlaPolicy::clamped(24, 16, true);
        let (ok_lbl, ok_tone) = compute_sla_badge("pending_review", Some(3600 * 4), std_policy);
        assert_eq!(ok_tone, "ok");
        assert!(ok_lbl.contains("4 ч"));

        let (warn_lbl, warn_tone) = compute_sla_badge("pending_review", Some(3600 * 18), std_policy);
        assert_eq!(warn_tone, "warn");
        assert!(warn_lbl.contains("18 ч"));

        let (bad_lbl, bad_tone) = compute_sla_badge("pending_review", Some(3600 * 30), std_policy);
        assert_eq!(bad_tone, "danger");
        assert!(bad_lbl.contains("30 ч"));

        let (pub_lbl, pub_tone) = compute_sla_badge("published", Some(3600 * 100), std_policy);
        assert_eq!(pub_lbl, "");
        assert_eq!(pub_tone, "");

        assert_eq!(normalize_view("security"), "security");
        assert_eq!(format_wait_duration(50 * 3600), "2 д 2 ч");
    }

    #[test]
    fn parses_scan_findings_and_ocmod_summary_safely() {
        let raw = json!([
            {
                "severity": "critical",
                "code": "php_eval_obfuscated",
                "file": "upload/bad.php",
                "line": 12,
                "title": "Обфусцированный eval",
                "detail": "Описание",
                "snippet": "eval(base64_decode($_POST['x']));"
            }
        ]);
        let findings = parse_scan_findings(&raw);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].severity_tone, "danger");
        assert_eq!(findings[0].line_label, ":12");

        let ocmod = json!({
            "name": "DemoMod",
            "version": "1.2",
            "author": "Alpha",
            "target_files": ["catalog/controller/product/product.php"]
        });
        let (hdr, targets) = parse_ocmod_summary(&ocmod);
        assert_eq!(hdr, "DemoMod v1.2 · Alpha");
        assert_eq!(targets, vec!["catalog/controller/product/product.php"]);
    }
}
