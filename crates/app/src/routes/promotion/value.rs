use super::*;

pub(super) async fn summary(state: &AppState) -> Result<view::ValueSummary, AppError> {
    let (visits, attributed_orders, pending_value, confirmed): (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM promotion_visitors WHERE choice_at>now()-interval '30 days'
             AND revoked_at IS NULL AND yclid IS NOT NULL),
           count(*) FILTER (WHERE a.visitor_id IS NOT NULL AND (a.yclid IS NOT NULL OR a.client_id IS NOT NULL)),
           count(*) FILTER (WHERE p.contribution IS NULL),coalesce(sum(p.contribution),0)::bigint
         FROM promotion_order_value p LEFT JOIN promotion_order_attribution a ON a.order_id=p.id WHERE p.paid_at>now()-interval '30 days'",
    ).fetch_one(&state.db).await?;
    let rows: Vec<(
        uuid::Uuid,
        String,
        i64,
        i64,
        Option<i64>,
        Option<i64>,
        bool,
        bool,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    )> = sqlx::query_as(
        "SELECT p.id,to_char(p.paid_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI'),p.gross,p.refunded,
            p.acquiring,p.contribution,(a.yclid IS NOT NULL),
            (a.client_id IS NOT NULL),a.utm_source,a.utm_campaign,crm.status,e.status
         FROM promotion_order_value p LEFT JOIN promotion_order_attribution a ON a.order_id=p.id
         LEFT JOIN promotion_crm_orders crm ON crm.order_id=p.id
         LEFT JOIN promotion_events e ON e.order_id=p.id AND e.event='market_paid'
         WHERE p.paid_at>now()-interval '30 days' ORDER BY p.paid_at DESC,p.id LIMIT 30",
    )
    .fetch_all(&state.db)
    .await?;
    let options: Option<(bool, String, String)> = sqlx::query_as(
        "SELECT a.value='true'::jsonb,coalesce(b.value#>>'{}',''),coalesce(c.value#>>'{}','') FROM site_settings a
         LEFT JOIN site_settings b ON b.key='promotion_crm_evidence'
         LEFT JOIN site_settings c ON c.key='promotion_crm_goal'
         WHERE a.key='promotion_crm_enabled'",
    )
    .fetch_optional(&state.db)
    .await?;
    let (crm_enabled, evidence, crm_goal) = options.unwrap_or_default();
    let orders = rows
        .into_iter()
        .map(
            |(
                id,
                date,
                gross,
                refunded,
                acquiring,
                contribution,
                click,
                client,
                utm_source,
                utm_campaign,
                crm,
                legacy,
            )| {
                let utm_suffix = match (utm_source.as_deref(), utm_campaign.as_deref()) {
                    (Some(src), Some(camp)) => format!("{src} / {camp}"),
                    (Some(src), None) => src.to_owned(),
                    (None, Some(camp)) => camp.to_owned(),
                    (None, None) => String::new(),
                };
                let attribution = if click {
                    if utm_suffix.is_empty() {
                        "Рекламный переход".into()
                    } else {
                        format!("Рекламный переход · {utm_suffix}")
                    }
                } else if !utm_suffix.is_empty() {
                    format!("UTM · {utm_suffix}")
                } else if client {
                    "Визит Метрики".into()
                } else {
                    "Без атрибуции".into()
                };
                view::OrderValue {
                    id: id.to_string(),
                    date,
                    gross: format_money(gross),
                    refunded: format_money(refunded),
                    acquiring: acquiring
                        .map(format_money)
                        .unwrap_or_else(|| "Ожидает сверки".into()),
                    contribution: contribution
                        .map(format_money)
                        .unwrap_or_else(|| "Ожидает сверки".into()),
                    attribution,
                    delivery: match (crm.as_deref(), legacy.as_deref()) {
                        (Some("uploaded"), _) => "CRM · загружен, проверьте отчёт",
                        (Some("rejected"), _) => "CRM · Яндекс отклонил загрузку",
                        (Some("unknown"), _) | (None, Some("unknown")) => {
                            "Требуется сверка доставки"
                        }
                        (Some("skipped"), _) | (None, Some("skipped")) => "Пропущено",
                        (Some(_), _) | (None, Some("pending")) => "В очереди",
                        (None, Some("accepted")) => "Метрика приняла загрузку",
                        _ => "Нет отправки",
                    },
                }
            },
        )
        .collect();
    Ok(view::ValueSummary {
        clicks: visits,
        attributed_orders,
        pending_value,
        confirmed_value: format_money(confirmed),
        orders,
        crm_enabled,
        evidence,
        crm_goal,
    })
}

