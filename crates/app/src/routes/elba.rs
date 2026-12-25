use askama::Template;
use axum::{
    Form,
    body::Bytes,
    extract::{Extension, Path, State},
    http::{HeaderMap, header},
    response::{Html, IntoResponse, Redirect, Response},
};
use miropencart_templates::{AdminElbaTemplate, ElbaDocumentControl, ElbaDocumentRowTemplate, ElbaModuleControl};
use reqwest::Method;
use serde::Deserialize;
use sqlx::types::Json;
use uuid::Uuid;

use super::{
    auth::{AdminSession, require_same_origin},
    customer, visitor,
};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    services::{
        elba::{self, Client, Failure, ISSUER_INN, Mode, Settings},
        marketplace_activation,
    },
    state::AppState,
};

#[derive(sqlx::FromRow)]
struct AdminModuleProfileRow {
    id: Uuid,
    title: String,
    enabled: bool,
    sku: String,
    fiscal_ready: bool,
    is_agent: bool,
    seller_name: String,
    seller_inn: String,
    label: String,
    vat: String,
    kind: String,
}

pub async fn editor(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
) -> Result<Response, AppError> {
    let settings = settings_view(&state).await?;
    let fiscal_cfg = elba::load_fiscal_config(&state.db).await?;
    let profiles: Vec<AdminModuleProfileRow> = sqlx::query_as(
        "WITH seller_cfg AS (
             SELECT m.id AS module_id,
                    m.title,
                    m.checkout_ready,
                    m.activation_sku,
                    m.seller_id,
                    u.username,
                    coalesce(sp.inn, u.seller_inn, '') AS effective_inn,
                    coalesce(sp.public_brand_name, sp.legal_name, u.seller_legal_name, u.username) AS seller_name,
                    sp.legal_type,
                    sp.selling_state,
                    (sp.sublicense_b2b_accepted_at IS NOT NULL) AS sublicense_opted_in,
                    f.seller_id AS fiscal_seller_id,
                    coalesce(f.is_agent_sale, false) AS fiscal_is_agent,
                    coalesce(
                        (SELECT sts.vat_code
                         FROM seller_tax_schedules sts
                         WHERE sts.seller_id = m.seller_id AND sts.valid_during @> now()
                         ORDER BY lower(sts.valid_during) DESC
                         LIMIT 1),
                        f.vat_code
                    ) AS seller_vat,
                    p.document_label AS profile_label,
                    p.vat AS profile_vat,
                    p.close_kind AS profile_close_kind
             FROM modules m
             JOIN users u ON u.id = m.seller_id
             LEFT JOIN marketplace_seller_fiscal f ON f.seller_id = m.seller_id
             LEFT JOIN seller_profiles sp ON sp.user_id = m.seller_id
             LEFT JOIN elba_module_profiles p ON p.module_id = m.id
             WHERE m.status='published' AND NOT m.is_demo AND NOT m.is_free
         )
         SELECT module_id AS id,
                title,
                checkout_ready AS enabled,
                coalesce(activation_sku,'') AS sku,
                (
                    (fiscal_seller_id IS NOT NULL AND NOT fiscal_is_agent)
                    OR (
                        effective_inn ~ '^(\\d{10}|\\d{12})$'
                        AND coalesce(legal_type, 'ip') <> 'individual_free_only'
                        AND coalesce(selling_state, 'active') IN ('active', 'grace_period')
                    )
                ) AS fiscal_ready,
                NOT (
                    NOT fiscal_is_agent
                    AND (effective_inn = $1 OR (username = 'alfa_it' AND effective_inn = $2))
                ) AS is_agent,
                seller_name,
                effective_inn AS seller_inn,
                coalesce(profile_label, 'Право использования модуля «' || title || '»') AS label,
                coalesce(
                    profile_vat,
                    CASE
                        WHEN NOT fiscal_is_agent AND (effective_inn = $1 OR (username = 'alfa_it' AND effective_inn = $2)) THEN
                            CASE WHEN $3::int IN (5,7,10,20,22) THEN 'nds' || $3::text ELSE 'withoutNds' END
                        WHEN coalesce(legal_type, '') = 'self_employed_npd' THEN 'withoutNds'
                        WHEN seller_vat IN (5,7,10,20,22) AND $4 = 'sublicense_direct' AND sublicense_opted_in THEN
                            CASE WHEN $3::int IN (5,7,10,20,22) THEN 'nds' || $3::text ELSE 'withoutNds' END
                        WHEN seller_vat IN (5,7,10,20,22) THEN 'nds' || seller_vat::text
                        ELSE 'withoutNds'
                    END
                ) AS vat,
                coalesce(
                    profile_close_kind,
                    CASE
                        WHEN NOT fiscal_is_agent AND (effective_inn = $1 OR (username = 'alfa_it' AND effective_inn = $2)) THEN
                            CASE WHEN $3::int IN (5,7,10,20,22) THEN 'upd1' ELSE 'upd2' END
                        WHEN coalesce(legal_type, '') = 'self_employed_npd' THEN 'upd2'
                        WHEN seller_vat IN (5,7,10,20,22) AND $4 = 'sublicense_direct' AND sublicense_opted_in THEN
                            CASE WHEN $3::int IN (5,7,10,20,22) THEN 'upd1' ELSE 'upd2' END
                        WHEN seller_vat IN (5,7,10,20,22) THEN 'upd1'
                        ELSE 'upd2'
                    END
                ) AS kind
         FROM seller_cfg
         ORDER BY is_agent, title, id"
    )
    .bind(&fiscal_cfg.issuer_inn)
    .bind(ISSUER_INN)
    .bind(fiscal_cfg.direct_vat_code)
    .bind(&fiscal_cfg.vat_b2b_strategy)
    .fetch_all(&state.db)
    .await?;
    let documents:Vec<(Uuid,Uuid,String,String,String,String,String,String,bool)>=sqlx::query_as(
        "SELECT d.id,d.order_id,d.kind,d.document_number,d.status,d.detail,m.title,b.buyer_data->>'name',d.pdf IS NOT NULL
         FROM elba_documents d JOIN business_orders b ON b.order_id=d.order_id
         JOIN order_items i ON i.order_id=d.order_id JOIN modules m ON m.id=i.module_id
         ORDER BY CASE d.status WHEN 'review' THEN 0 WHEN 'failed' THEN 1 WHEN 'approval' THEN 2 ELSE 3 END,
                  d.updated_at DESC,d.id LIMIT 80"
    ).fetch_all(&state.db).await?;
    let reviews: Vec<(Uuid, String, i64, i64)> = sqlx::query_as(
        "SELECT b.order_id,b.reconciliation_reason,b.amount_received,o.total_kopecks
         FROM business_orders b JOIN orders o ON o.id=b.order_id
         WHERE b.reconciliation='review' ORDER BY o.created_at DESC LIMIT 50",
    )
    .fetch_all(&state.db)
    .await?;
    let agent_vat_journal_orders: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM order_items i JOIN orders o ON o.id=i.order_id
         WHERE o.status='paid' AND i.requires_agent_vat_journal",
    )
    .fetch_one(&state.db)
    .await?;
    let (sync,error):(String,String)=sqlx::query_as(
        "SELECT coalesce(to_char(last_sync_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI'),''),
                coalesce(last_sync_error,'') FROM elba_settings"
    ).fetch_optional(&state.db).await?.unwrap_or_default();
    let direct_vat_code = fiscal_cfg
        .direct_vat_code
        .map_or_else(|| "none".to_owned(), |v| v.to_string());
    Ok(visitor::no_store(HtmlTemplate(AdminElbaTemplate {
        lang,
        settings,
        sync,
        error,
        profiles: profiles
            .into_iter()
            .map(|row| ElbaModuleControl {
                id: row.id.to_string(),
                title: row.title,
                enabled: row.enabled,
                sku: row.sku,
                fiscal_ready: row.fiscal_ready,
                is_agent: row.is_agent,
                seller_name: row.seller_name,
                seller_inn: row.seller_inn,
                label: row.label,
                vat: row.vat,
                kind: row.kind,
            })
            .collect(),
        documents: documents
            .into_iter()
            .map(
                |(id, _order, kind, number, status, detail, title, buyer, pdf)| {
                    ElbaDocumentControl {
                        id: id.to_string(),
                        kind,
                        number,
                        status,
                        detail,
                        title,
                        buyer,
                        pdf,
                    }
                },
            )
            .collect(),
        reviews: reviews
            .into_iter()
            .map(|(id, reason, amount, total)| {
                (
                    id.to_string(),
                    reason,
                    miropencart_templates::Kopecks(amount),
                    miropencart_templates::Kopecks(total),
                )
            })
            .collect(),
        card_configured: super::cloud_checkout::available(&state),
        activation_configured: marketplace_activation::configured(&state),
        agent_vat_journal_orders,
        kkt_taxation_system: fiscal_cfg.kkt_taxation_system,
        direct_vat_code,
        vat_b2b_strategy: fiscal_cfg.vat_b2b_strategy,
        sublicense_extra_fee_pct: format!("{:.1}", f64::from(fiscal_cfg.sublicense_extra_fee_bps) / 100.0),
        default_agent_fee_pct: format!("{:.1}", f64::from(fiscal_cfg.default_agent_fee_bps) / 100.0),
        npd_agent_fee_kkt_mode: fiscal_cfg.npd_agent_fee_kkt_mode,
    })))
}

