use reqwest::{Method, multipart};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{
    Connection, Credentials, GOALS, Job, MOSCOW, access_token, api_json, connection, dates,
    request, snapshot,
};
use crate::{services::oauth_secret, state::AppState};

const BASE: &str = "https://api-metrika.yandex.net/management/v1";
const REPORTS: &str = "https://api-metrika.yandex.net/stat/v1/data";
pub const CONSENT_VERSION: &str = "analytics-1";

pub async fn counter(state: &AppState) -> sqlx::Result<Option<i64>> {
    sqlx::query_scalar("SELECT resource::bigint FROM promotion_connections
        WHERE provider='metrika' AND credentials IS NOT NULL AND resource ~ '^[1-9][0-9]{0,9}$'
        AND EXISTS(SELECT FROM promotion_snapshots s WHERE s.provider='metrika' AND s.report='counter'
            AND s.resource=promotion_connections.resource)
        AND coalesce((SELECT value='true'::jsonb FROM site_settings WHERE key='promotion_metrika_live'),false)")
        .fetch_optional(&state.db).await
}

pub async fn sync(state: &AppState, conn: &Connection, token: &Credentials) -> anyhow::Result<()> {
    let response = api_json(
        request(state, Method::GET, &format!("{BASE}/counters"), token).query(&[("per_page", 100)]),
    )
    .await?;
    let root = state.config.primary_origin.host_str().unwrap_or_default();
    let counters: Vec<Value> = response["counters"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["site"] == root || c["site2"]["site"] == root)
        .map(|c| json!({"id":c["id"],"name":c["name"],"site":c["site"]}))
        .collect();
    sqlx::query("UPDATE promotion_connections SET discovered=$1,
        resource=CASE WHEN resource='' AND $2<>'' THEN $2 ELSE resource END WHERE provider='metrika'")
        .bind(json!(counters)).bind(if counters.len()==1 {counters[0]["id"].to_string()}else{String::new()})
        .execute(&state.db).await?;
    let Some(id) = conn
        .resource
        .parse::<i64>()
        .ok()
        .filter(|id| counters.iter().any(|c| c["id"].as_i64() == Some(*id)))
    else {
        return Ok(());
    };
    let base = format!("{BASE}/counter/{id}");
    let info = api_json(request(state, Method::GET, &base, token)).await?;
    snapshot(
        state,
        "metrika",
        "counter",
        &conn.resource,
        json!({"name":info["counter"]["name"],"site":info["counter"]["site"]}),
    )
    .await?;
    let goals_url = format!("{base}/goals");
    let provider_goals = api_json(request(state, Method::GET, &goals_url, token)).await?;
    let goals_enabled =
        crate::services::site_flags::enabled(&state.db, "promotion_sync_goals").await?;
    let mut goals = Vec::new();
    for (event, label) in GOALS {
        let matches = provider_goals["goals"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|goal| {
                goal["type"] == "action"
                    && goal["status"]
                        .as_str()
                        .is_none_or(|status| status == "Active")
                    && goal["conditions"].as_array().is_some_and(|conditions| {
                        conditions.len() == 1
                            && conditions[0]["type"] == "exact"
                            && conditions[0]["url"] == *event
                    })
            })
            .collect::<Vec<_>>();
        let mut goal_id = matches.first().and_then(|v| v["id"].as_i64());
        let stored: Option<i64> =
            sqlx::query_scalar("SELECT goal_id FROM promotion_goals WHERE counter=$1 AND event=$2")
                .bind(id)
                .bind(event)
                .fetch_optional(&state.db)
                .await?;
        let missing = matches.is_empty();
        let same_binding = stored.is_none() || stored == goal_id;
        if missing && stored.is_none() && goals_enabled && token.write {
            let created=api_json(request(state,Method::POST,&goals_url,token).json(&json!({"goal":{
                "name":format!("Мир OpenCart · {label}"),"type":"action","conditions":[{"type":"exact","url":event}]
            }}))).await?;
            goal_id = created["goal"]["id"].as_i64();
        }
        let status = if !same_binding || matches.len() > 1 {
            "Расхождение"
        } else if goal_id.is_some() {
            "Сопоставлена"
        } else {
            "Не найдена"
        };
        if status == "Сопоставлена"
            && let Some(goal) = goal_id
        {
            sqlx::query(
                "INSERT INTO promotion_goals(counter,event,goal_id) VALUES($1,$2,$3)
                ON CONFLICT(counter,event) DO UPDATE SET synced_at=now()",
            )
            .bind(id)
            .bind(event)
            .bind(goal)
            .execute(&state.db)
            .await?;
        }
        goals.push(json!({"event":event,"name":label,"status":status,"id":goal_id}));
    }
    snapshot(state, "metrika", "goals", &conn.resource, json!(goals)).await?;
    let (begin, end) = dates(30, 1, MOSCOW);
    let summary = api_json(request(state, Method::GET, REPORTS, token).query(&[
        ("ids", conn.resource.as_str()),
        ("date1", &begin),
        ("date2", &end),
        ("metrics", "ym:s:visits,ym:s:users,ym:s:bounceRate"),
        ("dimensions", "ym:s:date"),
        ("limit", "100"),
    ]))
    .await?;
    snapshot(state, "metrika", "overview", &conn.resource, summary).await?;
    let goal_fields = goals
        .iter()
        .filter(|g| g["status"] == "Сопоставлена")
        .filter_map(|g| g["id"].as_i64())
        .map(|id| format!("ym:s:goal{id}reaches"))
        .collect::<Vec<_>>()
        .join(",");
    if !goal_fields.is_empty() {
        let summary = api_json(request(state, Method::GET, REPORTS, token).query(&[
            ("ids", conn.resource.as_str()),
            ("date1", &begin),
            ("date2", &end),
            ("metrics", &goal_fields),
            ("accuracy", "full"),
        ]))
        .await?;
        snapshot(state, "metrika", "goal_report", &conn.resource, summary).await?;
    }
    if token.write {
        let _ = super::value::uploads(state, conn, token).await;
        let conversions = api_json(request(
            state,
            Method::GET,
            &format!("{base}/offline_conversions/uploads"),
            token,
        ))
        .await;
        if let Ok(data) = conversions {
            snapshot(state, "metrika", "offline_uploads", &conn.resource, data).await?;
        }
    }
    Ok(())
}

pub async fn action(
    state: &AppState,
    conn: &Connection,
    token: &Credentials,
    job: &Job,
) -> anyhow::Result<String> {
    if job.action == "create_counter" {
        sync(state, conn, token).await?;
        let discovered: Value = sqlx::query_scalar(
            "SELECT discovered FROM promotion_connections WHERE provider='metrika'",
        )
        .fetch_one(&state.db)
        .await?;
        anyhow::ensure!(
            discovered.as_array().is_some_and(Vec::is_empty),
            "Подходящий счётчик уже существует"
        );
        let site = state
            .config
            .primary_origin
            .host_str()
            .ok_or_else(|| anyhow::anyhow!("Нет витрины"))?;
        let docs = state
            .config
            .docs_origin
            .host_str()
            .ok_or_else(|| anyhow::anyhow!("Нет документации"))?;
        let data=api_json(request(state,Method::POST,&format!("{BASE}/counters"),token).json(&json!({"counter":{
            "name":"Мир OpenCart","site2":{"site":site},"mirrors2":[{"site":docs}],
            "code_options":{"webvisor":0,"clickmap":0,"ecommerce":1},"autogoals_enabled":false
        }}))).await?;
        let id = data["counter"]["id"]
            .as_i64()
            .ok_or_else(|| anyhow::anyhow!("Счётчик ещё не подтверждён"))?;
        sqlx::query(
            "UPDATE promotion_connections SET resource=$1,next_sync=now() WHERE provider='metrika'",
        )
        .bind(id.to_string())
        .execute(&state.db)
        .await?;
        return Ok("Счётчик создан. Включите сбор после проверки".into());
    }
    if matches!(job.action.as_str(), "webvisor_on" | "webvisor_off") {
        let enabled = job.action == "webvisor_on";
        let id = conn.resource.parse::<i64>()?;
        let url = format!("{BASE}/counter/{id}");
        let set_local = |enabled| sqlx::query("INSERT INTO site_settings(key,value)
            VALUES('promotion_webvisor',to_jsonb($1::boolean)) ON CONFLICT(key)
            DO UPDATE SET value=excluded.value,updated_at=now()").bind(enabled).execute(&state.db);
        if !enabled {
            set_local(false).await?;
        }
        let current = api_json(request(state,Method::GET,&url,token)).await?;
        let mut options = current["counter"]["code_options"].as_object().cloned()
            .ok_or_else(||anyhow::anyhow!("Яндекс не вернул настройки счётчика"))?;
        options.insert("visor".into(),json!(i32::from(enabled)));
        api_json(request(state,Method::PUT,&url,token)
            .json(&json!({"counter":{"code_options":options,"webvisor":{"wv_forms":0}}}))).await?;
        let checked = api_json(request(state,Method::GET,&url,token)).await?;
        anyhow::ensure!(checked["counter"]["code_options"]["visor"].as_i64()==Some(i64::from(enabled))
            && (!enabled || checked["counter"]["webvisor"]["wv_forms"].as_i64()==Some(0)),
            "Яндекс не подтвердил режим записи или маскировку полей");
        if enabled {
            set_local(true).await?;
        }
        return Ok(if enabled {"Вебвизор включён с маскировкой полей"} else {"Вебвизор выключен"}.into());
    }
    let id = conn.resource.parse::<i64>()?;
    let existing: bool = sqlx::query_scalar(
        "SELECT measurement_secret IS NOT NULL FROM promotion_connections
        WHERE provider='metrika' AND resource=$1",
    )
    .bind(&conn.resource)
    .fetch_one(&state.db)
    .await?;
    if existing {
        return Ok("Серверный токен уже настроен".into());
    }
    let base = format!("{BASE}/counter/{id}");
    api_json(
        request(state, Method::PUT, &base, token)
            .json(&json!({"counter":{"counter_flags":{"measurement_enabled":true}}})),
    )
    .await?;
    let response = api_json(request(
        state,
        Method::GET,
        &format!("{base}/measurement/generate"),
        token,
    ))
    .await?;
    let secret = response["response"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("Сервис не подтвердил серверный токен"))?;
    let sealed = oauth_secret::seal(
        secret.as_bytes(),
        &format!("promotion/metrika/measurement/{id}"),
    )?;
    sqlx::query("UPDATE promotion_connections SET measurement_secret=$2 WHERE provider='metrika' AND resource=$1")
        .bind(&conn.resource).bind(sealed).execute(&state.db).await?;
    Ok("Серверный токен настроен".into())
}

pub async fn associate_order(
    state: &AppState,
    visitor: Uuid,
    order: Uuid,
    module: Uuid,
) -> sqlx::Result<()> {
    sqlx::query("WITH attached AS (
        INSERT INTO promotion_orders(
            order_id,visitor_id,attribution_latched,checkout_yclid,checkout_client_id,
            checkout_utm_source,checkout_utm_medium,checkout_utm_campaign
        )
        SELECT $1,id,true,yclid,client_id,utm_source,utm_medium,utm_campaign
        FROM promotion_visitors WHERE id=$2 AND revoked_at IS NULL AND expires_at>now() AND policy_version=$4
        ON CONFLICT DO NOTHING RETURNING order_id,visitor_id)
        INSERT INTO promotion_events(event_key,event,visitor_id,order_id,module_id)
        SELECT 'market_checkout:'||order_id,'market_checkout',visitor_id,order_id,$3 FROM attached")
        .bind(order).bind(visitor).bind(module).bind(CONSENT_VERSION).execute(&state.db).await?;
    Ok(())
}

pub async fn free_issue(
    state: &AppState,
    visitor: Uuid,
    module: Uuid,
    issue: Uuid,
) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO promotion_events(event_key,event,visitor_id,module_id)
        SELECT 'market_free_download:'||$3::uuid,'market_free_download',id,$2 FROM promotion_visitors
        WHERE id=$1 AND revoked_at IS NULL AND expires_at>now() AND policy_version=$4 ON CONFLICT DO NOTHING")
        .bind(visitor).bind(module).bind(issue).bind(CONSENT_VERSION).execute(&state.db).await?;
    Ok(())
}

#[derive(sqlx::FromRow)]
struct Event {
    event_key: String,
    event: String,
    order_id: Option<Uuid>,
    occurred: i64,
    client_id: Option<String>,
    yclid: Option<String>,
    total: Option<i64>,
}
fn money(value: i64) -> String {
    format!("{}.{:02}", value / 100, value % 100)
}

fn build_offline_csv(events: &[Event]) -> String {
    let mut csv = String::from("ClientId,Yclid,Target,DateTime,Price,Currency\n");
    for e in events {
        csv.push_str(&format!(
            "{},{},market_paid,{},{},RUB\n",
            e.client_id.as_deref().unwrap_or(""),
            e.yclid.as_deref().unwrap_or(""),
            e.occurred,
            money(e.total.unwrap_or(0))
        ));
    }
    csv
}

async fn update_event_status(
    state: &AppState,
    event_key: &str,
    status: &str,
    result: &str,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE promotion_events SET status=$2,result=$3,due_at=now()+interval '10 minutes' WHERE event_key=$1",
    )
    .bind(event_key)
    .bind(status)
    .bind(result)
    .execute(&state.db)
    .await?;
    Ok(())
}

pub async fn deliver(state: &AppState) -> anyhow::Result<()> {
    let Some(id) = counter(state).await? else {
        return Ok(());
    };
    let conn = connection(state, "metrika")
        .await?
        .ok_or_else(|| anyhow::anyhow!("Метрика отключена"))?;
    let raw: Option<Vec<u8>> = sqlx::query_scalar::<_, Option<Vec<u8>>>(
        "SELECT measurement_secret FROM promotion_connections WHERE provider='metrika'",
    )
    .fetch_one(&state.db)
    .await?;
    // Unknown deliveries require reconciliation. A second send could create a second goal.
    let events = sqlx::query_as::<_, Event>(
        "WITH q AS (SELECT e.event_key FROM promotion_events e JOIN promotion_visitors v ON v.id=e.visitor_id
            LEFT JOIN promotion_order_attribution a ON a.order_id=e.order_id
            WHERE e.status='pending' AND e.due_at<=now() AND v.revoked_at IS NULL AND v.expires_at>now() AND v.policy_version=$2
              AND (e.event<>'market_paid' OR NOT EXISTS (
                  SELECT FROM promotion_crm_orders c WHERE c.order_id=e.order_id AND c.status<>'skipped'
              ))
              AND ((e.event='market_paid' AND EXISTS (SELECT FROM promotion_goals WHERE counter=$1 AND event=e.event))
                  OR (e.event<>'market_paid' AND $3))
              AND ((e.event='market_paid' AND (a.client_id IS NOT NULL OR a.yclid IS NOT NULL))
                  OR (e.event<>'market_paid' AND (CASE WHEN e.order_id IS NULL THEN v.client_id ELSE a.client_id END) IS NOT NULL))
            ORDER BY e.due_at LIMIT 50 FOR UPDATE OF e SKIP LOCKED),
          claimed AS (UPDATE promotion_events e SET status='unknown',result='Ожидает подтверждения отправки',attempts=attempts+1
            FROM q WHERE e.event_key=q.event_key RETURNING e.*)
          SELECT e.event_key,e.event,e.order_id,extract(epoch from e.occurred_at)::bigint AS occurred,
              CASE WHEN e.order_id IS NULL THEN v.client_id ELSE a.client_id END AS client_id,
              CASE WHEN e.order_id IS NULL THEN v.yclid ELSE a.yclid END AS yclid,o.total_kopecks AS total
          FROM claimed e JOIN promotion_visitors v ON v.id=e.visitor_id
          LEFT JOIN orders o ON o.id=e.order_id LEFT JOIN promotion_order_attribution a ON a.order_id=e.order_id",
    ).bind(id).bind(CONSENT_VERSION).bind(raw.is_some()).fetch_all(&state.db).await?;
    if events.is_empty() {
        return Ok(());
    }
    let token = if events.iter().any(|e| e.event == "market_paid") {
        Some(access_token(state, &conn).await)
    } else {
        None
    };

    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let mut offline_batch = Vec::new();
    let mut mp_events = Vec::new();

    for event in events {
        let age = now - event.occurred;
        let still_active: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM promotion_events e JOIN promotion_visitors v ON v.id=e.visitor_id
            WHERE e.event_key=$1 AND v.revoked_at IS NULL AND expires_at>now() AND v.policy_version=$2)",
        )
        .bind(&event.event_key)
        .bind(CONSENT_VERSION)
        .fetch_one(&state.db)
        .await?;
        if !still_active {
            update_event_status(state, &event.event_key, "skipped", "Разрешение отозвано").await?;
        } else if event.event == "market_paid" && age <= 21 * 86400 {
            offline_batch.push(event);
        } else if event.event != "market_paid" && age <= 12 * 3600 {
            mp_events.push(event);
        } else {
            update_event_status(state, &event.event_key, "skipped", "Истекло окно отправки").await?;
        }
    }

    if !offline_batch.is_empty() {
        let batch_result = match &token {
            Some(Ok(token)) if token.write => offline_batch_upload(state, token, id, &offline_batch).await,
            _ => Ok(("pending", "Нет прав на отправку конверсии".into())),
        };
        let (status, result) = batch_result.unwrap_or_else(|_| {
            (
                "unknown",
                "Не удалось подтвердить отправку. Сверьте отчёт Метрики.".into(),
            )
        });
        for event in &offline_batch {
            update_event_status(state, &event.event_key, status, &result).await?;
        }
    }

    for event in mp_events {
        let result = measure(state, id, raw.as_deref().unwrap_or_default(), &event).await;
        let (status, result) = result.unwrap_or_else(|_| {
            (
                "unknown",
                "Не удалось подтвердить отправку. Сверьте отчёт Метрики.".into(),
            )
        });
        update_event_status(state, &event.event_key, status, &result).await?;
    }
    Ok(())
}

