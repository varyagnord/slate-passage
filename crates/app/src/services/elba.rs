use std::time::Duration;

use aes_gcm::{
    Aes256Gcm, KeyInit, Nonce,
    aead::{Aead, Payload},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::{Method, StatusCode, Url};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction, types::Json};
use uuid::Uuid;

use crate::{error::AppError, state::AppState};

pub const ORIGIN: &str = "https://elba-api.kontur.ru/";
pub const ISSUER_INN: &str = "2900000310";
pub const ISSUER_KPP: &str = "290001001";
pub const ISSUER_NAME: &str = "ООО «АЛЬФА - ИТ»";
const KEY_CONTEXT: &[u8] = b"miropencart/elba/api-key/v1";

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Off,
    Approval,
    Auto,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Approval => "approval",
            Self::Auto => "auto",
        }
    }
    pub fn initial(self) -> Option<&'static str> {
        match self {
            Self::Off => None,
            Self::Approval => Some("approval"),
            Self::Auto => Some("queued"),
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub organization: String,
    pub banks: Vec<Bank>,
    pub templates: Vec<DocumentTemplate>,
    pub bank_id: String,
    pub bill_template: String,
    pub act_template: String,
    pub bills: Mode,
    pub bank_closing: Mode,
    pub card_closing: Mode,
    pub test: bool,
    pub allow_agent_vat_b2b: bool,
}

