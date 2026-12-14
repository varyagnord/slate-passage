use std::time::Duration;

use reqwest::Method;
use serde_json::{Value, json};
use sqlx::types::Json;
use uuid::Uuid;

use super::{
    Billing, Client, Company, Failure, Mode, Settings, decimal, kopecks, queue_document, string,
};
use crate::{routes::cloud_checkout, state::AppState};

pub async fn run(state: AppState) {
    loop {
        if let Err(error) = tick(&state).await {
            tracing::warn!(%error,"Elba worker paused due to an internal error");
        }
        tokio::time::sleep(Duration::from_secs(8)).await;
    }
}

async fn tick(state: &AppState) -> anyhow::Result<()> {
    let Some((settings, key)) = super::stored(state).await? else {
        return Ok(());
    };
    if settings.bills == Mode::Off
        && settings.card_closing == Mode::Off
        && settings.bank_closing == Mode::Off
    {
        let pending: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM business_orders b JOIN orders o ON o.id=b.order_id
              JOIN elba_documents d ON d.order_id=b.order_id
              WHERE o.provider='bank_invoice' AND d.kind='bill' AND d.status='issued')",
        )
        .fetch_one(&state.db)
        .await?;
        if !pending {
            return Ok(());
        }
    }
    let client = Client::new(super::unseal(&key)?)?;
    anyhow::ensure!(settings.test == client.test, "Elba environment changed");
    if settings.can_invoice() || sqlx::query_scalar::<_,bool>(
        "SELECT EXISTS(SELECT 1 FROM elba_documents WHERE kind='bill' AND status='issued' AND organization_id=$1)"
    ).bind(&settings.organization).fetch_one(&state.db).await? {
        let sync_due:bool=sqlx::query_scalar(
            "SELECT coalesce(last_sync_at<now()-interval '30 seconds',true) FROM elba_settings"
        ).fetch_one(&state.db).await?;
        if sync_due {
            let error=match sync(&state,&settings,&client).await {
                Ok(())=>None,
                Err(_)=>Some("Эльба не подтвердила обмен. Повторим автоматически."),
            };
            sqlx::query("UPDATE elba_settings SET last_sync_at=now(),last_sync_error=$1 WHERE config->>'organization'=$2")
                .bind(error).bind(&settings.organization).execute(&state.db).await?;
        }
    }
    queue_closings(state, &settings).await?;
    sqlx::query(
        "UPDATE elba_documents SET status='review',detail='Исход отправки неизвестен. Сверьте номер документа в Эльбе.',updated_at=now()
         WHERE status='sending' AND updated_at < now()-interval '6 minutes'"
    ).execute(&state.db).await?;
    if let Some(job) = claim(state, &settings).await? {
        let result = process(state, &client, &job).await;
        let (status, detail, id) = match result {
            Ok(id) => ("issued", "", Some(id)),
            Err(Failure::Unknown) => (
                "review",
                "Исход запроса неизвестен. Сверьте номер документа в Эльбе.",
                None,
            ),
            Err(Failure::Rejected(code)) if code.as_u16() == 429 => (
                "queued",
                "Эльба ограничила частоту запросов. Повторим автоматически.",
                None,
            ),
            Err(Failure::Rejected(_)) => (
                "failed",
                "Эльба отклонила запрос. Проверьте подключение и реквизиты.",
                None,
            ),
        };
        sqlx::query(
            "UPDATE elba_documents SET status=$2,detail=$3,provider_id=$4,updated_at=now()
                    WHERE id=$1 AND status='sending'",
        )
        .bind(job.id)
        .bind(status)
        .bind(detail)
        .bind(id)
        .execute(&state.db)
        .await?;
    }
    Ok(())
}

#[derive(sqlx::FromRow)]
struct Job {
    id: Uuid,
    order_id: Uuid,
    organization_id: String,
    kind: String,
    document_number: String,
    buyer_data: Json<Company>,
    billing_snapshot: Json<Billing>,
    contractor_id: Option<String>,
    unit: i64,
    qty: i32,
    date: String,
    order_date: String,
    bill_number: Option<String>,
}