async fn settings_view(
    state: &AppState,
) -> Result<miropencart_templates::ElbaSettingsView, AppError> {
    let settings = elba::checkout_settings(state).await?.unwrap_or_default();
    let connected = !settings.organization.is_empty();
    Ok(miropencart_templates::ElbaSettingsView {
        connected,
        test: settings.test,
        selected_bank: settings.bank_id,
        bill_template: settings.bill_template,
        act_template: settings.act_template,
        bills: settings.bills.as_str(),
        bank_closing: settings.bank_closing.as_str(),
        card_closing: settings.card_closing.as_str(),
        allow_agent_vat_b2b: settings.allow_agent_vat_b2b,
        banks: settings
            .banks
            .into_iter()
            .map(|b| (b.id, b.name, b.account))
            .collect(),
        templates: settings
            .templates
            .into_iter()
            .map(|t| (t.id, t.name, t.kind))
            .collect(),
    })
}

#[derive(Deserialize)]
pub struct Connection {
    api_key: String,
}

pub async fn connect(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    headers: HeaderMap,
    Form(form): Form<Connection>,
) -> Result<Redirect, AppError> {
    require_fresh(&state, &headers, admin)?;
    let value = form.api_key.trim();
    let prior = elba::stored(&state).await?;
    let (key, encrypted) = if value.is_empty() {
        let (_, encrypted) = prior
            .clone()
            .ok_or_else(|| AppError::BadRequest("Введите ключ из настроек Эльбы.".into()))?;
        (
            elba::unseal(&encrypted).map_err(|_| key_error())?,
            encrypted,
        )
    } else {
        if value.len() > 4096 || value.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return Err(AppError::BadRequest("Проверьте формат ключа Эльбы.".into()));
        }
        (
            value.to_owned(),
            elba::seal(value).map_err(|_| key_error())?,
        )
    };
    let client = Client::new(key).map_err(|_| key_error())?;
    let mut discovered = elba::discover(&client).await.map_err(provider_error)?;
    let prior = prior.map(|x| x.0);
    if let Some(old) = prior.as_ref() {
        if old.test != discovered.test || old.organization != discovered.organization {
            return Err(AppError::BadRequest(
                "Подключение относится к другой организации или среде.".into(),
            ));
        }
        discovered.bank_id = old.bank_id.clone();
        discovered.bill_template = old.bill_template.clone();
        discovered.act_template = old.act_template.clone();
        discovered.bills = if discovered.bank().is_some() {
            old.bills
        } else {
            Mode::Off
        };
        discovered.bank_closing = old.bank_closing;
        discovered.card_closing = old.card_closing;
        discovered.allow_agent_vat_b2b = old.allow_agent_vat_b2b;
    }
    let mut tx = state.db.begin().await?;
    lock(&mut tx).await?;
    let saved: Option<Json<Settings>> = sqlx::query_scalar("SELECT config FROM elba_settings")
        .fetch_optional(&mut *tx)
        .await?;
    if saved.as_ref().map(|x| serde_json::to_value(&x.0).ok())
        != prior.as_ref().map(|x| serde_json::to_value(x).ok())
    {
        return Err(AppError::BadRequest(
            "Настройки изменились в другой вкладке. Повторите проверку.".into(),
        ));
    }
    sqlx::query(
        "INSERT INTO elba_settings (config,secret_ciphertext) VALUES ($1,$2)
         ON CONFLICT(singleton) DO UPDATE SET config=excluded.config,secret_ciphertext=excluded.secret_ciphertext,checked_at=now()"
    ).bind(Json(discovered)).bind(encrypted).execute(&mut *tx).await?;
    audit(&mut tx, admin, None, "connection_verified").await?;
    tx.commit().await?;
    Ok(Redirect::to("/admin/elba"))
}

