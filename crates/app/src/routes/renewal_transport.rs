//! HTTP contracts for the isolated recurring-payment rehearsal. No live credentials.
//! HTTP success means "submitted". It never grants access or settles a payment.
use super::bank_events::acquiring_token;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::net::SocketAddr;
use uuid::Uuid;

struct Sandbox {
    address: SocketAddr,
    client: reqwest::Client,
}
fn rub(k: i64) -> Result<String> {
    ensure!((1..=10_000_000_000).contains(&k), "invalid amount");
    Ok(format!("{}.{:02}", k / 100, k % 100))
}
impl Sandbox {
    fn new(address: SocketAddr) -> Result<Self> {
        ensure!(address.ip().is_loopback());
        Ok(Self {
            address,
            client: reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(std::time::Duration::from_secs(5))
                .build()?,
        })
    }
    fn post(&self, path: &str) -> reqwest::RequestBuilder {
        self.client.post(format!("http://{}{}", self.address, path))
    }
    async fn tbank(&self, path: &str, mut body: Value) -> Result<Value> {
        body["TerminalKey"] = json!("fixtureDEMO");
        body["Token"] = json!(acquiring_token(&body, "fixture".into()).context("signature")?);
        let v: Value = self
            .post(path)
            .json(&body)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        ensure!(v["Success"] == true && v["ErrorCode"] == "0" && v["TerminalKey"] == "fixtureDEMO");
        Ok(v)
    }
    async fn submit(
        &self,
        provider: &str,
        invoice: Uuid,
        key: Uuid,
        buyer: Uuid,
        token: &str,
        k: i64,
    ) -> Result<()> {
        ensure!(
            !token.is_empty()
                && token.len() <= 256
                && token
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        );
        let money = rub(k)?;
        let amount: Value = serde_json::from_str(&money)?;
        let id = invoice.to_string();
        let reply:Value=match provider {
            "cloudpayments"=>self.post("/payments/tokens/charge").basic_auth("fixture",Some("fixture")).header("X-Request-ID",key.to_string())
                .json(&json!({"Amount":amount,"Currency":"RUB","AccountId":buyer,"Token":token,"InvoiceId":id})),
            "yookassa"=>self.post("/v3/payments").basic_auth("fixture",Some("fixture")).header("Idempotence-Key",key.to_string())
                .json(&json!({"amount":{"value":money,"currency":"RUB"},"payment_method_id":token,"capture":true,"metadata":{"invoice_id":id}})),
            "tochka"=>self.post(&format!("/acquiring/v1.0/subscriptions/{token}/charge")).bearer_auth("fixture")
                .json(&json!({"Data":{"amount":amount}})),
            "tbank"=>{
                let rebill=token.parse::<u64>()?;
                ensure!(rebill>0);
                let init=self.tbank("/v2/Init",json!({"Amount":k,"OrderId":id,"CustomerKey":buyer,"Description":"Продление подписки"})).await?;
                ensure!(init["OrderId"]==id && init["Amount"]==k);
                let payment=init["PaymentId"].as_str().filter(|s|!s.is_empty()).context("payment")?;
                let charged=self.tbank("/v2/Charge",json!({"PaymentId":payment,"RebillId":rebill})).await?;
                ensure!(charged["PaymentId"]==payment && charged["Amount"]==k && charged["OrderId"]==id && charged["Status"]=="CONFIRMED");
                return Ok(());
            },
            _=>anyhow::bail!("unsupported provider")
        }.send().await?.error_for_status()?.json().await?;
        ensure!(
            match provider {
                "cloudpayments" =>
                    reply["Success"] == true
                        && reply["Model"]["InvoiceId"] == id
                        && reply["Model"]["Amount"] == amount
                        && reply["Model"]["Currency"] == "RUB"
                        && reply["Model"]["TransactionId"].as_u64().is_some(),
                "yookassa" =>
                    reply["metadata"]["invoice_id"] == id
                        && reply["amount"]["value"] == money
                        && reply["amount"]["currency"] == "RUB"
                        && reply["id"].as_str().is_some_and(|s| !s.is_empty())
                        && matches!(reply["status"].as_str(), Some("pending" | "succeeded")),
                "tochka" => reply["Data"]["operationId"]
                    .as_str()
                    .is_some_and(|s| !s.is_empty()),
                _ => false,
            },
            "unverified payment response"
        );
        Ok(())
    }
    async fn receipt(
        &self,
        key: Uuid,
        invoice: Uuid,
        lines: &Value,
        electronic: i64,
        offset: i64,
    ) -> Result<()> {
        let mut items = vec![];
        let mut total = 0i64;
        ensure!((electronic == 0 && offset > 0) || (offset == 0 && electronic > 0));
        for line in lines.as_array().context("lines")? {
            let k = line["amount_kopecks"].as_i64().context("price")?;
            let price: Value = serde_json::from_str(&rub(k)?)?;
            let label = line["label"].as_str().context("label")?;
            ensure!(!label.trim().is_empty() && label.chars().count() <= 128);
            let method = line["method"].as_i64().context("method")?;
            let object = line["object"].as_i64().context("object")?;
            ensure!(matches!(
                (offset > 0, object, method),
                (true, 4, 4) | (false, 4, 1) | (false, 9, 4)
            ));
            total = total.checked_add(k).context("sum")?;
            items.push(json!({"label":label,"price":price,"amount":price,"quantity":1,"vat":null,"method":method,"object":object}));
        }
        ensure!(total == electronic + offset);
        let sum: Value = serde_json::from_str(&rub(total)?)?;
        let amounts = if offset > 0 {
            json!({"advancePayment":sum,"electronic":0})
        } else {
            json!({"electronic":sum})
        };
        let reply:Value=self.post("/kkt/receipt").basic_auth("fixture",Some("fixture")).header("X-Request-ID",key.to_string())
            .json(&json!({"Inn":"0000000000","Type":"Income","InvoiceId":invoice,"CustomerReceipt":{"Items":items,"taxationSystem":1,"email":"fixture@example.invalid","amounts":amounts}}))
            .send().await?.error_for_status()?.json().await?;
        ensure!(
            reply["Success"] == true
                && reply["Model"]["Id"].as_str().is_some_and(|s| !s.is_empty())
        );
        Ok(())
    }
}
async fn mock_server(
    invoice: Uuid,
    buyer: Uuid,
    key: Uuid,
) -> Result<(Sandbox, tokio::task::JoinHandle<()>)> {
    use axum::{
        Json, Router,
        http::{HeaderMap, Uri},
        routing::post,
    };

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let bank = Sandbox::new(listener.local_addr()?)?;
    let app=Router::new().route("/{*path}",post(move|uri:Uri,h:HeaderMap,Json(b):Json<Value>|async move{
        Json(match uri.path(){
        "/payments/tokens/charge" if b["AccountId"]==buyer.to_string() && b["Token"]=="42" && h["x-request-id"]==key.to_string()=>json!({"Success":true,"Model":{"InvoiceId":invoice,"Amount":100.01,"Currency":"RUB","TransactionId":12}}),
        "/v3/payments" if h["idempotence-key"]==key.to_string() && b["payment_method_id"]=="42" && b["amount"]["value"]=="100.01"=>json!({"status":"succeeded","id":"fake","metadata":b["metadata"],"amount":b["amount"]}),
        "/acquiring/v1.0/subscriptions/42/charge" if b["Data"]["amount"]==100.01=>json!({"Data":{"operationId":"fixture"}}),
        "/v2/Init"|"/v2/Charge" if b["Token"]==acquiring_token(&b,"fixture".into()).unwrap() && (b["Amount"]==10001||b["RebillId"]==42)=>json!({"TerminalKey":"fixtureDEMO","Success":true,"ErrorCode":"0","PaymentId":"7","OrderId":invoice,"Amount":10001,"Status":"CONFIRMED"}),
        "/kkt/receipt" if h.contains_key("x-request-id") && (b["CustomerReceipt"]["amounts"]["advancePayment"]==30.01||b["CustomerReceipt"]["amounts"]["electronic"]==100.01)=>json!({"Success":true,"Model":{"Id":"fixture"}}),
        _=>json!({"Success":false})})
    }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Ok((bank, server))
}
#[tokio::test]
async fn provider_contracts() -> Result<()> {
    let invoice = Uuid::new_v4();
    let buyer = Uuid::new_v4();
    let key = Uuid::new_v4();
    let (bank, server) = mock_server(invoice, buyer, key).await?;
    for p in ["cloudpayments", "tbank", "tochka", "yookassa"] {
        bank.submit(p, invoice, key, buyer, "42", 10001).await?;
        assert!(
            bank.submit(p, invoice, key, buyer, "42", 10002)
                .await
                .is_err()
        );
    }
    let sale = json!([{"label":"Право","amount_kopecks":7000,"object":9,"method":4},{"label":"Поддержка","amount_kopecks":3001,"object":4,"method":1}]);
    bank.receipt(key, invoice, &sale, 10001, 0).await?;
    let offset = json!([{"label":"Поддержка","amount_kopecks":3001,"object":4,"method":4}]);
    bank.receipt(Uuid::new_v4(), invoice, &offset, 0, 3001)
        .await?;
    assert!(bank.receipt(key, invoice, &offset, 3001, 0).await.is_err());
    server.abort();
    Ok(())
}

#[tokio::test]
#[ignore = "disposable PostgreSQL only"]
async fn recurring_roundtrip() -> Result<()> {
    use crate::services::{oauth_secret, subscriptions::apply_verified_renewal};
    ensure!(std::env::var("RENEWAL_FIXTURE").as_deref() == Ok("1"));
    let cfg = crate::config::AppConfig::from_env()?;
    ensure!(
        cfg.database_url
            .starts_with("postgres://postgres:fixture@127.0.0.1:")
    );
    let pool = sqlx::PgPool::connect(&cfg.database_url).await?;
    for provider in ["cloudpayments", "tbank", "tochka", "yookassa"] {
        let mut tx = pool.begin().await?;
        let (module, seller): (Uuid, Uuid) =
            sqlx::query_as("SELECT id,seller_id FROM modules LIMIT 1")
                .fetch_one(&mut *tx)
                .await?;
        let buyer: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE id<>$1 LIMIT 1")
            .bind(seller)
            .fetch_one(&mut *tx)
            .await?;
        sqlx::query("INSERT INTO seller_profiles(user_id,public_brand_name,tax_regime,legal_type,legal_name,verified_at,selling_state)
        VALUES($1,'Fixture','usn_no_vat','ip','Fixture',now(),'active') ON CONFLICT DO NOTHING").bind(seller).execute(&mut *tx).await?;
        let plan:Uuid=sqlx::query_scalar("INSERT INTO module_subscription_plans(module_id,seller_id,code,title,billing_model,interval_unit,price_kopecks,support_kopecks,support_schedule)
        VALUES($1,$2,uuidv7()::text,'Fixture','updates_support','monthly',10001,3001,'period') RETURNING id").bind(module).bind(seller).fetch_one(&mut *tx).await?;
        let context = format!("renewal/{provider}/{buyer}/{plan}");
        let ciphertext = oauth_secret::seal(b"42", &context)?;
        let sub:Uuid=sqlx::query_scalar("INSERT INTO module_subscriptions(plan_id,module_id,seller_id,buyer_id,payment_provider,price_kopecks,
            current_period_start,current_period_end,next_charge_at,auto_renew,mandate_at,mandate_amount,mandate_interval,payment_token_cipher)
            VALUES($1,$2,$3,$4,$5,10001,now()-interval '1 month',now(),now(),true,now(),10001,'monthly',$6) RETURNING id")
            .bind(plan).bind(module).bind(seller).bind(buyer).bind(provider).bind(ciphertext).fetch_one(&mut *tx).await?;
        let invoice:Uuid=sqlx::query_scalar("INSERT INTO subscription_invoices(subscription_id,cycle_number,amount_kopecks,provider,period_start,period_end,receipt_lines)
            VALUES($1,1,10001,$2,now(),now()+interval '1 month',subscription_lines('Модуль','updates_support',10001,3001,now(),now()+interval '1 month')) RETURNING id")
            .bind(sub).bind(provider).fetch_one(&mut *tx).await?;
        let key: Uuid = sqlx::query_scalar("SELECT claim_renewal($1)")
            .bind(invoice)
            .fetch_one(&mut *tx)
            .await?;
        let encrypted: Vec<u8> =
            sqlx::query_scalar("SELECT payment_token_cipher FROM module_subscriptions WHERE id=$1")
                .bind(sub)
                .fetch_one(&mut *tx)
                .await?;
        let decoded = oauth_secret::open(&encrypted, &context)?;
        let (bank, server) = mock_server(invoice, buyer, key).await?;
        bank.submit(
            provider,
            invoice,
            key,
            buyer,
            std::str::from_utf8(&decoded)?,
            10001,
        )
        .await?;
        // Simulate separately reconciled evidence. Never trust a browser result.
        let reference = format!("mock-{key}");
        ensure!(
            apply_verified_renewal(&mut tx, invoice, provider, &reference, 10001, "RUB").await?
        );
        ensure!(
            !apply_verified_renewal(&mut tx, invoice, provider, &reference, 10001, "RUB").await?
        );
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM renewal_payments WHERE invoice_id=$1 AND gross=10001",
        )
        .bind(invoice)
        .fetch_one(&mut *tx)
        .await?;
        ensure!(count == 1);
        for kind in ["income", "support_offset"] {
            if kind == "support_offset" {
                // Advance only the fixture's service deadline, then supply the service evidence.
                sqlx::query("UPDATE subscription_receipt_jobs SET due_at=now() WHERE invoice_id=$1 AND kind='support_offset'").bind(invoice).execute(&mut *tx).await?;
                sqlx::query("SELECT attest_service($1,1,'test-service-act')")
                    .bind(invoice)
                    .execute(&mut *tx)
                    .await?;
            }
            let (lines,electronic,offset):(Value,i64,i64)=sqlx::query_as("SELECT lines,electronic_kopecks,offset_kopecks FROM subscription_receipt_jobs WHERE invoice_id=$1 AND kind=$2 AND state='pending'").bind(invoice).bind(kind).fetch_one(&mut *tx).await?;
            let document = Uuid::new_v4();
            bank.receipt(document, invoice, &lines, electronic, offset)
                .await?;
            sqlx::query("UPDATE subscription_receipt_jobs SET state='issued',provider_document_id=$3 WHERE invoice_id=$1 AND kind=$2")
                .bind(invoice).bind(kind).bind(document.to_string()).execute(&mut *tx).await?;
        }
        tx.rollback().await?;
        server.abort();
    }
    Ok(())
}
