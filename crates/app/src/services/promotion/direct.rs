use reqwest::{Method, RequestBuilder};
use serde_json::{Value, json};
use std::collections::BTreeMap;

use super::{
    Connection, Credentials, Job, MOSCOW, access_token, api_json, connection, dates, request,
    snapshot,
};
use crate::state::AppState;

const ORIGIN: &str = "https://api.direct.yandex.com/json/v501";

fn call(state: &AppState, conn: &Connection, token: &Credentials, path: &str) -> RequestBuilder {
    let result = request(state, Method::POST, &format!("{ORIGIN}/{path}"), token);
    if conn.resource.is_empty() {
        result
    } else {
        result.header("Client-Login", &conn.resource)
    }
}

async fn campaigns(
    state: &AppState,
    conn: &Connection,
    token: &Credentials,
    ids: Option<i64>,
) -> anyhow::Result<Value> {
    let selection = ids.map_or_else(
        || json!({"Types":["UNIFIED_CAMPAIGN"]}),
        |id| json!({"Ids":[id]}),
    );
    api_json(call(state,conn,token,"campaigns").json(&json!({"method":"get","params":{
        "SelectionCriteria":selection,
        "FieldNames":["Id","Name","Type","State","Status","StatusPayment","DailyBudget"],
        "UnifiedCampaignFieldNames":["CounterIds","PriorityGoals","BiddingStrategy","PackageBiddingStrategy","AttributionModel"],
        "Page":{"Limit":250}
    }}))).await
}

async fn rub_account(
    state: &AppState,
    conn: &Connection,
    token: &Credentials,
) -> anyhow::Result<bool> {
    let clients = api_json(
        call(state, conn, token, "clients")
            .json(&json!({"method":"get","params":{"FieldNames":["Login","Currency"]}})),
    )
    .await?;
    Ok(clients["result"]["Clients"]
        .as_array()
        .is_some_and(|rows| rows.len() == 1 && rows[0]["Currency"] == "RUB"))
}

async fn report(
    state: &AppState,
    conn: &Connection,
    token: &Credentials,
    kind: &str,
    fields: &[&str],
    from: &str,
    to: &str,
    goals: &[i64],
) -> anyhow::Result<Option<Value>> {
    let report_profile = if goals.is_empty() {
        "traffic".to_owned()
    } else {
        let ids = goals.iter().map(i64::to_string).collect::<Vec<_>>().join(",");
        super::challenge(&ids)
    };
    let mut params=json!({"SelectionCriteria":{"DateFrom":from,"DateTo":to},"FieldNames":fields,
            "ReportName":format!("Miro {kind} {report_profile} {from} {to}"),"ReportType":kind,"DateRangeType":"CUSTOM_DATE",
            "Format":"TSV","IncludeVAT":"YES","IncludeDiscount":"NO","Page":{"Limit":10000}});
    if !goals.is_empty() {
        params["Goals"]=json!(goals.iter().map(i64::to_string).collect::<Vec<_>>());
        params["AttributionModels"]=json!(["AUTO"]);
    }
    let response=call(state,conn,token,"reports")
        .header("processingMode",if kind=="SEARCH_QUERY_PERFORMANCE_REPORT" {"offline"} else {"auto"})
        .header("returnMoneyInMicros","true").header("skipReportHeader","true").header("skipReportSummary","true")
        .json(&json!({"params":params}))
        .send().await.map_err(|_|anyhow::anyhow!("Отчёт Директа недоступен"))?;
    if matches!(response.status().as_u16(), 201 | 202) {
        return Ok(None);
    }
    anyhow::ensure!(
        response.status().is_success(),
        "Директ HTTP {}",
        response.status()
    );
    anyhow::ensure!(
        response.content_length().unwrap_or(0) < 4 * 1024 * 1024,
        "Отчёт слишком велик"
    );
    let body = response
        .text()
        .await
        .map_err(|_| anyhow::anyhow!("Не удалось прочитать отчёт"))?;
    anyhow::ensure!(body.len() < 4 * 1024 * 1024, "Отчёт слишком велик");
    let mut lines = body.lines();
    let keys = lines.next().unwrap_or("").split('\t').collect::<Vec<_>>();
    let rows = lines
        .take(10000)
        .map(|line| {
            keys.iter()
                .zip(line.split('\t'))
                .map(|(key, value)| (key.to_string(), json!(value)))
                .collect::<serde_json::Map<_, _>>()
        })
        .collect::<Vec<_>>();
    anyhow::ensure!(
        !rows.is_empty() || keys.first().is_some_and(|key| !key.is_empty()),
        "Некорректный отчёт Директа"
    );
    if kind == "CAMPAIGN_PERFORMANCE_REPORT" {
        anyhow::ensure!(
            rows.len() < 10000
                && (!goals.is_empty() || keys.contains(&"Cost"))
                && keys.contains(&"Date")
                && keys.contains(&"CampaignId"),
            "Отчёт о расходах неполный"
        );
    }
    Ok(Some(json!(rows)))
}