#[derive(Deserialize)]
pub struct Cost {
    order: uuid::Uuid,
    amount: String,
    evidence: String,
}

pub async fn value_cost(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Form(form): Form<Cost>,
) -> Result<Redirect, AppError> {
    change(actor)?;
    let cost = parse_money(&form.amount)?;
    let evidence = form.evidence.trim();
    if !(4..=160).contains(&evidence.chars().count()) {
        return Err(bad("Укажите номер операции или выписки"));
    }
    let mut tx = state.db.begin().await?;
    sqlx::query("SELECT id FROM orders WHERE id=$1 FOR UPDATE")
        .bind(form.order)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(AppError::NotFound)?;
    let (gross, refunded): (i64, i64) =
        sqlx::query_as("SELECT gross,refunded FROM promotion_order_value WHERE id=$1")
            .bind(form.order)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(AppError::NotFound)?;
    if cost > gross {
        return Err(bad("Комиссия не может превышать сумму оплаты"));
    }
    let previous: Option<(i64, i64, String)> = sqlx::query_as(
        "SELECT acquiring_kopecks,refund_total_kopecks,evidence FROM promotion_bank_costs WHERE order_id=$1",
    ).bind(form.order).fetch_optional(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO promotion_bank_costs(order_id,acquiring_kopecks,refund_total_kopecks,evidence,actor_id)
         VALUES($1,$2,$3,$4,$5) ON CONFLICT(order_id) DO UPDATE SET acquiring_kopecks=excluded.acquiring_kopecks,
            refund_total_kopecks=excluded.refund_total_kopecks,evidence=excluded.evidence,
            actor_id=excluded.actor_id,updated_at=now()",
    ).bind(form.order).bind(cost).bind(refunded).bind(evidence).bind(actor.user_id).execute(&mut *tx).await?;
    sqlx::query("UPDATE promotion_crm_orders SET due_at=now() WHERE order_id=$1 AND status IN ('pending','uploaded')")
        .bind(form.order).execute(&mut *tx).await?;
    audit(&mut tx, actor, "bank_cost", &json!({
        "order":form.order,"previous":previous,"cost":cost,"refunded":refunded,"evidence":evidence,
    }).to_string()).await?;
    tx.commit().await?;
    Ok(Redirect::to("/admin/promotion/value"))
}

#[derive(Deserialize)]
pub struct Settings {
    enable: Option<String>,
    evidence: String,
    goal: String,
}

pub async fn value_settings(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Form(form): Form<Settings>,
) -> Result<Redirect, AppError> {
    change(actor)?;
    let enabled = form.enable.is_some();
    let evidence = form.evidence.trim();
    let goal = form.goal.trim().parse::<i64>().ok().filter(|id| *id > 0);
    if enabled {
        if !(8..=160).contains(&evidence.chars().count()) {
            return Err(bad("Укажите результат проверки на отдельном счётчике"));
        }
        let ready: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM promotion_connections WHERE provider='metrika'
               AND requested_write AND credentials IS NOT NULL AND resource ~ '^[1-9][0-9]{0,9}$')
              AND EXISTS(SELECT FROM site_settings WHERE key='promotion_metrika_live' AND value='true'::jsonb)",
        ).fetch_one(&state.db).await?;
        if !ready {
            return Err(bad(
                "Сначала подключите счётчик с доступом на запись и включите сбор",
            ));
        }
    }
    if let Some(id) = goal {
        let conn = service::connection(&state, "metrika")
            .await?
            .ok_or_else(|| bad("Счётчик не подключён"))?;
        let counter = conn
            .resource
            .parse::<i64>()
            .map_err(|_| bad("Счётчик не выбран"))?;
        let token = service::access_token(&state, &conn).await?;
        let url = format!("https://api-metrika.yandex.net/management/v1/counter/{counter}/goals");
        let goals =
            service::api_json(service::request(&state, reqwest::Method::GET, &url, &token)).await?;
        if !goals["goals"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|row| row["id"].as_i64() == Some(id)))
        {
            return Err(bad("Цель не найдена на текущем счётчике"));
        }
    }
    let mut tx = state.db.begin().await?;
    for (key, value) in [
        ("promotion_crm_enabled", json!(enabled)),
        (
            "promotion_crm_evidence",
            json!(evidence.chars().take(160).collect::<String>()),
        ),
        ("promotion_crm_goal", json!(goal)),
    ] {
        sqlx::query(
            "INSERT INTO site_settings(key,value) VALUES($1,$2)
            ON CONFLICT(key) DO UPDATE SET value=excluded.value,updated_at=now()",
        )
        .bind(key)
        .bind(value)
        .execute(&mut *tx)
        .await?;
    }
    audit(
        &mut tx,
        actor,
        "crm_value",
        if enabled { "enabled" } else { "disabled" },
    )
    .await?;
    tx.commit().await?;
    Ok(Redirect::to("/admin/promotion/value"))
}