#[derive(Deserialize)]
pub struct Policies {
    bank: String,
    bill_template: String,
    act_template: String,
    bills: Mode,
    bank_closing: Mode,
    card_closing: Mode,
    allow_agent_vat_b2b: Option<String>,
    vat_b2b_strategy: Option<String>,
    sublicense_extra_fee_pct: Option<String>,
}

pub async fn policies(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    headers: HeaderMap,
    Form(form): Form<Policies>,
) -> Result<Response, AppError> {
    require_fresh(&state, &headers, admin)?;
    let mut tx = state.db.begin().await?;
    lock(&mut tx).await?;
    let (Json(mut settings), secret): (Json<Settings>, Vec<u8>) =
        sqlx::query_as("SELECT config,secret_ciphertext FROM elba_settings FOR UPDATE")
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| AppError::BadRequest("Сначала подключите Эльбу.".into()))?;
    if !settings.test && sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM payout_nominal_accounts WHERE organization=$1 AND elba_bank_id=$2)")
        .bind(&settings.organization).bind(&form.bank).fetch_one(&mut *tx).await? {
        return Err(AppError::BadRequest("Этот счёт зарегистрирован как номинальный. Для обычных счетов выберите расчётный.".into()));
    }
    if settings.bank_id != form.bank && sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM settlement_profiles)").fetch_one(&mut *tx).await? {
        return Err(AppError::BadRequest("Банк задаётся в правилах расчётов платформы.".into()));
    }
    settings.bank_id = form.bank;
    settings.bill_template = form.bill_template;
    settings.act_template = form.act_template;
    settings.bills = form.bills;
    settings.bank_closing = form.bank_closing;
    settings.card_closing = form.card_closing;
    let strategy = match form.vat_b2b_strategy.as_deref() {
        Some("sublicense_direct") => "sublicense_direct",
        Some("agent_vat_journal") => "agent_vat_journal",
        Some("block_b2b_allow_b2c") => "block_b2b_allow_b2c",
        _ => {
            if form.allow_agent_vat_b2b.is_some() {
                "agent_vat_journal"
            } else {
                "sublicense_direct"
            }
        }
    };
    settings.allow_agent_vat_b2b = strategy == "agent_vat_journal";
    let extra_fee_bps: i16 = form
        .sublicense_extra_fee_pct
        .as_deref()
        .and_then(|v| v.trim().replace(',', ".").parse::<f64>().ok())
        .map(|pct| (pct * 100.0).round() as i16)
        .unwrap_or(500)
        .clamp(0, 2500);
    sqlx::query(
        "UPDATE platform_fiscal_config
         SET vat_b2b_strategy=$1, sublicense_extra_fee_bps=$2, updated_by=$3, updated_at=now()
         WHERE singleton",
    )
    .bind(strategy)
    .bind(extra_fee_bps)
    .bind(admin.user_id)
    .execute(&mut *tx)
    .await?;
    let valid_template = |id: &str, kind: &str| {
        id.is_empty()
            || settings
                .templates
                .iter()
                .any(|t| t.id == id && t.kind == kind)
    };
    if settings.bills != Mode::Off && settings.bank().is_none()
        || !valid_template(&settings.bill_template, "bill")
        || !valid_template(&settings.act_template, "act")
    {
        return Err(AppError::BadRequest(
            "Выберите расчётный счёт и шаблоны из проверенного подключения.".into(),
        ));
    }
    if settings.bills != Mode::Off {
        let client = Client::new(elba::unseal(&secret).map_err(|_| key_error())?)
            .map_err(|_| key_error())?;
        if client.test != settings.test {
            return Err(key_error());
        }
        client
            .org(
                Method::POST,
                &settings.organization,
                &["document-news", "subscription"],
                None,
            )
            .await
            .map_err(provider_error)?;
    }
    sqlx::query("UPDATE elba_settings SET config=$1")
        .bind(Json(settings))
        .execute(&mut *tx)
        .await?;
    audit(&mut tx, admin, None, "policies_updated").await?;
    tx.commit().await?;
    if is_hx(&headers) {
        return Ok(visitor::no_store(Html(status_banner(
            "Правила создания документов в Эльбе сохранены.",
        ))));
    }
    Ok(Redirect::to("/admin/elba").into_response())
}

