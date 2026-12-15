//! Drafts for ordinary corporate accounts. Neither endpoint signs a payment.
use anyhow::{Context, ensure};
use serde_json::{Number, Value, json};
use std::time::Duration;
use uuid::Uuid;

pub struct Draft<'a> {
    pub bank: &'a str,
    pub id: Uuid,
    pub number: i64,
    pub date: &'a str,
    pub amount: i64,
    pub source: &'a str,
    pub source_bik: &'a str,
    pub recipient: &'a str,
    pub recipient_bik: &'a str,
    pub name: &'a str,
    pub inn: &'a str,
    pub kpp: &'a str,
}
impl Draft<'_> {
    pub fn body(&self) -> anyhow::Result<Value> {
        ensure!(
            (1..=999999).contains(&self.number) && (1..=999_999_999_999).contains(&self.amount),
            "Bank document limits"
        );
        let sum: Number = format!("{}.{:02}", self.amount / 100, self.amount % 100).parse()?;
        let note = format!("Перечисление по отчету агента. Распоряжение {}", self.id);
        let kpp = if self.kpp.is_empty() { "0" } else { self.kpp };
        Ok(match self.bank {
            "tochka" => {
                json!({"Data":{"accountCode":self.source,"bankCode":self.source_bik,"counterpartyBankBic":self.recipient_bik,
                "counterpartyAccountNumber":self.recipient,"counterpartyINN":self.inn,"counterpartyKPP":kpp,
                "counterpartyName":self.name,"paymentAmount":sum,"paymentDate":self.date,"paymentNumber":self.number,"paymentPurpose":note}})
            }
            "tbank" => {
                json!({"documentNumber":self.number.to_string(),"accountNumber":self.source,"bankBik":self.recipient_bik,"bankAcnt":self.recipient,
                "inn":self.inn,"kpp":kpp,"recipientName":self.name,"amount":sum,"paymentPurpose":note,"taxPayerStatus":"0","kbk":"0","oktmo":"0",
                "taxEvidence":"0","taxPeriod":"0","uin":"0","taxDocNumber":"0","taxDocDate":"0"})
            }
            _ => anyhow::bail!("Unsupported bank"),
        })
    }
}
pub async fn bank_http(bank: &str) -> anyhow::Result<reqwest::Client> {
    let mut builder = reqwest::Client::builder()
        .no_proxy()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(Duration::from_secs(20))
        .connect_timeout(Duration::from_secs(4));
    if bank == "sber" {
        let path = super::signature_crypto::secret_file("PAYOUT_SBER_IDENTITY_PEM_FILE")
            .context("SberBusiness requires its own client identity")?;
        builder = builder.identity(reqwest::Identity::from_pem(&tokio::fs::read(path).await?)?);
    }
    let ca_key = match bank {
        "sber" => "PAYOUT_SBER_CA_PEM_FILE",
        "tochka" => "PAYOUT_TOCHKA_CA_PEM_FILE",
        "tbank" => "PAYOUT_TBANK_CA_PEM_FILE",
        _ => anyhow::bail!("unsupported bank"),
    };
    if let Some(path) = std::env::var_os(ca_key).filter(|p| !p.is_empty()) {
        let pem = tokio::fs::read(path).await?;
        let certs = reqwest::Certificate::from_pem_bundle(&pem)?;
        anyhow::ensure!(!certs.is_empty(), "empty bank CA bundle");
        builder = builder.tls_certs_merge(certs);
    }
    if bank == "tbank" {
        if let Some(path) =
            std::env::var_os("PAYOUT_TBANK_IDENTITY_PEM_FILE").filter(|p| !p.is_empty())
        {
            builder = builder.identity(reqwest::Identity::from_pem(&tokio::fs::read(path).await?)?);
        }
    }
    Ok(builder.build()?)
}