pub(super) async fn signals(
    state: &AppState,
) -> Result<std::collections::BTreeMap<i64, view::GoalSignals>, AppError> {
    let ids: Vec<(String, i64)> = sqlx::query_as(
        "SELECT g.event,g.goal_id FROM promotion_goals g JOIN promotion_connections c
           ON c.provider='metrika' AND c.resource=g.counter::text AND c.credentials IS NOT NULL
         WHERE g.event IN ('market_paid','market_free_download')",
    )
    .fetch_all(&state.db)
    .await?;
    let Some((_, legacy_paid)) = ids.iter().find(|(event, _)| event == "market_paid") else {
        return Ok(Default::default());
    };
    let crm: Option<i64> = sqlx::query_scalar(
        "SELECT (g.value#>>'{}')::bigint FROM site_settings g JOIN site_settings e
         ON e.key='promotion_crm_enabled' AND e.value='true'::jsonb
         WHERE g.key='promotion_crm_goal' AND jsonb_typeof(g.value)='number'",
    )
    .fetch_optional(&state.db)
    .await?;
    let paid_key = format!("Conversions_{}_AUTO", crm.unwrap_or(*legacy_paid));
    let free_key = ids
        .iter()
        .find(|(event, _)| event == "market_free_download")
        .map(|(_, id)| format!("Conversions_{id}_AUTO"))
        .unwrap_or_default();

    let rows: Vec<(i64,i64,i64,Option<i64>)> = sqlx::query_as(
        "WITH recent AS (
            SELECT s.report,j FROM promotion_connections c JOIN promotion_snapshots s
              ON s.provider=c.provider AND s.resource=c.resource,
              LATERAL jsonb_array_elements(s.data) j
            WHERE c.provider='direct' AND c.credentials IS NOT NULL
              AND s.report IN ('direct_goals','rub_spend') AND s.fetched_at>now()-interval '1 day'
              AND j->>'CampaignId' ~ '^[0-9]{1,18}$'
              AND j->>'Date' BETWEEN
                ((now() AT TIME ZONE 'Europe/Moscow')::date-7)::text
                AND ((now() AT TIME ZONE 'Europe/Moscow')::date-1)::text
         ), goals AS (
            SELECT (j->>'CampaignId')::bigint id,
                coalesce(sum(CASE WHEN j->>$1 ~ '^[0-9]{1,12}$' THEN (j->>$1)::bigint END),0)::bigint paid,
                coalesce(sum(CASE WHEN j->>$2 ~ '^[0-9]{1,12}$' THEN (j->>$2)::bigint END),0)::bigint free
            FROM recent WHERE report='direct_goals' GROUP BY 1
         ), spend AS (
            SELECT (j->>'CampaignId')::bigint id,sum(CASE WHEN j->>'Cost' ~ '^[0-9]{1,17}$'
                  THEN (j->>'Cost')::numeric END) / 10000 AS kopecks
            FROM recent WHERE report='rub_spend' GROUP BY 1
         )
         SELECT g.id,g.paid,g.free,CASE WHEN g.paid>0 THEN round(s.kopecks/g.paid)::bigint END
         FROM goals g LEFT JOIN spend s USING(id)",
    ).bind(paid_key).bind(free_key).fetch_all(&state.db).await?;
    Ok(rows.into_iter().map(|(id,paid,free,cpa)| (id,view::GoalSignals {
        paid, free, cpa:cpa.map(format_money),
        recommendation: if paid>10 {
            "Для кампании платных модулей можно рассмотреть оптимизацию по оплате"
        } else if free>10 {
            "Выдача файла подходит для отдельной кампании бесплатного модуля. По оплатам пока мало данных"
        } else {
            "Данных пока мало. Продолжайте сбор в пределах утверждённого бюджета"
        },
    })).collect())
}