#[derive(Deserialize)]
pub struct FiscalForm {
    vat: String,
    kkt_taxation_system: Option<i16>,
    default_agent_fee_pct: Option<String>,
    npd_agent_fee_kkt_mode: Option<String>,
}
pub async fn fiscal(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    headers: HeaderMap,
    Form(form): Form<FiscalForm>,
) -> Result<Response, AppError> {
    require_fresh(&state, &headers, admin)?;
    let vat = if form.vat == "none" {
        None
    } else {
        Some(
            form.vat
                .parse::<i32>()
                .ok()
                .filter(|v| matches!(*v, 0 | 5 | 7 | 10 | 20 | 22))
                .ok_or_else(|| {
                    AppError::BadRequest("Выберите подтверждённую ставку кассы.".into())
                })?,
        )
    };
    let sno = form.kkt_taxation_system.unwrap_or(1).clamp(0, 5);
    let default_fee_bps = form
        .default_agent_fee_pct
        .as_deref()
        .and_then(|v| v.trim().replace(',', ".").parse::<f64>().ok())
        .map(|pct| (pct * 100.0).round() as i16)
        .unwrap_or(1500)
        .clamp(0, 5000);
    let npd_fee_kkt_mode: Option<&str> = match form
        .npd_agent_fee_kkt_mode
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        None => None,
        Some("provision_income") => Some("provision_income"),
        Some("expense_payout") => Some("expense_payout"),
        Some("manual_off") => Some("manual_off"),
        Some(_) => {
            return Err(AppError::BadRequest(
                "Выберите допустимый режим чека ККТ по расчётам с самозанятыми без ИП.".into(),
            ));
        }
    };
    let mut tx = state.db.begin().await?;
    sqlx::query(
        "UPDATE platform_fiscal_config
         SET kkt_taxation_system=$1, direct_vat_code=$2, default_agent_fee_bps=$3,
             npd_agent_fee_kkt_mode=coalesce($4, npd_agent_fee_kkt_mode),
             updated_by=$5, updated_at=now()
         WHERE singleton",
    )
    .bind(sno)
    .bind(vat)
    .bind(default_fee_bps)
    .bind(npd_fee_kkt_mode)
    .bind(admin.user_id)
    .execute(&mut *tx)
    .await?;
    let issuer_inn: String = sqlx::query_scalar(
        "SELECT issuer_inn FROM platform_fiscal_config WHERE singleton",
    )
    .fetch_optional(&mut *tx)
    .await?
    .unwrap_or_else(|| ISSUER_INN.to_owned());
    let changed = sqlx::query(
        "INSERT INTO marketplace_seller_fiscal(seller_id,vat_code,is_agent_sale)
         SELECT u.id,$1,false
         FROM users u
         LEFT JOIN seller_profiles sp ON sp.user_id=u.id
         WHERE coalesce(sp.inn, u.seller_inn, '')=$2
         ON CONFLICT(seller_id) DO UPDATE SET vat_code=excluded.vat_code,is_agent_sale=false",
    )
    .bind(vat)
    .bind(&issuer_inn)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if changed == 0 {
        return Err(AppError::NotFound);
    }
    let tax_regime = match vat {
        Some(5) => "usn_vat_5",
        Some(7) => "usn_vat_7",
        Some(20) => "osno_vat_20",
        Some(22) => "osno_vat_22",
        _ => "usn_no_vat",
    };
    sqlx::query(
        "UPDATE seller_tax_schedules sts
         SET valid_during = tstzrange(lower(sts.valid_during), now(), '[)')
         FROM users u
         LEFT JOIN seller_profiles sp ON sp.user_id=u.id
         WHERE sts.seller_id = u.id AND coalesce(sp.inn, u.seller_inn, '')=$1
           AND upper_inf(sts.valid_during) AND lower(sts.valid_during) < now()",
    )
    .bind(&issuer_inn)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "DELETE FROM seller_tax_schedules sts
         USING users u LEFT JOIN seller_profiles sp ON sp.user_id=u.id
         WHERE sts.seller_id = u.id AND coalesce(sp.inn, u.seller_inn, '')=$1
           AND lower(sts.valid_during) >= now()",
    )
    .bind(&issuer_inn)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO seller_tax_schedules (seller_id, tax_regime, vat_code, valid_during, source, created_by)
         SELECT u.id, $2, $3, tstzrange(now(), NULL, '[)'), 'admin_fiscal', $4
         FROM users u
         LEFT JOIN seller_profiles sp ON sp.user_id=u.id
         WHERE coalesce(sp.inn, u.seller_inn, '')=$1",
    )
    .bind(&issuer_inn)
    .bind(tax_regime)
    .bind(vat)
    .bind(admin.user_id)
    .execute(&mut *tx)
    .await?;
    audit(&mut tx, admin, None, "issuer_fiscal_profile_updated").await?;
    tx.commit().await?;
    if is_hx(&headers) {
        return Ok(visitor::no_store(Html(status_banner(
            "Фискальный профиль и ставка НДС кассы сохранены.",
        ))));
    }
    Ok(Redirect::to("/admin/elba").into_response())
}