impl Settings {
    pub fn bank(&self) -> Option<&Bank> {
        self.banks
            .iter()
            .find(|bank| bank.id == self.bank_id)
            .filter(|bank| bank.account.len() == 20 && bank.bik.len() == 9)
    }
    pub fn can_invoice(&self) -> bool {
        !self.organization.is_empty() && self.bank().is_some() && self.bills != Mode::Off
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Bank {
    pub id: String,
    pub account: String,
    pub name: String,
    pub bik: String,
    pub correspondent: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct DocumentTemplate {
    pub id: String,
    pub name: String,
    pub kind: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Company {
    pub name: String,
    pub inn: String,
    pub kpp: String,
    pub address: String,
}

impl Company {
    pub fn checked(name: &str, inn: &str, kpp: &str, address: &str) -> Result<Self, AppError> {
        let (name, inn, kpp, address) = (name.trim(), inn.trim(), kpp.trim(), address.trim());
        let digits = |v: &str| v.bytes().all(|b| b.is_ascii_digit());
        if !(2..=180).contains(&name.chars().count())
            || !matches!(inn.len(), 10 | 12)
            || !digits(inn)
            || !(inn.len() == 12 && kpp.is_empty()
                || inn.len() == 10 && kpp.len() == 9 && digits(kpp))
            || !(5..=350).contains(&address.chars().count())
            || name.chars().chain(address.chars()).any(char::is_control)
        {
            return Err(AppError::BadRequest(
                "Проверьте название, ИНН, КПП и юридический адрес.".into(),
            ));
        }
        let numbers: Vec<_> = inn.bytes().map(|b| i32::from(b - b'0')).collect();
        let digit = |weights: &[i32]| {
            weights
                .iter()
                .zip(&numbers)
                .map(|(a, b)| a * b)
                .sum::<i32>()
                % 11
                % 10
        };
        let valid = if inn.len() == 10 {
            digit(&[2, 4, 10, 3, 5, 9, 4, 6, 8]) == numbers[9]
        } else {
            digit(&[7, 2, 4, 10, 3, 5, 9, 4, 6, 8]) == numbers[10]
                && digit(&[3, 7, 2, 4, 10, 3, 5, 9, 4, 6, 8]) == numbers[11]
        };
        if !valid {
            return Err(AppError::BadRequest(
                "Контрольные цифры ИНН не совпадают.".into(),
            ));
        }
        Ok(Self {
            name: name.into(),
            inn: inn.into(),
            kpp: kpp.into(),
            address: address.into(),
        })
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Billing {
    pub bank: Bank,
    pub label: String,
    pub vat: String,
    pub close_kind: String,
    pub bill_template: String,
    pub act_template: String,
    #[serde(default)]
    pub is_agent_sale: bool,
    #[serde(default)]
    pub sale_legal_model: String,
    #[serde(default)]
    pub seller_inn: String,
    #[serde(default)]
    pub seller_name: String,
    #[serde(default)]
    pub applied_vat_code: Option<i32>,
    #[serde(default)]
    pub requires_vat_journal: bool,
}

#[derive(Clone, Debug, sqlx::FromRow)]
pub struct PlatformFiscalConfig {
    pub issuer_inn: String,
    pub kkt_taxation_system: i16,
    pub direct_vat_code: Option<i32>,
    pub ffd_version: String,
    pub require_purveyor_tags: bool,
    pub default_agent_fee_bps: i16,
    pub npd_b2c_rate_pct: i16,
    pub npd_b2b_rate_pct: i16,
    pub npd_annual_limit_kopecks: i64,
    pub usn_vat_threshold_kopecks: i64,
    pub agent_report_day: i16,
    pub npd_receipt_deadline_day: i16,
    pub payout_cycle: String,
    pub vat_b2b_strategy: String,
    pub sublicense_extra_fee_bps: i16,
    pub npd_agent_fee_kkt_mode: String,
}

impl Default for PlatformFiscalConfig {
    fn default() -> Self {
        Self {
            issuer_inn: ISSUER_INN.to_owned(),
            kkt_taxation_system: 1, // УСН «Доходы» (тег 1055)
            direct_vat_code: None,  // Без НДС до 20 млн ₽
            ffd_version: "1.2".to_owned(),
            require_purveyor_tags: true,
            default_agent_fee_bps: 1500,
            npd_b2c_rate_pct: 4,
            npd_b2b_rate_pct: 6,
            npd_annual_limit_kopecks: 240_000_000,
            usn_vat_threshold_kopecks: 2_000_000_000,
            agent_report_day: 5,
            npd_receipt_deadline_day: 9,
            payout_cycle: "monthly".to_owned(),
            vat_b2b_strategy: "sublicense_direct".to_owned(),
            sublicense_extra_fee_bps: 500,
            npd_agent_fee_kkt_mode: "provision_income".to_owned(),
        }
    }
}

pub async fn load_fiscal_config(
    db: impl sqlx::PgExecutor<'_>,
) -> sqlx::Result<PlatformFiscalConfig> {
    Ok(sqlx::query_as::<_, PlatformFiscalConfig>(
        "SELECT issuer_inn, kkt_taxation_system, direct_vat_code, ffd_version, require_purveyor_tags,
                default_agent_fee_bps, npd_b2c_rate_pct, npd_b2b_rate_pct,
                npd_annual_limit_kopecks, usn_vat_threshold_kopecks,
                agent_report_day, npd_receipt_deadline_day, payout_cycle,
                vat_b2b_strategy, sublicense_extra_fee_bps, npd_agent_fee_kkt_mode
         FROM platform_fiscal_config
         WHERE singleton",
    )
    .fetch_optional(db)
    .await?
    .unwrap_or_default())
}

pub async fn checkout_settings(state: &AppState) -> sqlx::Result<Option<Settings>> {
    sqlx::query_scalar::<_, Json<Settings>>("SELECT config FROM elba_settings")
        .fetch_optional(&state.db)
        .await
        .map(|row| row.map(|row| row.0))
}

pub async fn stored(state: &AppState) -> sqlx::Result<Option<(Settings, Vec<u8>)>> {
    Ok(sqlx::query_as::<_, (Json<Settings>, Vec<u8>)>(
        "SELECT config,secret_ciphertext FROM elba_settings",
    )
    .fetch_optional(&state.db)
    .await?
    .map(|(s, key)| (s.0, key)))
}

fn cipher() -> anyhow::Result<Aes256Gcm> {
    let encoded = std::env::var("ELBA_SETTINGS_KEY")?;
    let key = URL_SAFE_NO_PAD.decode(encoded.trim())?;
    Aes256Gcm::new_from_slice(&key).map_err(|_| anyhow::anyhow!("Invalid ELBA_SETTINGS_KEY"))
}

pub fn seal(value: &str) -> anyhow::Result<Vec<u8>> {
    let mut nonce = [0; 12];
    getrandom::fill(&mut nonce).map_err(|_| anyhow::anyhow!("Unable to generate nonce"))?;
    let encrypted = cipher()?
        .encrypt(
            Nonce::from(nonce).as_ref(),
            Payload {
                msg: value.as_bytes(),
                aad: KEY_CONTEXT,
            },
        )
        .map_err(|_| anyhow::anyhow!("Unable to encrypt Elba key"))?;
    Ok([nonce.as_slice(), &encrypted].concat())
}

pub fn unseal(value: &[u8]) -> anyhow::Result<String> {
    let (nonce, bytes) = value
        .split_at_checked(12)
        .ok_or_else(|| anyhow::anyhow!("Invalid Elba ciphertext"))?;
    let nonce: [u8; 12] = nonce.try_into()?;
    let key = cipher()?
        .decrypt(
            Nonce::from(nonce).as_ref(),
            Payload {
                msg: bytes,
                aad: KEY_CONTEXT,
            },
        )
        .map_err(|_| anyhow::anyhow!("Unable to decrypt Elba key"))?;
    Ok(String::from_utf8(key)?)
}

fn endpoint() -> anyhow::Result<(Url, bool)> {
    if std::env::var("ELBA_TEST_MODE").as_deref() == Ok("1") {
        let url = Url::parse(&std::env::var("ELBA_TEST_ENDPOINT")?)?;
        anyhow::ensure!(
            url.scheme() == "http"
                && url.host_str() == Some("127.0.0.1")
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none()
        );
        return Ok((url, true));
    }
    Ok((Url::parse(ORIGIN)?, false))
}

pub struct Client {
    root: Url,
    http: reqwest::Client,
    secret: String,
    pub test: bool,
}

#[derive(Debug)]
pub enum Failure {
    Rejected(StatusCode),
    Unknown,
}

impl Client {
    pub fn new(secret: String) -> anyhow::Result<Self> {
        let (root, test) = endpoint()?;
        let http = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(12))
            .build()?;
        Ok(Self {
            root,
            http,
            secret,
            test,
        })
    }

    pub async fn request(
        &self,
        method: Method,
        path: &[&str],
        query: &[(&str, String)],
        data: Option<Value>,
    ) -> Result<Value, Failure> {
        let mut url = self.root.clone();
        {
            let mut segments = url.path_segments_mut().map_err(|_| Failure::Unknown)?;
            segments.pop_if_empty().push("v1");
            for item in path {
                if item.is_empty() || matches!(*item, "." | "..") || item.len() > 180 {
                    return Err(Failure::Unknown);
                }
                segments.push(item);
            }
        }
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        let mut request = self
            .http
            .request(method, url)
            .header("X-Kontur-ApiKey", &self.secret);
        if let Some(data) = data {
            request = request.json(&data);
        }
        let mut response = request.send().await.map_err(|_| Failure::Unknown)?;
        if !response.status().is_success() {
            return Err(
                if matches!(
                    response.status().as_u16(),
                    400 | 401 | 402 | 403 | 404 | 422 | 429
                ) {
                    Failure::Rejected(response.status())
                } else {
                    Failure::Unknown
                },
            );
        }
        if response.status() == StatusCode::NO_CONTENT {
            return Ok(Value::Null);
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| Failure::Unknown)? {
            if bytes.len() + chunk.len() > 2 * 1024 * 1024 {
                return Err(Failure::Unknown);
            }
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes).map_err(|_| Failure::Unknown)
    }

    pub async fn org(
        &self,
        method: Method,
        org: &str,
        path: &[&str],
        data: Option<Value>,
    ) -> Result<Value, Failure> {
        let mut segments = vec!["organizations", org];
        segments.extend_from_slice(path);
        self.request(method, &segments, &[], data).await
    }
}

fn string(value: &Value, property: &str) -> String {
    value[property].as_str().unwrap_or_default().to_owned()
}

fn array<'a>(value: &'a Value, property: &str) -> &'a [Value] {
    value
        .as_array()
        .or_else(|| value[property].as_array())
        .map_or(&[], Vec::as_slice)
}

pub async fn discover(client: &Client) -> Result<Settings, Failure> {
    let organizations = client
        .request(Method::GET, &["organizations"], &[], None)
        .await?;
    let organization = array(&organizations, "organizations")
        .iter()
        .find(|row| row["inn"] == ISSUER_INN && row["kpp"] == ISSUER_KPP)
        .map(|row| string(row, "id"))
        .filter(|id| !id.is_empty())
        .ok_or(Failure::Rejected(StatusCode::FORBIDDEN))?;
    let (banks, templates) = tokio::try_join!(
        client.org(Method::GET, &organization, &["bank-accounts"], None),
        client.org(Method::GET, &organization, &["document-templates"], None),
    )?;
    let banks: Vec<_> = array(&banks, "bankAccounts")
        .iter()
        .filter(|row| row["closed"] == false)
        .map(|row| Bank {
            id: string(row, "id"),
            account: string(row, "accountNumber"),
            name: string(&row["bank"], "name"),
            bik: string(&row["bank"], "bik"),
            correspondent: string(&row["bank"], "corrAccount"),
        })
        .filter(|row| !row.id.is_empty())
        .collect();
    let templates = array(&templates, "documentTemplates")
        .iter()
        .map(|row| DocumentTemplate {
            id: string(row, "id"),
            name: string(row, "name"),
            kind: string(row, "documentType"),
        })
        .filter(|row| !row.id.is_empty())
        .collect();
    Ok(Settings {
        organization,
        banks,
        templates,
        test: client.test,
        ..Default::default()
    })
}

#[derive(sqlx::FromRow)]
struct BillingCandidateRow {
    seller_id: uuid::Uuid,
    title: String,
    username: String,
    seller_inn: Option<String>,
    seller_legal_name: Option<String>,
    seller_vat: Option<i32>,
    fiscal_is_agent: Option<bool>,
    legal_type: Option<String>,
    tax_regime: Option<String>,
    selling_state: Option<String>,
    sublicense_opted_in: bool,
    profile_label: Option<String>,
    profile_close_kind: Option<String>,
}

pub fn default_document_label(title: &str) -> String {
    format!("Право использования модуля «{}»", title.trim())
        .chars()
        .take(160)
        .collect()
}

pub async fn billing_profile(
    db: impl sqlx::PgExecutor<'_> + Copy,
    module: Uuid,
    settings: &Settings,
) -> sqlx::Result<Option<Billing>> {
    let Some(bank) = settings.bank().cloned() else {
        return Ok(None);
    };
    let cfg = load_fiscal_config(db).await?;
    let row: Option<BillingCandidateRow> = sqlx::query_as(
        "SELECT m.seller_id,m.title,
                u.username,
                coalesce(sp.inn, u.seller_inn) AS seller_inn,
                coalesce(sp.legal_name, u.seller_legal_name) AS seller_legal_name,
                CASE WHEN sts.id IS NOT NULL THEN sts.vat_code ELSE f.vat_code END AS seller_vat,
                f.is_agent_sale AS fiscal_is_agent,
                sp.legal_type,sp.tax_regime,
                sp.selling_state,
                (sp.sublicense_b2b_accepted_at IS NOT NULL) AS sublicense_opted_in,
                p.document_label AS profile_label,
                p.close_kind AS profile_close_kind
         FROM modules m
         JOIN users u ON u.id = m.seller_id
         LEFT JOIN marketplace_seller_fiscal f ON f.seller_id = m.seller_id
         LEFT JOIN seller_profiles sp ON sp.user_id = m.seller_id
         LEFT JOIN seller_tax_schedules sts ON sts.seller_id=m.seller_id AND sts.valid_during @> now()
         LEFT JOIN elba_module_profiles p ON p.module_id = m.id
         WHERE m.id = $1 AND m.status = 'published' AND NOT m.is_demo AND NOT m.is_free",
    )
    .bind(module)
    .fetch_optional(db)
    .await?;

    let Some(row) = row else {
        return Ok(None);
    };

    let seller_inn = row.seller_inn.unwrap_or_default();
    let seller_name = row.seller_legal_name.unwrap_or_default();
    let is_direct_alfa_it = !row.fiscal_is_agent.unwrap_or(false)
        && (seller_inn == cfg.issuer_inn || row.username == "alfa_it" && seller_inn == ISSUER_INN);

    if !is_direct_alfa_it {
        // Для сторонних авторов проверяем активность продаж, статус договора и корректный ИНН.
        let legal_type_ok = row
            .legal_type
            .as_deref()
            .is_some_and(|lt| lt != "individual_free_only");
        let selling_ok = row
            .selling_state
            .as_deref()
            .is_some_and(|s| matches!(s, "active" | "grace_period"));
        let has_valid_inn = matches!(seller_inn.len(), 10 | 12)
            && seller_inn.bytes().all(|b| b.is_ascii_digit());
        if !legal_type_ok || !selling_ok || !has_valid_inn
            || super::esignature::seller_agreement(db, row.seller_id, false).await?.is_none() {

            return Ok(None);
        }
    }

    let legal_type = row.legal_type.as_deref().unwrap_or(if is_direct_alfa_it {
        "ooo"
    } else if seller_inn.len() == 10 {
        "ooo"
    } else {
        "ip"
    });
    let effective_seller_vat = if row.tax_regime.as_deref()==Some("npd") { None } else { row.seller_vat };
    let strategy = if settings.allow_agent_vat_b2b && cfg.vat_b2b_strategy == "block_b2b_allow_b2c" {
        crate::services::commission::VatB2bStrategy::AgentVatJournal
    } else {
        crate::services::commission::VatB2bStrategy::from_db(&cfg.vat_b2b_strategy)
    };
    let decision = crate::services::commission::evaluate_elba_b2b_v2(
        is_direct_alfa_it,
        legal_type,
        effective_seller_vat,
        strategy,
        cfg.direct_vat_code,
        row.sublicense_opted_in,
    );
    if !decision.allowed {
        return Ok(None);
    }

    let vat = decision.elba_vat.to_owned();
    let close_kind = match row.profile_close_kind.as_deref() {
        Some("act") if vat == "withoutNds" => "act".to_owned(),
        Some("upd1") if vat != "withoutNds" => "upd1".to_owned(),
        Some("upd2") if vat == "withoutNds" => "upd2".to_owned(),
        _ => decision.close_kind.to_owned(),
    };
    let label = row
        .profile_label
        .filter(|l| !l.trim().is_empty())
        .unwrap_or_else(|| default_document_label(&row.title));

    Ok(Some(Billing {
        bank,
        label,
        vat,
        close_kind,
        bill_template: settings.bill_template.clone(),
        act_template: settings.act_template.clone(),
        is_agent_sale: decision.is_agent_sale,
        sale_legal_model: decision.sale_legal_model.as_str().to_owned(),
        seller_inn,
        seller_name,
        applied_vat_code: decision.applied_vat_code,
        requires_vat_journal: decision.requires_vat_journal,
    }))
}

pub async fn queue_document(
    tx: &mut Transaction<'_, Postgres>,
    order: Uuid,
    org: &str,
    kind: &str,
    mode: Mode,
) -> sqlx::Result<()> {
    let Some(status) = mode.initial() else {
        return Ok(());
    };
    let number = format!("MO-{}-{}", kind.to_ascii_uppercase(), order.simple());
    sqlx::query(
        "INSERT INTO elba_documents(order_id,organization_id,kind,document_number,status)
                VALUES($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING",
    )
    .bind(order)
    .bind(org)
    .bind(kind)
    .bind(number)
    .bind(status)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub fn decimal(amount: i64) -> Value {
    // All values involved in checkout are bounded to integral minor units.
    json!(amount as f64 / 100.0)
}

fn kopecks(value: &Value) -> Option<i64> {
    let number = value.as_number()?.to_string();
    let (r, k) = number.split_once('.').unwrap_or((&number, ""));
    let r = r.parse::<i64>().ok().filter(|n| *n >= 0)?;
    let k = k.trim_end_matches('0');
    let fraction = match k.len() {
        0 => 0,
        1 => k.parse::<i64>().ok()? * 10,
        2 => k.parse::<i64>().ok()?,
        _ => return None,
    };
    r.checked_mul(100)?.checked_add(fraction)
}

pub mod worker;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bank_values_preserve_kopecks() {
        assert_eq!(kopecks(&json!(490.01)), Some(49_001));
        assert_eq!(kopecks(&json!(0.1)), Some(10));
        assert_eq!(kopecks(&json!(490.001)), None);
        assert_eq!(kopecks(&json!(-1)), None);
        assert_eq!(kopecks(&json!("490.01")), None);
    }

    #[test]
    fn legacy_billing_snapshot_deserializes_with_defaults() {
        let legacy = json!({
            "bank": {
                "id": "b1",
                "account": "40702810000000000001",
                "name": "Точка",
                "bik": "044525104",
                "correspondent": "30101810745374525104"
            },
            "label": "Модуль",
            "vat": "withoutNds",
            "close_kind": "upd2",
            "bill_template": "",
            "act_template": ""
        });
        let parsed: Billing = serde_json::from_value(legacy).unwrap();
        assert!(!parsed.is_agent_sale);
        assert!(parsed.seller_inn.is_empty());
        assert!(!parsed.requires_vat_journal);
    }
}