async fn claim(state: &AppState, settings: &Settings) -> sqlx::Result<Option<Job>> {
    sqlx::query_as(
        "WITH job AS (
           SELECT d.id FROM elba_documents d JOIN business_orders b ON b.order_id=d.order_id
           JOIN orders o ON o.id=d.order_id
           WHERE d.status='queued' AND b.is_test=$1 AND d.organization_id=$2
             AND (d.detail='' OR d.updated_at<=now()-interval '60 seconds')
             AND (
                 (d.kind='bill' AND $3<>'off' AND o.status='pending' AND b.expires_at>now())
                 OR (d.kind<>'bill' AND o.status='paid' AND b.reconciliation<>'review'
                   AND CASE WHEN o.provider='bank_invoice' THEN $4<>'off' ELSE $5<>'off' END
                   AND NOT EXISTS(SELECT 1 FROM cloudpayments_orders p WHERE p.order_id=o.id AND p.refunded_kopecks>0)
                   AND NOT EXISTS(SELECT 1 FROM order_items i JOIN marketplace_activation_events a ON a.item_id=i.id
                                  WHERE i.order_id=o.id AND a.kind='grant' AND a.delivered_at IS NULL))
             )
           ORDER BY d.updated_at,d.id LIMIT 1 FOR UPDATE OF d SKIP LOCKED
         ), taken AS (
           UPDATE elba_documents d SET status='sending',updated_at=now() FROM job WHERE d.id=job.id RETURNING d.*
         )
         SELECT d.id,d.order_id,d.organization_id,d.kind,d.document_number,b.buyer_data,b.billing_snapshot,
            b.contractor_id,i.unit_price_kopecks AS unit,i.qty,
            to_char(coalesce(o.paid_at,now()) AT TIME ZONE 'Europe/Moscow','YYYY-MM-DD') AS date,
            to_char(o.created_at AT TIME ZONE 'Europe/Moscow','YYYY-MM-DD') AS order_date,
            (SELECT bill.document_number FROM elba_documents bill WHERE bill.order_id=o.id AND bill.kind='bill' AND bill.status='issued') AS bill_number
         FROM taken d JOIN business_orders b ON b.order_id=d.order_id
         JOIN orders o ON o.id=d.order_id JOIN order_items i ON i.order_id=o.id"
    ).bind(settings.test).bind(&settings.organization).bind(settings.bills.as_str())
        .bind(settings.bank_closing.as_str()).bind(settings.card_closing.as_str()).fetch_optional(&state.db).await
}

async fn queue_closings(state: &AppState, settings: &Settings) -> sqlx::Result<()> {
    if settings.bank_closing == Mode::Off && settings.card_closing == Mode::Off {
        return Ok(());
    }
    let mut tx = state.db.begin().await?;
    let orders:Vec<(Uuid,String,String)>=sqlx::query_as(
        "SELECT o.id,o.provider,b.billing_snapshot->>'close_kind'
         FROM business_orders b JOIN orders o ON o.id=b.order_id WHERE o.status='paid' AND b.is_test=$1
           AND b.organization_id=$2 AND b.reconciliation<>'review'
           AND CASE WHEN o.provider='bank_invoice' THEN $3::boolean ELSE $4::boolean END
           AND NOT EXISTS (SELECT 1 FROM elba_documents d WHERE d.order_id=o.id AND d.kind<>'bill')
           AND NOT EXISTS(SELECT 1 FROM cloudpayments_orders p WHERE p.order_id=o.id AND p.refunded_kopecks>0)
           AND NOT EXISTS (SELECT 1 FROM order_items i JOIN marketplace_activation_events a ON a.item_id=i.id
             WHERE i.order_id=o.id AND a.kind='grant' AND a.delivered_at IS NULL)
         ORDER BY o.paid_at,o.id LIMIT 30 FOR UPDATE OF o SKIP LOCKED"
    ).bind(settings.test).bind(&settings.organization)
        .bind(settings.bank_closing!=Mode::Off).bind(settings.card_closing!=Mode::Off)
        .fetch_all(&mut *tx).await?;
    for (id, provider, kind) in orders {
        let mode = if provider == "bank_invoice" {
            settings.bank_closing
        } else {
            settings.card_closing
        };
        queue_document(&mut tx, id, &settings.organization, &kind, mode).await?;
    }
    tx.commit().await
}

