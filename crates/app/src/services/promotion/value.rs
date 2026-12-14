use reqwest::{Method, multipart};
use serde::Serialize;
use serde_json::{Value, json};
use uuid::Uuid;

use super::{access_token, api_json, connection, measurement, request};
use crate::state::AppState;

const CRM: &str = "https://api-metrika.yandex.net/cdp/api/v1/counter";

#[derive(sqlx::FromRow)]
struct Order {
    order_id: Uuid,
    created: String,
    paid_epoch: i64,
    refunded: i64,
    gross: i64,
    platform_net: i64,
    acquiring: Option<i64>,
    contribution: Option<i64>,
    client_id: Option<String>,
    last_sent: Option<Value>,
}

#[derive(Serialize)]
struct Amounts {
    status: &'static str,
    revenue: Option<i64>,
    cost: Option<i64>,
}

const CLIENT_ID_GRACE_SECS: i64 = 2 * 3600;
const CRM_BATCH_LIMIT: i64 = 50;

fn amounts(order: &Order) -> Amounts {
    if order.refunded == order.gross {
        return Amounts {
            status: "CANCELLED",
            revenue: Some(0),
            cost: Some(0),
        };
    }
    let verified = order.contribution;
    Amounts {
        status: "PAID",
        revenue: verified.map(|net| if net > 0 { order.platform_net } else { 0 }),
        cost: verified.and_then(|net| if net > 0 { order.acquiring } else { Some(0) }),
    }
}

fn decimal(amount: Option<i64>) -> String {
    amount
        .map(|value| format!("{}.{:02}", value / 100, value % 100))
        .unwrap_or_default()
}

fn build_crm_csv(rows: &[(Uuid, String, String, Amounts)]) -> String {
    let mut csv = String::from("id,create_date_time,client_ids,order_status,revenue,cost,currency\n");
    for (order_id, created, client, amounts) in rows {
        let public_id = super::challenge(&format!("promotion/crm/{order_id}"));
        csv.push_str(&format!(
            "{},{},{},{},{},{},RUB\n",
            public_id,
            created,
            client,
            amounts.status,
            decimal(amounts.revenue),
            decimal(amounts.cost)
        ));
    }
    csv
}

pub async fn deliver(state: &AppState) -> anyhow::Result<()> {
    let Some(counter) = measurement::counter(state).await? else {
        return Ok(());
    };
    let enabled: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM site_settings WHERE key='promotion_crm_enabled' AND value='true'::jsonb)",
    )
    .fetch_one(&state.db)
    .await?;
    if !enabled {
        return Ok(());
    }

    let conn = connection(state, "metrika")
        .await?
        .ok_or_else(|| anyhow::anyhow!("Нет подключения Метрики"))?;
    anyhow::ensure!(conn.resource == counter.to_string(), "Счётчик изменился");
    let token = access_token(state, &conn).await?;
    anyhow::ensure!(token.write, "Нет доступа на запись в Метрику");

    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let mut tx = state.db.begin().await?;
    let orders = sqlx::query_as::<_, Order>(
        "SELECT e.order_id,
                to_char(p.created_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI:SS') AS created,
                extract(epoch from p.paid_at)::bigint AS paid_epoch,
                p.refunded,p.gross,p.platform_net,p.acquiring,p.contribution,a.client_id,e.last_sent
         FROM promotion_crm_orders e JOIN promotion_order_value p ON p.id=e.order_id
         LEFT JOIN promotion_order_attribution a ON a.order_id=e.order_id
         WHERE e.counter=$1 AND e.status IN ('pending','uploaded') AND e.due_at<=now()
         ORDER BY e.due_at,e.order_id LIMIT $2 FOR UPDATE OF e SKIP LOCKED",
    )
    .bind(counter)
    .bind(CRM_BATCH_LIMIT)
    .fetch_all(&mut *tx)
    .await?;

    if orders.is_empty() {
        return Ok(());
    }

    let mut staged = Vec::new();
    for order in orders {
        let amounts = amounts(&order);
        let payload = json!(&amounts);
        let Some(client) = order.client_id.clone() else {
            if now - order.paid_epoch < CLIENT_ID_GRACE_SECS {
                sqlx::query(
                    "UPDATE promotion_crm_orders SET due_at=now()+interval '5 minutes',checked_at=now() WHERE order_id=$1",
                )
                .bind(order.order_id)
                .execute(&mut *tx)
                .await?;
            } else {
                sqlx::query(
                    "UPDATE promotion_crm_orders SET status='skipped',checked_at=now() WHERE order_id=$1",
                )
                .bind(order.order_id)
                .execute(&mut *tx)
                .await?;
            }
            continue;
        };
        // A refund invalidates an older bank reconciliation. Wait for the new amount
        // before replacing a value we already sent, except when the order was cancelled.
        let waiting_cost = order.refunded > 0
            && amounts.status == "PAID"
            && amounts.revenue.is_none()
            && order.last_sent.is_some();
        if waiting_cost || order.last_sent.as_ref() == Some(&payload) {
            sqlx::query("UPDATE promotion_crm_orders SET due_at='infinity' WHERE order_id=$1")
                .bind(order.order_id)
                .execute(&mut *tx)
                .await?;
            continue;
        }
        sqlx::query(
            "UPDATE promotion_crm_orders SET status='unknown',attempt_payload=$2,uploading_id=NULL,checked_at=now() WHERE order_id=$1",
        )
        .bind(order.order_id)
        .bind(&payload)
        .execute(&mut *tx)
        .await?;
        staged.push((order.order_id, order.created, client, amounts));
    }
    tx.commit().await?;

    if staged.is_empty() {
        return Ok(());
    }

    let mut ready = Vec::new();
    for row in staged {
        let active: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM promotion_order_attribution a
             WHERE a.order_id=$1 AND a.client_id=$2)
             AND EXISTS (SELECT FROM site_settings WHERE key='promotion_crm_enabled' AND value='true'::jsonb)",
        )
        .bind(row.0)
        .bind(&row.2)
        .fetch_one(&state.db)
        .await?;
        if !active {
            sqlx::query(
                "UPDATE promotion_crm_orders SET status='pending',due_at=now()+interval '10 minutes' WHERE order_id=$1",
            )
            .bind(row.0)
            .execute(&state.db)
            .await?;
        } else {
            ready.push(row);
        }
    }

    if ready.is_empty() {
        return Ok(());
    }

    let csv = build_crm_csv(&ready);
    let response = request(
        state,
        Method::POST,
        &format!("{CRM}/{counter}/data/simple_orders"),
        &token,
    )
    .query(&[("merge_mode", "SAVE"), ("delimiter_type", "COMMA")])
    .multipart(
        multipart::Form::new().part(
            "file",
            multipart::Part::text(csv)
                .file_name("orders.csv")
                .mime_str("text/csv")?,
        ),
    )
    .send()
    .await?;
    let code = response.status().as_u16();
    let (status, receipt) = match code {
        429 => ("pending", None),
        400 | 401 | 403 | 404 | 413 | 422 => ("rejected", None),
        200..=299 => {
            let body: Value = response.json().await?;
            match body["uploading_id"]
                .as_str()
                .filter(|id| id.len() <= 160 && !id.is_empty())
            {
                Some(id) if body["api_validation_status"] == "FAILED" => {
                    ("rejected", Some(id.to_owned()))
                }
                Some(id) => ("uploaded", Some(id.to_owned())),
                None => ("unknown", None),
            }
        }
        _ => ("unknown", None),
    };
    for (order_id, _, _, _) in &ready {
        sqlx::query(
            "UPDATE promotion_crm_orders SET status=$2,uploading_id=$3,
             last_sent=CASE WHEN $2='uploaded' THEN attempt_payload ELSE last_sent END,
             checked_at=now(),due_at=now()+interval '10 minutes' WHERE order_id=$1 AND status='unknown'",
        )
        .bind(order_id)
        .bind(status)
        .bind(&receipt)
        .execute(&state.db)
        .await?;
    }
    Ok(())
}