#[derive(Deserialize)]
pub struct ProfileForm {
    vat: String,
    close_kind: String,
    label: String,
    sku: String,
    ready: Option<String>,
    verified_activation: Option<String>,
}

pub async fn profile(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    headers: HeaderMap,
    Path(module): Path<Uuid>,
    Form(form): Form<ProfileForm>,
) -> Result<Response, AppError> {
    require_fresh(&state, &headers, admin)?;
    let label = form.label.trim();
    let sku = form.sku.trim();
    if label.is_empty()
        || label.chars().count() > 160
        || label.chars().any(char::is_control)
        || !matches!(
            form.vat.as_str(),
            "withoutNds" | "nds0" | "nds5" | "nds7" | "nds10" | "nds20" | "nds22"
        )
        || !matches!(form.close_kind.as_str(), "act" | "upd1" | "upd2")
        || form.close_kind == "upd1" && form.vat == "withoutNds"
        || sku.len() > 100
        || !sku
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    {
        return Err(AppError::BadRequest(
            "Проверьте строку документа, НДС, тип закрывающего и код активации.".into(),
        ));
    }
    if form.ready.is_some() && !super::downloads::verify_current_release(&state, module).await? {
        return Err(AppError::BadRequest(
            "Добавьте проверенные архивы текущей версии перед включением продажи.".into(),
        ));
    }
    let mut tx = state.db.begin().await?;
    let (protection, fiscal): (String, bool) = sqlx::query_as(
        "SELECT m.protection_type,
                (
                    EXISTS(SELECT 1 FROM marketplace_seller_fiscal f WHERE f.seller_id=m.seller_id AND NOT f.is_agent_sale)
                    OR EXISTS(
                        SELECT 1 FROM seller_profiles sp
                        WHERE sp.user_id=m.seller_id AND sp.inn ~ '^(\\d{10}|\\d{12})$'
                          AND sp.legal_type <> 'individual_free_only'
                          AND sp.selling_state IN ('active', 'grace_period')
                    )
                    OR EXISTS(
                        SELECT 1 FROM marketplace_seller_fiscal f JOIN users u ON u.id=f.seller_id
                        WHERE f.seller_id=m.seller_id AND u.seller_inn ~ '^(\\d{10}|\\d{12})$'
                    )
                )
         FROM modules m
         WHERE m.id=$1 AND m.status='published' AND NOT m.is_demo AND NOT m.is_free FOR UPDATE OF m",
    )
    .bind(module)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;
    if form.ready.is_some()
        && (!fiscal
            || form.verified_activation.is_none()
            || protection != "none" && (!marketplace_activation::can_deliver(&state, sku)))
    {
        return Err(AppError::BadRequest("Подтвердите проверку установщика и активации. Для защищённого модуля нужен подключённый сервис выдачи прав и его код, а автор должен иметь подтверждённый ИНН.".into()));
    }
    if sqlx::query_scalar::<_,bool>(
        "SELECT EXISTS(SELECT 1 FROM order_items i JOIN orders o ON o.id=i.order_id WHERE i.module_id=$1
            AND o.status IN ('pending','paid','refunded'))
         AND EXISTS(SELECT 1 FROM modules WHERE id=$1 AND activation_sku IS DISTINCT FROM nullif($2,''))"
    ).bind(module).bind(sku).fetch_one(&mut *tx).await? {
        return Err(AppError::BadRequest("Код активации уже используется заказами. Сначала перенесите права на новый код.".into()));
    }
    sqlx::query(
        "INSERT INTO elba_module_profiles(module_id,vat,close_kind,document_label,approved_by)
         VALUES($1,$2,$3,$4,$5) ON CONFLICT(module_id) DO UPDATE SET vat=excluded.vat,
         close_kind=excluded.close_kind,document_label=excluded.document_label,approved_by=excluded.approved_by,updated_at=now()"
    ).bind(module).bind(form.vat).bind(form.close_kind).bind(label).bind(admin.user_id).execute(&mut *tx).await?;
    sqlx::query("UPDATE modules SET checkout_ready=$2,activation_sku=nullif($3,'') WHERE id=$1")
        .bind(module)
        .bind(form.ready.is_some())
        .bind(sku)
        .execute(&mut *tx)
        .await?;
    audit(&mut tx, admin, None, "module_billing_profile_updated").await?;
    tx.commit().await?;
    if is_hx(&headers) {
        let issuer_inn = elba::load_fiscal_config(&state.db).await?.issuer_inn;
        let (title, enabled, seller_name, seller_inn, is_agent): (String, bool, String, String, bool) = sqlx::query_as(
            "SELECT m.title, m.checkout_ready,
                    coalesce(sp.public_brand_name, sp.legal_name, u.seller_legal_name, u.username),
                    coalesce(sp.inn, u.seller_inn, ''),
                    NOT (NOT coalesce(f.is_agent_sale, false) AND (coalesce(sp.inn, u.seller_inn, '') = $2 OR (u.username = 'alfa_it' AND coalesce(sp.inn, u.seller_inn, '') = $3)))
             FROM modules m
             JOIN users u ON u.id = m.seller_id
             LEFT JOIN marketplace_seller_fiscal f ON f.seller_id = m.seller_id
             LEFT JOIN seller_profiles sp ON sp.user_id = m.seller_id
             WHERE m.id = $1",
        )
        .bind(module)
        .bind(&issuer_inn)
        .bind(ISSUER_INN)
        .fetch_one(&state.db)
        .await?;
        let role_text = if is_agent {
            format!("Агент: {seller_name} (ИНН {seller_inn})")
        } else {
            "Прямая продажа".to_owned()
        };
        let state_text = if enabled {
            "Продажа включена"
        } else {
            "Ожидает проверки"
        };
        let html = format!(
            "<hx-partial hx-target=\"#elba-status\" hx-swap=\"innerHTML\">{}</hx-partial><hx-partial hx-target=\"#elba-module-status-{}\" hx-swap=\"innerMorph\">· {} · {}</hx-partial>",
            status_banner(&format!("Настройки модуля «{title}» сохранены.")),
            module,
            escape_html(&role_text),
            state_text,
        );
        return Ok(visitor::no_store(Html(html)));
    }
    Ok(Redirect::to("/admin/elba").into_response())
}