async fn process(state: &AppState, client: &Client, job: &Job) -> Result<String, Failure> {
    let company = &job.buyer_data.0;
    let billing = &job.billing_snapshot.0;
    let org = &job.organization_id;
    let contractor = if let Some(id) = &job.contractor_id {
        id.clone()
    } else {
        let id = find_contractor(client, org, company).await?;
        sqlx::query("UPDATE business_orders SET contractor_id=$2 WHERE order_id=$1 AND contractor_id IS NULL")
            .bind(job.order_id).bind(&id).execute(&state.db).await.map_err(|_|Failure::Unknown)?;
        id
    };
    let mut row = json!({"productName":billing.label,"unitName":"шт","quantity":job.qty,
                       "price":decimal(job.unit),"ndsRate":billing.vat});
    let (path, template) = match job.kind.as_str() {
        "bill" => ("bills", &billing.bill_template),
        "act" => ("acts", &billing.act_template),
        "upd1" | "upd2" => ("universal-transfer-documents", &billing.act_template),
        _ => return Err(Failure::Unknown),
    };
    let mut payload = json!({"number":job.document_number,"date":job.date,
        "bankAccountId":billing.bank.id,"contractorId":contractor,
        "sumsWithNDS":billing.vat!="withoutNds","withDiscount":false});
    if path == "universal-transfer-documents" {
        payload["status"] = json!(if job.kind == "upd1" {
            "status1"
        } else {
            "status2"
        });
        row["productType"] = json!("service");
    } else {
        payload["withNDS"] = json!(billing.vat != "withoutNds");
        if !template.is_empty() {
            payload["templateId"] = json!(template);
        }
    }
    let comment = if billing.sale_legal_model == "sublicense_platform" {
        format!(
            "Заказ Мир OpenCart {} · Сублицензия от имени ООО «АЛЬФА - ИТ» (ст. 1238 ГК РФ)",
            job.order_id
        )
    } else if billing.is_agent_sale && !billing.seller_inn.is_empty() {
        format!(
            "Заказ Мир OpenCart {} · Агентская продажа за принципала {} (ИНН {})",
            job.order_id,
            if billing.seller_name.is_empty() {
                "разработчик"
            } else {
                &billing.seller_name
            },
            billing.seller_inn
        )
    } else {
        format!(
            "Заказ Мир OpenCart {} · Прямая продажа ООО «АЛЬФА - ИТ»",
            job.order_id
        )
    };
    payload["comment"] = json!(comment);
    if path != "bills" {
        payload["reasonName"] = json!(if job.bill_number.is_some() {
            "Счёт"
        } else {
            "Заказ Мир OpenCart"
        });
        payload["reasonNumber"] = json!(
            job.bill_number
                .clone()
                .unwrap_or_else(|| job.order_id.to_string())
        );
        payload["reasonDate"] = json!(job.order_date);
    }
    payload["warehouseItems"] = json!([row]);
    let response = client
        .org(Method::POST, org, &[path], Some(payload))
        .await?;
    extract_id(&response)
}

async fn find_contractor(client: &Client, org: &str, company: &Company) -> Result<String, Failure> {
    let mut filter = json!({"inn":company.inn});
    if !company.kpp.is_empty() {
        filter["kpp"] = json!(company.kpp.clone());
    }
    let mut result = client
        .org(
            Method::POST,
            org,
            &["contractors", "search"],
            Some(json!({"offset":0,"limit":20,"filter":filter})),
        )
        .await?;
    if result["contractors"].as_array().is_none() {
        let task = extract_id(&result)?;
        for _ in 0..5 {
            let state = client
                .request(Method::GET, &["long-running-tasks", &task], &[], None)
                .await?;
            match state["status"].as_str() {
                Some("completed") => {
                    result = state["result"].clone();
                    break;
                }
                Some("inProcess") => tokio::time::sleep(Duration::from_millis(500)).await,
                _ => return Err(Failure::Unknown),
            }
        }
    }
    let rows = result["contractors"].as_array().ok_or(Failure::Unknown)?;
    let matches: Vec<_> = rows
        .iter()
        .filter(|row| {
            row["inn"] == company.inn && (company.kpp.is_empty() || row["kpp"] == company.kpp)
        })
        .collect();
    if let [row] = matches.as_slice() {
        return extract_id(row);
    }
    if !matches.is_empty() {
        return Err(Failure::Unknown);
    }
    let mut data = json!({"name":company.name,"inn":company.inn,"address":company.address});
    if !company.kpp.is_empty() {
        data["kpp"] = json!(company.kpp);
    }
    extract_id(
        &client
            .org(Method::POST, org, &["contractors"], Some(data))
            .await?,
    )
}

