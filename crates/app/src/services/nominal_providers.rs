//! Offline adapters for read-only deal reconciliation. No HTTP, credentials or signing.
//! A bank status does not constitute a confirmed bank debit.
#![allow(dead_code)]
use anyhow::{Result, bail, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Binding {
    Cyclops {
        payer_virtual_account: Uuid,
        bank_deal: Uuid,
    },
    SberExecutor {
        nominal_account: Uuid,
        payee: Uuid,
    },
}

/// The caller must reload this immutable snapshot from the original deal.
pub struct Deal {
    pub id: Uuid,
    pub gross: i64,
    pub fee: i64,
    pub binding: Binding,
}

pub enum Inquiry {
    /// Serialize once. The external signer must sign these exact bytes.
    Cyclops {
        path: &'static str,
        jsonrpc: Vec<u8>,
    },
    Sber {
        path: String,
        rq_uid: Uuid,
        nominal_account_id: Uuid,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Observation {
    Pending,
    ManualReview,
    ReconcileCancellation,
    ReconcileCompletion,
}

#[derive(Deserialize)]
struct Rpc {
    jsonrpc: String,
    id: Uuid,
    result: Option<Details>,
    error: Option<Value>,
}
#[derive(Deserialize)]
struct Details {
    deal: Cyclops,
}
#[derive(Deserialize)]
struct Cyclops {
    id: Uuid,
    ext_key: Uuid,
    status: String,
    amount: Value,
    payers: Vec<Payer>,
    recipients: Vec<Leg>,
}
#[derive(Deserialize)]
struct Payer {
    virtual_account: Uuid,
    amount: Value,
}
#[derive(Deserialize)]
struct Leg {
    number: u8,
    #[serde(rename = "type")]
    kind: String,
    amount: Value,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Sber {
    id: Uuid,
    payee_beneficiary_id: Uuid,
    total_amount: i64,
    status: String,
}

// Avoid floating-point arithmetic when converting bank amounts.
fn kopecks(value: &Value) -> Result<i64> {
    let s = match value {
        Value::String(v) => v.clone(),
        Value::Number(v) => v.to_string(),
        _ => bail!("missing amount"),
    };
    let (a, b) = s.split_once('.').unwrap_or((&s, ""));
    ensure!(
        !a.is_empty()
            && a.len() <= 10
            && b.len() <= 2
            && !s.ends_with('.')
            && a.bytes().chain(b.bytes()).all(|n| n.is_ascii_digit()),
        "invalid rubles"
    );
    Ok(a.parse::<i64>()? * 100
        + match b.len() {
            0 => 0,
            1 => b.parse::<i64>()? * 10,
            _ => b.parse()?,
        })
}

/// Only build unsigned previews. The caller must supply pre-approved bank details and tax wording.
pub enum Destination<'a> {
    Cyclops {
        payer: Uuid,
        account: &'a str,
        bik: &'a str,
        name: &'a str,
        inn: &'a str,
        purpose: &'a str,
    },
    SberExecutor {
        nominal_account: Uuid,
        payee: Uuid,
        agreement: &'a str,
    },
}

pub enum Preview {
    Cyclops {
        jsonrpc: Vec<u8>,
    },
    Sber {
        rq_uid: Uuid,
        nominal_account_id: Uuid,
        content: Value,
    },
}

fn validate_terms(id: Uuid, gross: i64, fee: i64) -> Result<()> {
    ensure!(
        !id.is_nil() && (1..=100_000_000_000).contains(&gross) && (0..gross).contains(&fee),
        "invalid deal"
    );
    Ok(())
}

pub fn preview(
    id: Uuid,
    request: Uuid,
    gross: i64,
    fee: i64,
    to: Destination<'_>,
) -> Result<Preview> {
    validate_terms(id, gross, fee)?;
    ensure!(!request.is_nil(), "missing request ID");
    let digits = |s: &str| s.bytes().all(|n| n.is_ascii_digit());
    let text = |s: &str| !s.trim().is_empty() && !s.chars().any(char::is_control);
    match to {
        Destination::Cyclops {
            payer,
            account,
            bik,
            name,
            inn,
            purpose,
        } => {
            ensure!(
                !payer.is_nil()
                    && account.len() == 20
                    && digits(account)
                    && bik.len() == 9
                    && digits(bik)
                    && matches!(inn.len(), 10 | 12)
                    && digits(inn)
                    && text(name)
                    && text(purpose),
                "missing recipient"
            );
            let rubles = |n: i64| -> Result<Value> {
                let v: Value = serde_json::from_str(&format!("{}.{:02}", n / 100, n % 100))?;
                ensure!(kopecks(&v)? == n, "amount precision lost");
                Ok(v)
            };
            let mut recipients = vec![
                json!({"type":"payment_contract","number":1,"account":account,
                "bank_code":bik,"name":name,"inn":inn,"purpose":purpose,"amount":rubles(gross-fee)?}),
            ];
            if fee > 0 {
                recipients.push(json!({"type":"commission","number":2,"amount":rubles(fee)?,"purpose_type":"standard"}));
            }
            Ok(Preview::Cyclops {
                jsonrpc: serde_json::to_vec(
                    &json!({"jsonrpc":"2.0","id":request,"method":"create_deal",
                "params":{"ext_key":id,"amount":rubles(gross)?,"payers":[{"virtual_account":payer,"amount":rubles(gross)?}],"recipients":recipients}}),
                )?,
            })
        }
        Destination::SberExecutor {
            nominal_account,
            payee,
            agreement,
        } => {
            ensure!(
                !nominal_account.is_nil() && !payee.is_nil() && text(agreement),
                "missing Sber agreement"
            );
            Ok(Preview::Sber {
                rq_uid: request,
                nominal_account_id: nominal_account,
                content: json!({
                    "data":{"title":format!("Сделка {id}"),"dealId":id,"payeeBeneficiaryId":payee},
                    "agreement":agreement
                }),
            })
        }
    }
}

impl Deal {
    fn validate(&self) -> Result<()> {
        validate_terms(self.id, self.gross, self.fee)?;
        let (a, b) = match self.binding {
            Binding::SberExecutor {
                nominal_account,
                payee,
            } => (nominal_account, payee),
            Binding::Cyclops {
                payer_virtual_account,
                bank_deal,
            } => (payer_virtual_account, bank_deal),
        };
        ensure!(!a.is_nil() && !b.is_nil(), "missing bank binding");
        Ok(())
    }

    pub fn inquiry(&self, request: Uuid) -> Result<Inquiry> {
        self.validate()?;
        ensure!(!request.is_nil(), "missing correlation");
        Ok(match self.binding {
            Binding::Cyclops { bank_deal, .. } => Inquiry::Cyclops {
                path: "/api/v1/cyclops/v2/jsonrpc",
                jsonrpc: serde_json::to_vec(
                    &json!({"jsonrpc":"2.0","method":"get_deal","id":request,"params":{"deal_id":bank_deal}}),
                )?,
            },
            Binding::SberExecutor {
                nominal_account, ..
            } => Inquiry::Sber {
                path: format!("/fintech/api/v1/secure-deals/deals/{}", self.id),
                rq_uid: request,
                nominal_account_id: nominal_account,
            },
        })
    }

    /// The caller supplies the same request ID and the binding used by its authenticated transport.
    /// On any error, preserve existing reservations and reconcile with the original bank.
    pub fn observe(
        &self,
        source: Binding,
        request: Uuid,
        http: u16,
        body: &[u8],
    ) -> Result<Observation> {
        self.validate()?;
        ensure!(
            source == self.binding
                && !request.is_nil()
                && http == 200
                && (1..=262_144).contains(&body.len()),
            "unknown response"
        );
        match source {
            Binding::Cyclops {
                payer_virtual_account,
                bank_deal,
            } => {
                let reply: Rpc = serde_json::from_slice(body)?;
                ensure!(
                    reply.jsonrpc == "2.0" && reply.id == request && reply.error.is_none(),
                    "unconfirmed RPC"
                );
                let d = reply
                    .result
                    .ok_or_else(|| anyhow::anyhow!("missing result"))?
                    .deal;
                ensure!(
                    d.id == bank_deal && d.ext_key == self.id && kopecks(&d.amount)? == self.gross,
                    "wrong deal"
                );
                ensure!(
                    d.payers.len() == 1
                        && d.payers[0].virtual_account == payer_virtual_account
                        && kopecks(&d.payers[0].amount)? == self.gross,
                    "wrong payer"
                );
                let expected = [
                    ("payment_contract", self.gross - self.fee),
                    ("commission", self.fee),
                ];
                ensure!(
                    d.recipients.len() == if self.fee == 0 { 1 } else { 2 },
                    "wrong recipient count"
                );
                for (i, (kind, amount)) in expected
                    .into_iter()
                    .enumerate()
                    .filter(|(_, (_, v))| *v > 0)
                {
                    let leg = d
                        .recipients
                        .iter()
                        .find(|r| r.number as usize == i + 1)
                        .ok_or_else(|| anyhow::anyhow!("missing leg"))?;
                    ensure!(
                        leg.kind == kind && kopecks(&leg.amount)? == amount,
                        "wrong recipient split"
                    );
                }
                Ok(match d.status.as_str() {
                    "new" | "in_process" => Observation::Pending,
                    "rejected" | "canceled_by_platform" => Observation::ReconcileCancellation,
                    "closed" => Observation::ReconcileCompletion,
                    _ => Observation::ManualReview,
                })
            }
            Binding::SberExecutor { payee, .. } => {
                let d: Sber = serde_json::from_slice(body)?;
                ensure!(
                    d.id == self.id && d.payee_beneficiary_id == payee,
                    "wrong Sber binding"
                );
                Ok(match (d.status.as_str(), d.total_amount) {
                    ("RUN", 0) => Observation::Pending,
                    ("RUN", v) if v == self.gross => Observation::Pending,
                    ("DONE", v) if v == self.gross => Observation::ReconcileCompletion,
                    _ => Observation::ManualReview,
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample(binding: Binding) -> Deal {
        Deal {
            id: Uuid::from_u128(1),
            gross: 10001,
            fee: 1500,
            binding,
        }
    }
    fn replay(d: &Deal, response: &Value) -> Result<Observation> {
        let id = Uuid::from_u128(42);
        match d.inquiry(id)? {
            Inquiry::Cyclops { jsonrpc, .. } => {
                let req: Value = serde_json::from_slice(&jsonrpc)?;
                assert_eq!(req["method"], "get_deal");
                assert_eq!(req["params"]["deal_id"], Uuid::from_u128(2).to_string());
            }
            Inquiry::Sber {
                path,
                rq_uid,
                nominal_account_id,
            } => {
                assert_eq!(path, format!("/fintech/api/v1/secure-deals/deals/{}", d.id));
                assert_eq!(rq_uid, id);
                assert_eq!(nominal_account_id, Uuid::from_u128(4));
            }
        }
        d.observe(d.binding, id, 200, &serde_json::to_vec(response)?)
    }
    #[test]
    fn cyclops_separates_closed_and_partial() {
        let bank_deal = Uuid::from_u128(2);
        let payer_virtual_account = Uuid::from_u128(3);
        let d = sample(Binding::Cyclops {
            bank_deal,
            payer_virtual_account,
        });
        let mut r = json!({"jsonrpc":"2.0","id":Uuid::from_u128(42),"result":{"deal":{
            "id":bank_deal,"ext_key":d.id,"status":"closed","amount":100.01,
            "payers":[{"virtual_account":payer_virtual_account,"amount":"100.01"}],
            "recipients":[{"number":2,"type":"commission","amount":15},{"number":1,"type":"payment_contract","amount":"85.01"}]
        }}});
        for _ in 0..2 {
            assert_eq!(replay(&d, &r).unwrap(), Observation::ReconcileCompletion)
        }
        for s in ["partial", "correction", "unexpected"] {
            r["result"]["deal"]["status"] = json!(s);
            assert_eq!(replay(&d, &r).unwrap(), Observation::ManualReview);
        }
        r["result"]["deal"]["recipients"][0]["amount"] = json!("15.01");
        assert!(replay(&d, &r).is_err());
        r["result"]["deal"]["recipients"][0]["amount"] = json!("15.00");
        r["id"] = json!(Uuid::nil());
        assert!(replay(&d, &r).is_err());
        assert!(
            replay(
                &d,
                &json!({"id":Uuid::from_u128(42),"jsonrpc":"2.0","error":{"code":4442}})
            )
            .is_err()
        );
    }
    #[test]
    fn sber_is_not_payment_evidence() {
        let payee = Uuid::from_u128(5);
        let d = sample(Binding::SberExecutor {
            nominal_account: Uuid::from_u128(4),
            payee,
        });
        let mut r =
            json!({"id":d.id,"payeeBeneficiaryId":payee,"status":"DONE","totalAmount":10001});
        assert_eq!(replay(&d, &r).unwrap(), Observation::ReconcileCompletion);
        r["totalAmount"] = json!(10000);
        assert_eq!(replay(&d, &r).unwrap(), Observation::ManualReview);
        r["payeeBeneficiaryId"] = json!(Uuid::nil());
        assert!(replay(&d, &r).is_err());
        assert!(d.observe(d.binding, Uuid::new_v4(), 504, b"").is_err());
        assert!(d.observe(d.binding, Uuid::new_v4(), 200, b"{").is_err());
    }
    #[test]
    fn preview_uses_stable_id_and_kopeck_split() {
        let id = Uuid::new_v4();
        let request = Uuid::new_v4();
        let payer = Uuid::new_v4();
        let dest = || Destination::Cyclops {
            payer,
            account: "40702810000000000001",
            bik: "044525225",
            name: "Тест",
            inn: "7707083893",
            purpose: "Тест без НДС",
        };
        assert!(preview(id, request, 100, 100, dest()).is_err());
        let Preview::Cyclops { jsonrpc } = preview(id, request, 10001, 1500, dest()).unwrap()
        else {
            panic!()
        };
        let v: Value = serde_json::from_slice(&jsonrpc).unwrap();
        assert_eq!(v["params"]["ext_key"], id.to_string());
        assert_eq!(v["params"]["recipients"][0]["amount"], json!(85.01));
        let Preview::Sber { content, .. } = preview(
            id,
            request,
            10001,
            1500,
            Destination::SberExecutor {
                nominal_account: Uuid::new_v4(),
                payee: payer,
                agreement: "test",
            },
        )
        .unwrap() else {
            panic!()
        };
        assert_eq!(content["data"]["dealId"], id.to_string());
        assert!(content.get("signature").is_none());
    }
}