#[derive(Deserialize)]
pub struct DocumentAction {
    action: String,
    provider_id: Option<Uuid>,
}

pub async fn action(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Form(form): Form<DocumentAction>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let mut tx = state.db.begin().await?;
    let (order,kind,status,org,number):(Uuid,String,String,String,String)=sqlx::query_as(
        "SELECT order_id,kind,status,organization_id,document_number FROM elba_documents WHERE id=$1 FOR UPDATE"
    ).bind(id).fetch_optional(&mut *tx).await?.ok_or(AppError::NotFound)?;
    let (new_status, provider_id, activity) = match (form.action.as_str(), status.as_str()) {
        ("approve", "approval") => ("queued", None, "document_approved"),
        ("retry", "failed") => ("queued", None, "document_retry"),
        ("retry_checked", "review") => {
            require_fresh(&state, &headers, admin)?;
            ("queued", None, "document_retry_after_verification")
        }
        ("attach", "review") => {
            require_fresh(&state, &headers, admin)?;
            let provider_id = form
                .provider_id
                .ok_or_else(|| {
                    AppError::BadRequest("Укажите подтверждённый ID документа в Эльбе.".into())
                })?
                .to_string();
            if kind == "bill" {
                let (settings, key) = elba::stored(&state).await?.ok_or_else(key_error)?;
                if settings.organization != org {
                    return Err(key_error());
                }
                let client = Client::new(elba::unseal(&key).map_err(|_| key_error())?)
                    .map_err(|_| key_error())?;
                let bill = client
                    .org(Method::GET, &org, &["bills", &provider_id], None)
                    .await
                    .map_err(provider_error)?;
                if bill["id"] != provider_id || bill["number"] != number {
                    return Err(AppError::BadRequest(
                        "Номер счёта в Эльбе отличается от номера заказа.".into(),
                    ));
                }
            }
            ("issued", Some(provider_id), "document_attached")
        }
        _ => {
            return Err(AppError::BadRequest(
                "Действие недоступно для текущего состояния документа.".into(),
            ));
        }
    };
    sqlx::query(
        "UPDATE elba_documents SET status=$2,provider_id=$3,detail='',updated_at=now() WHERE id=$1",
    )
    .bind(id)
    .bind(new_status)
    .bind(provider_id)
    .execute(&mut *tx)
    .await?;
    audit(&mut tx, admin, Some(order), activity).await?;
    tx.commit().await?;
    if is_hx(&headers) {
        let row = load_document_row(&state, id).await?;
        let rendered_row = ElbaDocumentRowTemplate { item: row }.render()?;
        let html = format!(
            "<hx-partial hx-target=\"#elba-status\" hx-swap=\"innerHTML\">{}</hx-partial><hx-partial hx-target=\"#elba-doc-{}\" hx-swap=\"outerMorph transition:true\">{}</hx-partial>",
            status_banner("Состояние документа обновлено."),
            id,
            rendered_row,
        );
        return Ok(visitor::no_store(Html(html)));
    }
    Ok(Redirect::to("/admin/elba").into_response())
}