fn extract_id(value: &Value) -> Result<String, Failure> {
    let id = string(value, "id");
    if Uuid::parse_str(&id).is_ok() {
        Ok(id)
    } else {
        Err(Failure::Unknown)
    }
}

async fn sync(state: &AppState, settings: &Settings, client: &Client) -> anyhow::Result<()> {
    let offset: i64 = sqlx::query_scalar("SELECT news_offset FROM elba_settings")
        .fetch_one(&state.db)
        .await?;
    let events = client
        .request(
            Method::GET,
            &["organizations", &settings.organization, "document-news"],
            &[("offset", offset.to_string()), ("limit", "100".into())],
            None,
        )
        .await
        .map_err(|_| anyhow::anyhow!("Elba document updates unavailable"))?;
    let events = events["news"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("Elba updates were malformed"))?;
    let next = events
        .iter()
        .filter_map(|row| row["id"].as_i64())
        .max()
        .unwrap_or(offset);
    let mut tx = state.db.begin().await?;
    for row in events {
        if row["newsType"] != "billPaymentNews" {
            continue;
        }
        let Some(id) = row["id"].as_i64().filter(|id| *id > offset) else {
            continue;
        };
        let content = &row["newsContent"];
        let Some(bill) = content["billId"]
            .as_str()
            .filter(|id| Uuid::parse_str(id).is_ok())
        else {
            continue;
        };
        sqlx::query(
            "INSERT INTO elba_bank_updates(organization_id,bill_id,event_id,data)
           VALUES($1,$2,$3,$4) ON CONFLICT(organization_id,bill_id) DO UPDATE SET
             revision=elba_bank_updates.revision+1,event_id=excluded.event_id,data=excluded.data,processed=false,retry_after=now()
           WHERE elba_bank_updates.event_id<excluded.event_id",
        )
        .bind(&settings.organization)
        .bind(bill)
        .bind(id)
        .bind(content)
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query("UPDATE elba_settings SET news_offset=greatest(news_offset,$1) WHERE config->>'organization'=$2")
        .bind(next).bind(&settings.organization).execute(&mut *tx).await?;
    tx.commit().await?;
    // Recover updates acknowledged before a beneficiary credit became visible.
    sqlx::query("UPDATE elba_bank_updates u SET processed=false,revision=revision+1,retry_after=now()
        FROM elba_documents d JOIN orders o ON o.id=d.order_id JOIN business_orders b ON b.order_id=o.id
        JOIN payout_nominal_credits c ON c.order_id=o.id
        WHERE u.processed AND u.organization_id=$1 AND d.organization_id=u.organization_id AND d.provider_id=u.bill_id
        AND d.kind='bill' AND o.status='pending' AND b.reconciliation_reason LIKE 'Сверьте поступление%' AND u.retry_after<=now()")
        .bind(&settings.organization).execute(&state.db).await?;
    let pending:Vec<(String,i64,Value,i64)>=sqlx::query_as(
        "SELECT u.bill_id,u.event_id,u.data,u.revision FROM elba_bank_updates u
         JOIN elba_documents d ON d.organization_id=u.organization_id AND d.provider_id=u.bill_id AND d.kind='bill'
         WHERE u.organization_id=$1 AND NOT u.processed AND u.retry_after<=now() AND d.status='issued'
         ORDER BY u.event_id LIMIT 20"
    ).bind(&settings.organization).fetch_all(&state.db).await?;
    let mut had_error = false;
    for (bill, event, content, revision) in pending {
        let processed = reconcile(state, settings, client, &bill, &content, false)
            .await
            .is_ok();
        had_error |= !processed;
        sqlx::query(
            "UPDATE elba_bank_updates SET processed=$4,retry_after=now()+interval '60 seconds'
                      WHERE organization_id=$1 AND bill_id=$2 AND event_id=$3 AND revision=$5",
        )
        .bind(&settings.organization)
        .bind(bill)
        .bind(event)
        .bind(processed)
        .bind(revision)
        .execute(&state.db)
        .await?;
    }
    anyhow::ensure!(!had_error, "Pending Elba bill confirmations");
    Ok(())
}

pub async fn recheck_order(
    state: &AppState,
    order: Uuid,
    approve_late: bool,
) -> anyhow::Result<()> {
    let (settings, key) = super::stored(state)
        .await?
        .ok_or_else(|| anyhow::anyhow!("Elba is disconnected"))?;
    let client = Client::new(super::unseal(&key)?)?;
    anyhow::ensure!(settings.test == client.test);
    let (bill, update): (String, Value) = sqlx::query_as(
        "SELECT d.provider_id,u.data FROM elba_documents d JOIN elba_bank_updates u
         ON u.organization_id=d.organization_id AND u.bill_id=d.provider_id
         WHERE d.order_id=$1 AND d.organization_id=$2 AND d.kind='bill' AND d.status='issued'",
    )
    .bind(order)
    .bind(&settings.organization)
    .fetch_one(&state.db)
    .await?;
    reconcile(state, &settings, &client, &bill, &update, approve_late).await
}

async fn reconcile(
    state: &AppState,
    settings: &Settings,
    client: &Client,
    bill: &str,
    update: &Value,
    approve_late: bool,
) -> anyhow::Result<()> {
    let Some(id)=sqlx::query_scalar::<_,Uuid>(
        "SELECT order_id FROM elba_documents WHERE organization_id=$1 AND provider_id=$2 AND kind='bill' AND status='issued'"
    ).bind(&settings.organization).bind(bill).fetch_optional(&state.db).await? else {return Ok(())};
    let captured = kopecks(&update["relatedPaymentsSum"]);
    let expected = kopecks(&update["billSum"]);
    let fresh = client
        .org(Method::GET, &settings.organization, &["bills", bill], None)
        .await
        .map_err(|_| anyhow::anyhow!("Elba bill verification unavailable"))?;
    let mut tx = state.db.begin().await?;
    let row:(i64,String,bool,bool,String)=sqlx::query_as(
        "SELECT o.total_kopecks,o.status,b.is_test,b.expires_at<=now(),d.document_number
         FROM orders o JOIN business_orders b ON b.order_id=o.id JOIN elba_documents d ON d.order_id=o.id AND d.kind='bill'
         WHERE o.id=$1 AND o.provider='bank_invoice' AND b.organization_id=$2 FOR UPDATE OF o,b"
    ).bind(id).bind(&settings.organization).fetch_one(&mut *tx).await?;
    if row.2 != settings.test {
        tx.rollback().await?;
        return Ok(());
    }
    let identity_matches = fresh["id"] == bill && fresh["number"] == row.4;
    let amount_matches = expected == Some(row.0) && captured == Some(row.0);
    let paid = fresh["status"] == "paid" && update["billStatus"] == "paid";
    let awaiting_beneficiary:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM payout_order_routes r WHERE r.order_id=$1 AND r.mode='nominal'
        AND NOT EXISTS(SELECT FROM payout_nominal_credits c WHERE c.order_id=r.order_id AND c.account_id=r.account_id AND c.beneficiary_ref=r.beneficiary_ref AND c.amount=$2))")
        .bind(id).bind(row.0).fetch_one(&mut *tx).await?;
    let confirmed =
        !awaiting_beneficiary && identity_matches && paid && amount_matches && (!row.3 || row.1 == "paid" || approve_late);
    let needs_npd_statement = row.1=="pending" && sqlx::query_scalar::<_,bool>(
        "SELECT EXISTS(SELECT FROM npd_orders WHERE order_id=$1 AND kind='b2b_entity')")
        .bind(id).fetch_one(&mut *tx).await?;
    let (marker, reason) = if confirmed && needs_npd_statement {
        ("review","Сверьте поступление по счёту и ИНН покупателя в реестре НПД.")
    } else if confirmed && matches!(row.1.as_str(), "pending" | "paid") {
        ("verified", "")
    } else if awaiting_beneficiary && paid && amount_matches && identity_matches {
        ("review","Сверьте поступление с выпиской по номинальному счёту и реестром бенефициара в разделе «Банки и выплаты».")
    } else if identity_matches
        && row.1 == "pending"
        && !row.3
        && !paid
        && expected == Some(row.0)
        && captured.is_some_and(|sum| sum > 0 && sum < row.0)
        && fresh["status"] == "partiallyPaid"
    {
        ("partial", "Ожидается оставшаяся сумма по счёту.")
    } else if identity_matches
        && row.1 == "pending"
        && !row.3
        && !paid
        && expected == Some(row.0)
        && captured == Some(0)
        && fresh["status"] == "notPaid"
    {
        ("waiting", "")
    } else {
        (
            "review",
            "Проверьте сумму, состояние счёта и дату банковского платежа.",
        )
    };
    sqlx::query("UPDATE business_orders SET amount_received=coalesce($2,amount_received),reconciliation=$3,reconciliation_reason=$4 WHERE order_id=$1")
        .bind(id).bind(captured).bind(marker).bind(reason).execute(&mut *tx).await?;
    if marker == "verified" && row.1 == "pending" {
        cloud_checkout::complete_payment(
            state,
            &mut tx,
            id,
            &format!("elba:{bill}"),
            row.2,
            "not_required",
        )
        .await?;
    }
    tx.commit().await?;
    if marker == "verified" && row.1 == "pending" {
        state.chat_hub.publish_order(
            id,
            crate::services::chat_hub::OrderEvent::StatusChanged {
                order_id: id.to_string(),
                status: "paid".into(),
                paid: true,
                receipt_pending: false,
                activation: String::new(),
            },
        );
    }
    Ok(())
}

#[cfg(test)]
mod payout_fixture {
    use super::*;
    use axum::{Json as Reply, Router, routing::get};
    // Invoked by the browser harness against its disposable database only.
    #[tokio::test]
    #[ignore = "requires check-payouts.mjs fixture"]
    async fn deliver_bank_news() -> anyhow::Result<()> {
        let url=std::env::var("PAYOUT_FIXTURE_DATABASE_URL")?;
        let bill=Uuid::parse_str(&std::env::var("PAYOUT_FIXTURE_BILL")?)?.to_string();
        let db=sqlx::PgPool::connect(&url).await?;
        let number:String=sqlx::query_scalar("SELECT document_number FROM elba_documents WHERE organization_id='fixture' AND provider_id=$1").bind(&bill).fetch_one(&db).await?;
        let mut config=crate::config::AppConfig::from_env()?;
        config.database_url=url;
        let state=AppState::new(db,config)?;
        let news=json!({"news":[{"id":std::env::var("PAYOUT_FIXTURE_EVENT")?.parse::<i64>()?,"newsType":"billPaymentNews",
            "newsContent":{"billId":bill,"billStatus":"paid","billSum":4000,"relatedPaymentsSum":4000}}]});
        let detail=json!({"id":bill,"number":number,"status":"paid"});
        let app=Router::new().route("/v1/organizations/fixture/document-news",get(move ||async move{Reply(news)}))
            .route("/v1/organizations/fixture/bills/{bill}",get(move ||async move{Reply(detail)}));
        let listener=tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let root=format!("http://{}",listener.local_addr()?).parse()?;
        let server=tokio::spawn(async move{axum::serve(listener,app).await});
        let client=Client{test:false,root,http:reqwest::Client::builder().no_proxy().build()?,secret:"fixture".into()};
        let settings=Settings{organization:"fixture".into(),..Default::default()};
        sync(&state,&settings,&client).await?;
        sync(&state,&settings,&client).await?;
        server.abort();
        Ok(())
    }
}