pub async fn sync(state: &AppState, conn: &Connection, token: &Credentials) -> anyhow::Result<()> {
    let rub = rub_account(state, conn, token).await?;
    let data = campaigns(state, conn, token, None).await?;
    let campaign_status = data["result"]["Campaigns"].clone();
    snapshot(
        state,
        "direct",
        "campaigns",
        &conn.resource,
        campaign_status,
    )
    .await?;
    let (begin, end) = dates(30, 0, MOSCOW);
    let result = report(
        state,
        conn,
        token,
        "CAMPAIGN_PERFORMANCE_REPORT",
        &[
            "Date",
            "CampaignId",
            "Impressions",
            "Clicks",
            "Cost",
            "Conversions",
        ],
        &begin,
        &end,
        &[],
    )
    .await?;
    if !rub {
        sqlx::query("DELETE FROM promotion_snapshots WHERE provider='direct' AND report='rub_spend' AND resource=$1")
            .bind(&conn.resource).execute(&state.db).await?;
    }
    if let Some(rows) = result {
        snapshot(state, "direct", "direct_cost", &conn.resource, rows.clone()).await?;
        if rub {
            snapshot(state, "direct", "rub_spend", &conn.resource, rows).await?;
        }
    }
    if let Err(error) = sync_goal_report(state, conn, token, &begin, &end).await {
        tracing::warn!(message=%super::short_error(&error), "Direct goal report");
    }
    Ok(())
}

async fn sync_goal_report(
    state: &AppState, conn: &Connection, token: &Credentials, from: &str, to: &str,
) -> anyhow::Result<()> {
    let mut goals: Vec<i64> = sqlx::query_scalar(
        "SELECT g.goal_id FROM promotion_goals g JOIN promotion_connections c
         ON c.provider='metrika' AND c.resource=g.counter::text AND c.credentials IS NOT NULL
         WHERE g.event IN ('market_paid','market_checkout','market_free_download')
         AND g.synced_at>now()-interval '1 day' ORDER BY g.goal_id",
    ).fetch_all(&state.db).await?;
    let crm: Option<i64> = sqlx::query_scalar(
        "SELECT (value#>>'{}')::bigint FROM site_settings WHERE key='promotion_crm_goal' AND jsonb_typeof(value)='number'",
    ).fetch_optional(&state.db).await?;
    if let Some(id) = crm {
        if !goals.contains(&id) { goals.push(id); }
    }
    if goals.is_empty() {
        return Ok(());
    }
    if let Some(rows) = report(state, conn, token, "CAMPAIGN_PERFORMANCE_REPORT",
        &["Date","CampaignId","Conversions","Revenue"], from, to, &goals).await?
    {
        snapshot(state,"direct","direct_goals",&conn.resource,rows).await?;
    }
    Ok(())
}