pub async fn uploads(
    state: &AppState,
    conn: &super::Connection,
    token: &super::Credentials,
) -> anyhow::Result<()> {
    let url = format!("{CRM}/{}/last_uploadings", conn.resource.parse::<i64>()?);
    let data = api_json(
        request(state, Method::GET, &url, token).query(&[("limit", "100"), ("source", "API")]),
    )
    .await?;
    let rows = data["uploadings"].as_array().cloned().unwrap_or_default();
    for row in &rows {
        if row["api_validation_status"] == "FAILED"
            && let Some(id) = row["uploading_id"].as_str()
        {
            sqlx::query(
                "UPDATE promotion_crm_orders SET status='rejected',checked_at=now()
                WHERE counter=$1 AND uploading_id=$2 AND status='uploaded'",
            )
            .bind(conn.resource.parse::<i64>()?)
            .bind(id)
            .execute(&state.db)
            .await?;
        }
    }
    super::snapshot(
        state,
        "metrika",
        "crm_uploads",
        &conn.resource,
        Value::Array(rows),
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_confirmed_positive_value_is_visible_to_the_advertiser() {
        let mut order = Order {
            order_id: Uuid::nil(),
            created: String::new(),
            paid_epoch: 0,
            refunded: 0,
            gross: 49_000,
            platform_net: 7_350,
            acquiring: None,
            contribution: None,
            client_id: None,
            last_sent: None,
        };
        assert_eq!(amounts(&order).revenue, None);
        order.acquiring = Some(900);
        order.contribution = Some(6_450);
        assert_eq!(amounts(&order).revenue, Some(7_350));
        assert_eq!(decimal(amounts(&order).cost), "9.00");
        order.contribution = Some(-100);
        assert_eq!(amounts(&order).revenue, Some(0));
        order.refunded = order.gross;
        assert_eq!(amounts(&order).status, "CANCELLED");
    }

    #[test]
    fn builds_batched_crm_orders_csv() {
        let rows = vec![
            (
                Uuid::nil(),
                "13.12.2026 12:00:00".into(),
                "1700000001".into(),
                Amounts {
                    status: "PAID",
                    revenue: Some(7_350),
                    cost: Some(900),
                },
            ),
            (
                Uuid::max(),
                "13.12.2026 12:05:00".into(),
                "1700000002".into(),
                Amounts {
                    status: "CANCELLED",
                    revenue: Some(0),
                    cost: Some(0),
                },
            ),
        ];
        let csv = build_crm_csv(&rows);
        let lines: Vec<&str> = csv.lines().collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0], "id,create_date_time,client_ids,order_status,revenue,cost,currency");
        assert!(lines[1].ends_with(",13.12.2026 12:00:00,1700000001,PAID,73.50,9.00,RUB"));
        assert!(lines[2].ends_with(",13.12.2026 12:05:00,1700000002,CANCELLED,0.00,0.00,RUB"));
    }
}