async fn offline_batch_upload(
    state: &AppState,
    token: &Credentials,
    counter: i64,
    events: &[Event],
) -> anyhow::Result<(&'static str, String)> {
    let csv = build_offline_csv(events);
    let upload = request(
        state,
        Method::POST,
        &format!("{BASE}/counter/{counter}/offline_conversions/upload"),
        token,
    )
    .multipart(
        multipart::Form::new().part(
            "file",
            multipart::Part::text(csv)
                .file_name("conversions.csv")
                .mime_str("text/csv")?,
        ),
    );
    let response = upload.send().await?;
    if response.status().as_u16() == 429 {
        return Ok(("pending", "Квота Метрики".into()));
    }
    anyhow::ensure!(response.status().is_success(), "Запись не подтверждена");
    let data: Value = response.json().await?;
    let receipt = data["uploading"]["id"]
        .as_i64()
        .ok_or_else(|| anyhow::anyhow!("Нет ID загрузки"))?;
    Ok(("accepted", format!("Загрузка № {receipt}")))
}

async fn measure(
    state: &AppState,
    id: i64,
    raw: &[u8],
    e: &Event,
) -> anyhow::Result<(&'static str, String)> {
    let key = String::from_utf8(oauth_secret::open(
        raw,
        &format!("promotion/metrika/measurement/{id}"),
    )?)?;
    let mut form = vec![
        ("tid".to_owned(), id.to_string()),
        ("ms".into(), key),
        ("cid".into(), e.client_id.clone().unwrap_or_default()),
        ("t".into(), "event".into()),
        ("et".into(), e.occurred.to_string()),
        ("ea".into(), e.event.clone()),
        ("ec".into(), "market".into()),
    ];
    if e.event == "purchase"
        && let Some(order) = e.order_id
    {
        let items: Vec<(Uuid, String, i32, i64)> = sqlx::query_as(
            "SELECT m.id,m.title,i.qty,i.unit_price_kopecks
          FROM order_items i JOIN modules m ON m.id=i.module_id WHERE i.order_id=$1",
        )
        .bind(order)
        .fetch_all(&state.db)
        .await?;
        if items.is_empty() {
            return Ok(("skipped", "Состав покупки недоступен".into()));
        }
        form.extend([
            ("ti".into(), public_order_id(order)),
            ("pa".into(), "purchase".into()),
            ("cu".into(), "RUB".into()),
            ("tr".into(), money(e.total.unwrap_or(0))),
        ]);
        for (index, (module, title, qty, price)) in items.iter().enumerate() {
            let prefix = format!("pr{}", index + 1);
            form.extend([
                (format!("{prefix}id"), module.to_string()),
                (format!("{prefix}nm"), title.clone()),
                (format!("{prefix}qt"), qty.to_string()),
                (format!("{prefix}pr"), money(*price)),
            ]);
        }
    }
    let response = state
        .oauth_http
        .post("https://mc.yandex.ru/collect")
        .form(&form)
        .send()
        .await?;
    if response.status().as_u16() == 429 {
        return Ok(("pending", "Квота Метрики".into()));
    }
    anyhow::ensure!(response.status().is_success(), "Измерение не подтверждено");
    Ok(("accepted", "Принято Measurement Protocol".into()))
}

fn public_order_id(order: Uuid) -> String {
    super::challenge(&format!("promotion/purchase/{order}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_batched_offline_conversions_csv() {
        let events = vec![
            Event {
                event_key: "market_paid:1".into(),
                event: "market_paid".into(),
                order_id: Some(Uuid::nil()),
                occurred: 1_765_000_000,
                client_id: Some("1700000001".into()),
                yclid: Some("999888777".into()),
                total: Some(149_000),
            },
            Event {
                event_key: "market_paid:2".into(),
                event: "market_paid".into(),
                order_id: Some(Uuid::max()),
                occurred: 1_765_000_120,
                client_id: None,
                yclid: Some("555444333".into()),
                total: Some(49_050),
            },
        ];
        let csv = build_offline_csv(&events);
        let lines: Vec<&str> = csv.lines().collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0], "ClientId,Yclid,Target,DateTime,Price,Currency");
        assert_eq!(lines[1], "1700000001,999888777,market_paid,1765000000,1490.00,RUB");
        assert_eq!(lines[2], ",555444333,market_paid,1765000120,490.50,RUB");
    }
}