pub async fn search_report(
    state: &AppState,
    conn: &Connection,
    token: &Credentials,
    job: &Job,
) -> anyhow::Result<Option<String>> {
    let (begin, end) = dates(28, 1, MOSCOW);
    let (from, to) = (
        job.params["from"].as_str().unwrap_or(&begin),
        job.params["to"].as_str().unwrap_or(&end),
    );
    let search = report(
        state,
        conn,
        token,
        "SEARCH_QUERY_PERFORMANCE_REPORT",
        &[
            "CampaignId",
            "Query",
            "Clicks",
            "Impressions",
            "Cost",
            "Conversions",
        ],
        from,
        to,
        &[],
    )
    .await?;
    let Some(rows) = search else { return Ok(None) };
    snapshot(state, "direct", "direct_queries", &conn.resource, rows).await?;
    if let Some(placements) = report(
        state,
        conn,
        token,
        "CUSTOM_REPORT",
        &[
            "CampaignId",
            "Placement",
            "Clicks",
            "Impressions",
            "Cost",
            "Conversions",
        ],
        from,
        to,
        &[],
    )
    .await?
    {
        snapshot(
            state,
            "direct",
            "direct_placements",
            &conn.resource,
            placements,
        )
        .await?;
    }
    Ok(Some("Отчёты по запросам и площадкам обновлены".into()))
}

fn goal_result(shape: &Value) -> &Value {
    &shape["UnifiedCampaign"]
}

pub fn goal_etag(shape: &Value) -> String {
    super::challenge(&json!({
        "counters":goal_result(shape)["CounterIds"],"goals":goal_result(shape)["PriorityGoals"],
        "package":goal_result(shape)["PackageBiddingStrategy"],"strategy":goal_result(shape)["BiddingStrategy"]
    }).to_string())
}

