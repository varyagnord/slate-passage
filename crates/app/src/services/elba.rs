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

pub async fn billing_profile(
    db: impl sqlx::PgExecutor<'_>,
    module: Uuid,
    settings: &Settings,
) -> sqlx::Result<Option<Billing>> {
    let Some(bank) = settings.bank().cloned() else {
        return Ok(None);
    };
    let row: Option<(String, String, String)> = sqlx::query_as(
        "SELECT p.document_label,p.vat,p.close_kind FROM elba_module_profiles p
         JOIN modules m ON m.id=p.module_id JOIN users u ON u.id=m.seller_id
         JOIN marketplace_seller_fiscal f ON f.seller_id=m.seller_id
         WHERE m.id=$1 AND u.username='alfa_it' AND NOT f.is_agent_sale AND u.seller_inn=$2
           AND p.vat=CASE WHEN f.vat_code IS NULL THEN 'withoutNds' ELSE 'nds'||f.vat_code::text END",
    )
    .bind(module)
    .bind(ISSUER_INN)
    .fetch_optional(db)
    .await?;
    Ok(row.map(|(label, vat, close_kind)| Billing {
        bank,
        label,
        vat,
        close_kind,
        bill_template: settings.bill_template.clone(),
        act_template: settings.act_template.clone(),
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
}