pub const PDF_LIMIT: usize = 8 * 1024 * 1024;

pub async fn attach_pdf(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    mut data: axum::extract::Multipart,
) -> Result<Redirect, AppError> {
    require_same_origin(&state, &headers)?;
    let field = data
        .next_field()
        .await
        .map_err(|_| pdf_error())?
        .ok_or_else(pdf_error)?;
    if field.name() != Some("pdf") {
        return Err(pdf_error());
    }
    let bytes = field.bytes().await.map_err(|_| pdf_error())?;
    if bytes.len() > PDF_LIMIT
        || !bytes.starts_with(b"%PDF-")
        || !bytes[bytes.len().saturating_sub(1024)..]
            .windows(5)
            .any(|p| p == b"%%EOF")
    {
        return Err(pdf_error());
    }
    let mut tx = state.db.begin().await?;
    let order:Uuid=sqlx::query_scalar(
        "UPDATE elba_documents SET pdf=$2,updated_at=now() WHERE id=$1 AND status='issued' RETURNING order_id"
    ).bind(id).bind(bytes.as_ref()).fetch_optional(&mut *tx).await?.ok_or(AppError::NotFound)?;
    audit(&mut tx, admin, Some(order), "document_pdf_uploaded").await?;
    tx.commit().await?;
    Ok(Redirect::to("/admin/elba"))
}