pub async fn apply_goal(
    state: &AppState,
    conn: &Connection,
    token: &Credentials,
    job: &Job,
) -> anyhow::Result<String> {
    anyhow::ensure!(
        rub_account(state, conn, token).await?,
        "Ценность цели реализована для счёта в рублях"
    );
    let id = job.target.parse::<i64>()?;
    let counter = job.params["counter"]
        .as_i64()
        .ok_or_else(|| anyhow::anyhow!("Нет номера счётчика"))?;
    let goal = job.params["goal"]
        .as_i64()
        .ok_or_else(|| anyhow::anyhow!("Нет номера цели"))?;
    let value = job.params["value"]
        .as_i64()
        .ok_or_else(|| anyhow::anyhow!("Нет ценности цели"))?;
    let current = campaigns(state, conn, token, Some(id)).await?;
    let row = &current["result"]["Campaigns"][0];
    anyhow::ensure!(
        row["Id"].as_i64() == Some(id) && row["Type"] == "UNIFIED_CAMPAIGN",
        "Тип кампании не поддержан"
    );
    let cfg = goal_result(row);
    anyhow::ensure!(
        cfg["PackageBiddingStrategy"].is_null(),
        "Цели пакетной стратегии изменяются в Директе"
    );
    let mut counters = cfg["CounterIds"]["Items"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if !counters.iter().any(|item| item.as_i64() == Some(counter)) {
        counters.push(json!(counter));
    }
    let goals = cfg["PriorityGoals"]["Items"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if goals.len() == 1
        && goals[0]["GoalId"].as_i64() == Some(goal)
        && goals[0]["Value"].as_i64() == Some(value)
        && cfg["CounterIds"]["Items"]
            .as_array()
            .is_some_and(|list| list.contains(&json!(counter)))
    {
        return Ok("Привязка уже действует".into());
    }
    anyhow::ensure!(
        job.params["before"].as_str() == Some(&goal_etag(row)),
        "Кампания изменилась в Директе. Обновите сводку"
    );
    let result = api_json(call(state, conn, token, "campaigns").json(
        &json!({"method":"update","params":{"Campaigns":[{
            "Id":id,"UnifiedCampaign":{"CounterIds":{"Items":counters},
                "PriorityGoals":{"Items":[{"GoalId":goal,"Value":value,"Operation":"SET"}]}}
        }]}}),
    ))
    .await?;
    check_result(&result, "UpdateResults", id)?;
    let checked = campaigns(state, conn, token, Some(id)).await?;
    let goal_list = &goal_result(&checked["result"]["Campaigns"][0])["PriorityGoals"]["Items"];
    anyhow::ensure!(
        goal_list
            .as_array()
            .is_some_and(|goals| goals.iter().any(|v| v["GoalId"].as_i64() == Some(goal))),
        "Директ ещё не подтвердил привязку"
    );
    Ok("Привязка проверена в Директе".into())
}

fn check_result(result: &Value, key: &str, id: i64) -> anyhow::Result<()> {
    let row = &result["result"][key][0];
    anyhow::ensure!(
        row["Id"].as_i64() == Some(id)
            && !row["Errors"]
                .as_array()
                .is_some_and(|errors| !errors.is_empty()),
        "Директ отклонил изменение"
    );
    Ok(())
}

#[derive(sqlx::FromRow)]
struct Rule {
    campaign_id: i64,
    enabled: bool,
    spend_limit_kopecks: Option<i64>,
    period: String,
    landing_path: Option<String>,
    require_purchase: bool,
    consecutive_failures: i32,
    revision: i64,
}

fn spending(rows: &[Value], start: &str, campaign: i64) -> Option<i64> {
    let id = campaign.to_string();
    let mut sums = BTreeMap::<String, i64>::new();
    for row in rows
        .iter()
        .filter(|r| r["CampaignId"].as_str() == Some(&id))
    {
        let date = row["Date"].as_str()?;
        if date >= start {
            let cost = row["Cost"].as_str()?.parse::<i64>().ok()?;
            if cost < 0 {
                return None;
            }
            *sums.entry(date.to_owned()).or_default() = cost;
        }
    }
    let micros = sums
        .values()
        .try_fold(0i64, |sum, value| sum.checked_add(*value))?;
    Some(micros / 10_000)
}

pub async fn evaluate_rules(state: &AppState) -> anyhow::Result<()> {
    let rules=sqlx::query_as::<_,Rule>(
        "WITH q AS (SELECT campaign_id FROM promotion_rules WHERE paused_at IS NULL
        AND (last_probe IS NULL OR last_probe<now()-interval '2 minutes')
        ORDER BY last_probe NULLS FIRST LIMIT 15 FOR UPDATE SKIP LOCKED)
        UPDATE promotion_rules r SET last_probe=now() FROM q WHERE r.campaign_id=q.campaign_id
        RETURNING r.campaign_id,r.enabled,r.spend_limit_kopecks,r.period,r.landing_path,r.require_purchase,r.consecutive_failures,r.revision"
    ).fetch_all(&state.db).await?;
    if rules.is_empty() {
        return Ok(());
    }
    let Some(conn) = connection(state, "direct").await? else {
        return Ok(());
    };
    let recent: Option<Value> = sqlx::query_scalar(
        "SELECT data FROM promotion_snapshots WHERE provider='direct'
        AND report='rub_spend' AND resource=$1 AND fetched_at>now()-interval '30 minutes'",
    )
    .bind(&conn.resource)
    .fetch_optional(&state.db)
    .await?;
    let today = time::OffsetDateTime::now_utc().to_offset(MOSCOW).date();
    let monday = today - time::Duration::days(i64::from(today.weekday().number_days_from_monday()));
    for rule in rules {
        let mut bad_landing = false;
        if let Some(path) = &rule.landing_path {
            let url = state.config.primary_origin.join(path)?;
            if url.origin() == state.config.primary_origin.origin() {
                let status = state
                    .oauth_http
                    .get(url)
                    .timeout(std::time::Duration::from_secs(5))
                    .send()
                    .await
                    .ok()
                    .map(|r| r.status());
                bad_landing = status.is_some_and(|code| {
                    code.is_server_error() || matches!(code.as_u16(), 404 | 410)
                });
                if !bad_landing
                    && rule.require_purchase
                    && let Some(slug) = path.strip_prefix("/module/")
                {
                    bad_landing = matches!(
                        crate::routes::cloud_checkout::accepts_purchase(state, slug).await,
                        Ok(false)
                    );
                }
            }
        }
        let failed = if bad_landing {
            rule.consecutive_failures + 1
        } else {
            0
        };
        let start = if rule.period == "week" {
            monday.to_string()
        } else {
            today.to_string()
        };
        let spend = recent
            .as_ref()
            .and_then(Value::as_array)
            .and_then(|rows| spending(rows, &start, rule.campaign_id));
        let reason = if failed >= 3 {
            Some("Посадочная страница или покупка недоступна")
        } else if spend
            .zip(rule.spend_limit_kopecks)
            .is_some_and(|(spend, limit)| spend >= limit)
        {
            Some("Достигнут порог расходов")
        } else {
            None
        };
        let authorized = if rule.enabled && reason.is_some() {
            access_token(state, &conn)
                .await
                .ok()
                .filter(|token| token.write)
        } else {
            None
        };
        let mut tx = state.db.begin().await?;
        let active: bool = sqlx::query_scalar(
            "SELECT credentials IS NOT NULL AND requested_write AND resource=$1
            FROM promotion_connections WHERE provider='direct' FOR SHARE",
        )
        .bind(&conn.resource)
        .fetch_optional(&mut *tx)
        .await?
        .unwrap_or(false);
        let current: Option<i64> = sqlx::query_scalar(
            "SELECT revision FROM promotion_rules WHERE campaign_id=$1 FOR UPDATE",
        )
        .bind(rule.campaign_id)
        .fetch_optional(&mut *tx)
        .await?;
        if current != Some(rule.revision) {
            continue;
        }
        let mut outcome = if rule.spend_limit_kopecks.is_some() && spend.is_none() {
            "Нет свежего отчёта о расходах".to_owned()
        } else {
            "Порог не достигнут".to_owned()
        };
        let mut paused = false;
        if let Some(reason) = reason {
            outcome = format!("Проверочный режим: {reason}");
            if rule.enabled
                && active
                && let Some(token) = authorized
            {
                let result=async {
                    let data=campaigns(state,&conn,&token,Some(rule.campaign_id)).await?;
                    let row=&data["result"]["Campaigns"][0];
                    anyhow::ensure!(row["Id"].as_i64()==Some(rule.campaign_id) && row["Type"]=="UNIFIED_CAMPAIGN","Кампания недоступна");
                    if row["State"]=="SUSPENDED" {return Ok::<_,anyhow::Error>(true);}
                    if row["State"]!="ON" {return Ok(false);}
                    let reply=api_json(call(state,&conn,&token,"campaigns").json(&json!({"method":"suspend","params":{"SelectionCriteria":{"Ids":[rule.campaign_id]}}}))).await?;
                    check_result(&reply,"SuspendResults",rule.campaign_id)?;
                    let checked=campaigns(state,&conn,&token,Some(rule.campaign_id)).await?;
                    Ok(checked["result"]["Campaigns"][0]["State"]=="SUSPENDED")
                }.await;
                paused = matches!(result, Ok(true));
                outcome = if paused {
                    format!("Пауза подтверждена: {reason}")
                } else {
                    format!("Пауза пока не подтверждена: {reason}")
                };
            }
        }
        sqlx::query("UPDATE promotion_rules SET outcome=$2,consecutive_failures=$3,paused_at=CASE WHEN $4 THEN now() END WHERE campaign_id=$1")
            .bind(rule.campaign_id).bind(outcome).bind(failed).bind(paused).execute(&mut *tx).await?;
        if paused {
            sqlx::query("INSERT INTO promotion_audit (action,target) VALUES ('direct_suspend',$1)")
                .bind(rule.campaign_id.to_string())
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sums_rubles_in_micros_for_requested_dates() {
        let data = json!([{"CampaignId":"1","Cost":"10000001","Date":"2026-12-10"},
            {"CampaignId":"1","Cost":"80000000","Date":"2026-12-09"},{"CampaignId":"2","Cost":"99000000","Date":"2026-12-10"}]);
        assert_eq!(
            spending(data.as_array().unwrap(), "2026-12-10", 1),
            Some(1000)
        );
    }
}