pub struct BankClient {
    http: reqwest::Client,
    bank: String,
    token: String,
}
impl BankClient {
    pub fn configured(bank: &str) -> bool {
        Self::token(bank).is_some()
    }
    fn token(bank: &str) -> Option<String> {
        let name = match bank {
            "tochka" => "PAYOUT_TOCHKA_DRAFT_TOKEN",
            "tbank" => "PAYOUT_TBANK_DRAFT_TOKEN",
            _ => return None,
        };
        super::signature_crypto::service_token(name)
    }
    pub async fn new(bank: &str) -> anyhow::Result<Self> {
        let token = Self::token(bank).context("Draft token unavailable")?;
        let http = bank_http(bank).await?;
        Ok(Self {
            http,
            bank: bank.to_owned(),
            token,
        })
    }
    pub async fn draft(&self, id: Uuid, body: &Value) -> anyhow::Result<String> {
        let url = if self.bank == "tochka" {
            "https://enter.tochka.com/uapi/payment/v1.0/for-sign"
        } else {
            "https://business.tbank.ru/openapi/api/v1/payment/create"
        };
        self.send_to(url, id, body).await
    }
    async fn send_to(&self, url: &str, id: Uuid, body: &Value) -> anyhow::Result<String> {
        let response = self
            .http
            .post(url)
            .bearer_auth(&self.token)
            .header("x-request-id", id.to_string())
            .json(body)
            .send()
            .await?
            .error_for_status()?;
        let parsed: Value = response.json().await?;
        let reference = (if self.bank == "tochka" {
            parsed.pointer("/Data/requestId")
        } else {
            parsed.get("documentId")
        })
        .and_then(Value::as_str)
        .context("Missing bank reference")?;
        ensure!(
            !reference.is_empty()
                && reference.len() <= 160
                && reference
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-'),
            "Invalid bank reference"
        );
        Ok(reference.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn unsupported_bank_cannot_inherit_another_banks_trust() {
        assert!(super::bank_http("unknown").await.is_err());
    }

    fn fixture(bank: &str) -> Draft<'_> {
        Draft {
            bank,
            id: Uuid::nil(),
            number: 101,
            date: "2026-12-09",
            amount: 70133,
            source: "40702810840020002503",
            source_bik: "044525104",
            recipient: "40702810840020002504",
            recipient_bik: "044525104",
            name: "Тестовый получатель",
            inn: "5001038736",
            kpp: "500101001",
        }
    }
    #[test]
    fn bank_contracts() {
        let a = fixture("tochka").body().unwrap();
        let b = fixture("tbank").body().unwrap();
        assert_eq!(a["Data"]["paymentAmount"].to_string(), "701.33");
        assert_eq!(a["Data"]["accountCode"], b["accountNumber"]);
        assert_eq!(a["Data"]["counterpartyAccountNumber"], b["bankAcnt"]);
        assert_eq!(b["documentNumber"], "101");
        assert_eq!(b["amount"].to_string(), "701.33");
        assert!(fixture("unknown").body().is_err());
    }
    #[tokio::test]
    #[ignore = "Uses the bank's public sandbox"]
    async fn tochka_public_sandbox() {
        let id = Uuid::now_v7();
        let body = Draft {
            id,
            source: "12345810901234567890",
            ..fixture("tochka")
        }
        .body()
        .unwrap();
        let client = BankClient {
            http: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(20))
                .build()
                .unwrap(),
            bank: "tochka".into(),
            token: "sandbox.jwt.token".into(),
        };
        let result = client
            .send_to(
                "https://enter.tochka.com/sandbox/v2/payment/v1.0/for-sign",
                id,
                &body,
            )
            .await
            .unwrap();
        assert!(!result.is_empty());
    }
    #[tokio::test]
    #[ignore = "Uses the bank's public sandbox"]
    async fn tbank_public_sandbox() {
        let id = Uuid::now_v7();
        let body = Draft {
            id,
            ..fixture("tbank")
        }
        .body()
        .unwrap();
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(20))
            .build()
            .unwrap();
        let client = BankClient {
            http,
            bank: "tbank".into(),
            token: "TBankSandboxToken".into(),
        };
        let result = client
            .send_to(
                "https://business.tbank.ru/openapi/sandbox/api/v1/payment/create",
                id,
                &body,
            )
            .await
            .unwrap();
        assert!(Uuid::parse_str(&result).is_ok());
    }
}