pub async fn download(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((order, document)): Path<(Uuid, Uuid)>,
) -> Result<Response, AppError> {
    let buyer = customer::current(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    let pdf: Vec<u8> = sqlx::query_scalar(
        "SELECT d.pdf FROM elba_documents d JOIN orders o ON o.id=d.order_id
         WHERE d.id=$1 AND o.id=$2 AND o.buyer_id=$3 AND d.status='issued' AND d.pdf IS NOT NULL
         AND (d.kind<>'bill' OR o.status<>'cancelled')",
    )
    .bind(document)
    .bind(order)
    .bind(buyer.id)
    .fetch_optional(&state.db)
    .await?
    .ok_or(AppError::NotFound)?;
    Ok(visitor::no_store((
        [
            (header::CONTENT_TYPE, "application/pdf"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"document.pdf\"",
            ),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        Bytes::from(pdf),
    )))
}

fn require_fresh(
    state: &AppState,
    headers: &HeaderMap,
    admin: AdminSession,
) -> Result<(), AppError> {
    require_same_origin(state, headers)?;
    if !admin.fresh {
        return Err(AppError::Forbidden);
    }
    Ok(())
}

pub(super) async fn lock(tx: &mut sqlx::Transaction<'_, sqlx::Postgres>) -> sqlx::Result<()> {
    sqlx::query("SELECT pg_advisory_xact_lock(31522829)")
        .execute(&mut **tx)
        .await?;
    Ok(())
}

async fn audit(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    admin: AdminSession,
    order: Option<Uuid>,
    event: &str,
) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO elba_audit(actor_id,order_id,action) VALUES($1,$2,$3)")
        .bind(admin.user_id)
        .bind(order)
        .bind(event)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

fn key_error() -> AppError {
    AppError::BadRequest("Проверьте ключ подключения и ELBA_SETTINGS_KEY на сервере.".into())
}
fn pdf_error() -> AppError {
    AppError::BadRequest("Приложите PDF объёмом до 8 МиБ.".into())
}
fn provider_error(error: Failure) -> AppError {
    AppError::BadRequest(match error {
        Failure::Rejected(code) => format!(
            "Эльба вернула HTTP {}. Проверьте ключ, тариф и доступ к ООО «АЛЬФА - ИТ».",
            code.as_u16()
        ),
        Failure::Unknown => {
            "Эльба пока не подтвердила запрос. Проверьте состояние подключения.".into()
        }
    })
}

#[derive(Deserialize)]
pub struct Recheck {
    approve_late: Option<String>,
}

fn is_hx(headers: &HeaderMap) -> bool {
    headers.contains_key("hx-request")
}

fn escape_html(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn status_banner(msg: &str) -> String {
    format!(
        "<div role=\"status\" class=\"rounded-lg border border-emerald-200 bg-emerald-50 p-3 text-sm text-emerald-900\">{}</div>",
        escape_html(msg)
    )
}

async fn load_document_row(state: &AppState, id: Uuid) -> Result<ElbaDocumentControl, AppError> {
    let (id, kind, number, status, detail, title, buyer, pdf): (
        Uuid,
        String,
        String,
        String,
        String,
        String,
        String,
        bool,
    ) = sqlx::query_as(
        "SELECT d.id,d.kind,d.document_number,d.status,d.detail,m.title,b.buyer_data->>'name',d.pdf IS NOT NULL
         FROM elba_documents d JOIN business_orders b ON b.order_id=d.order_id
         JOIN order_items i ON i.order_id=d.order_id JOIN modules m ON m.id=i.module_id
         WHERE d.id=$1",
    )
    .bind(id)
    .fetch_optional(&state.db)
    .await?
    .ok_or(AppError::NotFound)?;
    Ok(ElbaDocumentControl {
        id: id.to_string(),
        kind,
        number,
        status,
        detail,
        title,
        buyer,
        pdf,
    })
}

pub async fn recheck(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    headers: HeaderMap,
    Path(order): Path<Uuid>,
    Form(form): Form<Recheck>,
) -> Result<Response, AppError> {
    require_fresh(&state, &headers, admin)?;
    elba::worker::recheck_order(&state, order, form.approve_late.is_some())
        .await
        .map_err(|_| {
            AppError::BadRequest("Эльба пока не подтвердила состояние этого счёта.".into())
        })?;
    let mut tx = state.db.begin().await?;
    audit(
        &mut tx,
        admin,
        Some(order),
        if form.approve_late.is_some() {
            "late_payment_reviewed"
        } else {
            "bill_payment_rechecked"
        },
    )
    .await?;
    tx.commit().await?;
    if is_hx(&headers) {
        let still_review: bool = sqlx::query_scalar(
            "SELECT coalesce((SELECT reconciliation='review' FROM business_orders WHERE order_id=$1), false)",
        )
        .bind(order)
        .fetch_one(&state.db)
        .await?;
        let html = if still_review {
            format!(
                "<hx-partial hx-target=\"#elba-status\" hx-swap=\"innerHTML\">{}</hx-partial>",
                status_banner("Сверка с Эльбой выполнена."),
            )
        } else {
            format!(
                "<hx-partial hx-target=\"#elba-status\" hx-swap=\"innerHTML\">{}</hx-partial><hx-partial hx-target=\"#elba-review-{}\" hx-swap=\"delete transition:true\"></hx-partial>",
                status_banner("Расхождение по заказу закрыто."),
                order,
            )
        };
        return Ok(visitor::no_store(Html(html)));
    }
    Ok(Redirect::to("/admin/elba").into_response())
}

pub async fn cancel_invoice(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    headers: HeaderMap,
    Path(document): Path<Uuid>,
) -> Result<Response, AppError> {
    require_fresh(&state, &headers, admin)?;
    let mut tx = state.db.begin().await?;
    let (order, amount): (Uuid, i64) = sqlx::query_as(
        "SELECT o.id,b.amount_received FROM orders o JOIN business_orders b ON b.order_id=o.id
         JOIN elba_documents d ON d.order_id=o.id WHERE d.id=$1 AND d.kind='bill'
         AND o.status='pending' AND o.provider='bank_invoice' FOR UPDATE OF o,b",
    )
    .bind(document)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;
    if amount != 0 {
        return Err(AppError::BadRequest(
            "По счёту есть поступление. Сначала проведите сверку.".into(),
        ));
    }
    let (status,org,provider,number):(String,String,Option<String>,String)=sqlx::query_as(
        "SELECT status,organization_id,provider_id,document_number FROM elba_documents WHERE id=$1 FOR UPDATE"
    ).bind(document).fetch_one(&mut *tx).await?;
    if status == "issued" {
        let (settings, key) = elba::stored(&state).await?.ok_or_else(key_error)?;
        let provider = provider.ok_or_else(key_error)?;
        if settings.organization != org {
            return Err(key_error());
        }
        let client =
            Client::new(elba::unseal(&key).map_err(|_| key_error())?).map_err(|_| key_error())?;
        let bill = client
            .org(Method::GET, &org, &["bills", &provider], None)
            .await
            .map_err(provider_error)?;
        if bill["id"] != provider || bill["number"] != number || bill["status"] != "rejected" {
            return Err(AppError::BadRequest(
                "Отмените неоплаченный счёт в Эльбе и повторите проверку.".into(),
            ));
        }
    } else if matches!(status.as_str(), "approval" | "queued" | "failed") {
        sqlx::query("UPDATE elba_documents SET status='cancelled',updated_at=now() WHERE id=$1")
            .bind(document)
            .execute(&mut *tx)
            .await?;
    } else {
        return Err(AppError::BadRequest(
            "Сначала выясните состояние счёта в Эльбе.".into(),
        ));
    }
    sqlx::query("UPDATE orders SET status='cancelled' WHERE id=$1")
        .bind(order)
        .execute(&mut *tx)
        .await?;
    audit(&mut tx, admin, Some(order), "invoice_cancelled").await?;
    tx.commit().await?;
    if is_hx(&headers) {
        let row = load_document_row(&state, document).await?;
        let rendered_row = ElbaDocumentRowTemplate { item: row }.render()?;
        let html = format!(
            "<hx-partial hx-target=\"#elba-status\" hx-swap=\"innerHTML\">{}</hx-partial><hx-partial hx-target=\"#elba-doc-{}\" hx-swap=\"outerMorph transition:true\">{}</hx-partial>",
            status_banner("Неоплаченный счёт закрыт."),
            document,
            rendered_row,
        );
        return Ok(visitor::no_store(Html(html)));
    }
    Ok(Redirect::to("/admin/elba").into_response())
}
