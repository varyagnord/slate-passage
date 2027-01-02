use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    state::AppState,
};
use axum::{
    extract::{Extension, Path, Query, State},
    http::HeaderMap,
    response::Response,
};
use miropencart_templates::{
    Kopecks,
    activity::{Activity, Day, LibraryItem, ModuleRow},
};
use serde::Deserialize;
use time::{Date, Duration, OffsetDateTime};
use uuid::Uuid;

#[derive(Default, Deserialize)]
pub struct Period {
    days: Option<u16>,
    from: Option<String>,
    to: Option<String>,
    page: Option<u32>,
}
fn invalid() -> AppError {
    AppError::BadRequest("Выберите корректный период до 366 дней.".into())
}
fn date(text: &str) -> Result<Date, AppError> {
    let mut parts = text.split('-');
    let year = parts
        .next()
        .and_then(|v| v.parse().ok())
        .ok_or_else(invalid)?;
    let month = parts
        .next()
        .and_then(|v| v.parse::<u8>().ok())
        .and_then(|v| v.try_into().ok())
        .ok_or_else(invalid)?;
    let day = parts
        .next()
        .and_then(|v| v.parse().ok())
        .ok_or_else(invalid)?;
    if parts.next().is_some() || !(2000..=9998).contains(&year) {
        return Err(invalid());
    }
    Date::from_calendar_date(year, month, day).map_err(|_| invalid())
}
fn bounds(p: &Period) -> Result<(Date, Date), AppError> {
    let today = (OffsetDateTime::now_utc() + Duration::hours(3)).date();
    let (a, b) = match (&p.from, &p.to) {
        (Some(a), Some(b)) => (date(a)?, date(b)?),
        (None, None) => {
            let n = p.days.unwrap_or(30);
            if !matches!(n, 7 | 30 | 90) {
                return Err(invalid());
            }
            (today - Duration::days(i64::from(n) - 1), today)
        }
        _ => return Err(invalid()),
    };
    if a > b || (b - a).whole_days() >= 366 {
        return Err(invalid());
    }
    Ok((a, b))
}
fn money(value: i64) -> String {
    match value.cmp(&0) {
        std::cmp::Ordering::Less => format!("−{}", Kopecks(value.saturating_abs())),
        std::cmp::Ordering::Equal => "0 ₽".into(),
        _ => Kopecks(value).to_string(),
    }
}
pub async fn overview(
    State(s): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    h: HeaderMap,
    Query(p): Query<Period>,
) -> Result<Response, AppError> {
    report(s, lang, h, p, None).await
}
pub async fn module(
    State(s): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    h: HeaderMap,
    Path(id): Path<Uuid>,
    Query(p): Query<Period>,
) -> Result<Response, AppError> {
    report(s, lang, h, p, Some(id)).await
}
async fn report(
    s: AppState,
    lang: String,
    h: HeaderMap,
    p: Period,
    id: Option<Uuid>,
) -> Result<Response, AppError> {
    let owner = super::media::seller_id(&s, &h).await?;
    let (a, b) = bounds(&p)?;
    let start = a.to_string();
    let end = b.to_string();
    let mut tx = s.db.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let title = if let Some(id) = id {
        sqlx::query_scalar("SELECT title FROM modules WHERE id=$1 AND seller_id=$2")
            .bind(id)
            .bind(owner)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(AppError::NotFound)?
    } else {
        "Мои модули".to_owned()
    };
    let seller_username: String = sqlx::query_scalar(
        "SELECT coalesce(username, '') FROM users WHERE id = $1",
    )
    .bind(owner)
    .fetch_optional(&mut *tx)
    .await?
    .unwrap_or_default();
    let launch_cfg: (String,i32,i64,i16) = sqlx::query_as(
        "SELECT CASE WHEN p.joining_id IS NOT NULL OR (CASE WHEN p.starts_on_first_publish THEN p.first_published_at ELSE p.started_at END)
                          + make_interval(days=>p.promo_zero_days)>now() THEN p.promo_zero_scope ELSE 'disabled' END,
                coalesce(p.promo_zero_sales_limit,0),coalesce(p.promo_zero_gmv_cap_kopecks,0),
                coalesce(p.direct_traffic_fee_bps,d.direct_traffic_fee_bps)
         FROM author_fee_policy d LEFT JOIN first50_active p ON p.seller_id=$1
         WHERE d.singleton"
    ).bind(owner).fetch_one(&mut *tx).await?;
    let direct_pct = super::growth_program::pct_input(launch_cfg.3);
    let mut launch_program_banner = format!("По вашей прямой ссылке или авторскому промокоду ставка — {direct_pct}%, если она выгоднее текущего тарифа.");
    let mut windows = std::collections::HashMap::new();
    let membership: Option<(i16,String,String,String,String,i64)> = sqlx::query_as(
        "SELECT p.slot_number,coalesce(p.launch_rate::text,''),
         to_char(stage1_ends_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI'),
         to_char(stage2_ends_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI'),
         to_char(catalog_until AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI'),
         coalesce((SELECT saved FROM first50_totals WHERE participant=p.id),0)
         FROM first50_active p WHERE seller_id=$1 AND joining_id IS NOT NULL"
    ).bind(owner).fetch_optional(&mut *tx).await?;
    let mut launch_summary=String::new();
    if let Some((number,rate,first,second,catalog,saved)) = &membership {
        let current = rate.parse::<i16>().map(|r|format!("{}%",super::growth_program::pct_input(r)))
            .unwrap_or_else(|_| "базовый тариф".to_owned());
        launch_summary = format!("Первые 50 авторов · № {number}  /  Ставка вне квоты — {current}  /  Экономия за всё время — {}",money(*saved));
        launch_program_banner = format!("5% до {first}, затем 10% до {second}. Новые модули участвуют до {catalog} (МСК). При сублицензии +5 п. п. {launch_program_banner}");
        let dates: Vec<(Uuid,String)> = sqlx::query_as(
          "SELECT module_id,to_char(expires AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI')
           FROM first50_windows WHERE seller_id=$1 AND expires>now()")
          .bind(owner).fetch_all(&mut *tx).await?;
        windows.extend(dates);
    }
    let mut lifetime_usage = std::collections::HashMap::new();
    if launch_cfg.0 != "disabled" && launch_cfg.1>0 && launch_cfg.2>0 {
        launch_program_banner.push_str(" До оплаты квота временно резервируется. Просроченный резерв освобождается.");
        let usage: Vec<(Uuid,i64,i64,i64)> = sqlx::query_as(
            "SELECT module_id,count(*),sum(line_total_kopecks)::bigint,count(*) FILTER (WHERE NOT paid)
             FROM author_quota_items WHERE seller_id=$1 GROUP BY module_id"
        ).bind(owner).fetch_all(&mut *tx).await?;
        for (mid, count, gross, reserved) in usage { lifetime_usage.insert(mid, (count,gross,reserved)); }
    }
    let seller_total_sales: i64 = lifetime_usage.values().map(|v| v.0).sum();
    let seller_total_gmv: i64 = lifetime_usage.values().map(|v| v.1).sum();
    let seller_reserved: i64 = lifetime_usage.values().map(|v| v.2).sum();
    let origin = s.config.primary_origin.as_str().trim_end_matches('/');

    let raw:Vec<(Uuid,String,String,String,bool,i64,i64,i64,i64,Option<String>,i64,i64,i64,i64,i64)>=sqlx::query_as(
        "WITH downloads AS (
           SELECT module_id,sum(total)::bigint n FROM module_issue_days
           WHERE seller_id=$1 AND ($4::uuid IS NULL OR module_id=$4) AND day BETWEEN $2::text::date AND $3::text::date GROUP BY module_id),
         trade AS MATERIALIZED (
           SELECT module_id,count(DISTINCT order_id) FILTER(WHERE kind='sale') orders,sum(qty)::bigint qty,
                  sum(gross)::bigint gross,sum(refund)::bigint refunds,sum(credit)::bigint credit
           FROM author_trades($1,$4) WHERE seller_id=$1 AND ($4::uuid IS NULL OR module_id=$4)
             AND at>=($2::text::date::timestamp AT TIME ZONE 'Europe/Moscow')
             AND at<(($3::text::date+1)::timestamp AT TIME ZONE 'Europe/Moscow')
           GROUP BY GROUPING SETS ((module_id),()))
         SELECT m.id,m.slug,m.title,m.status,m.is_free,coalesce(d.n,0),coalesce(t.orders,0),coalesce(t.qty,0),coalesce(t.gross,0),m.cover_url,
                total.orders,coalesce(total.qty,0),coalesce(total.gross,0),coalesce(total.refunds,0),coalesce(total.credit,0)
         FROM modules m LEFT JOIN downloads d ON d.module_id=m.id LEFT JOIN trade t ON t.module_id=m.id
         CROSS JOIN trade total WHERE total.module_id IS NULL AND m.seller_id=$1 AND ($4::uuid IS NULL OR m.id=$4)
         ORDER BY m.updated_at DESC,m.id DESC")
        .bind(owner).bind(&start).bind(&end).bind(id).fetch_all(&mut *tx).await?;
    let (orders,qty,gross,refunds,credit)=raw.first().map(|r|(r.10,r.11,r.12,r.13,r.14)).unwrap_or_default();
    let rows: Vec<_> = raw
        .into_iter()
        .map(
            |(mid, slug, title, status, free, downloads, orders, qty, gross, cover, ..)| {
                let (scope, sales_lim, gmv_cap, _) = &launch_cfg;
                let mut promo_zero_label = if free || (membership.is_some() && !windows.contains_key(&mid)) {
                    String::new()
                } else if scope != "disabled"
                    && *sales_lim > 0
                    && *gmv_cap > 0
                {
                    let (used_s, used_g, reserved) = if scope == "per_module" {
                        lifetime_usage.get(&mid).copied().unwrap_or((0, 0, 0))
                    } else {
                        (seller_total_sales, seller_total_gmv, seller_reserved)
                    };
                    if reserved > 0 {
                        format!("0% · оплачено {} из {sales_lim} · в резерве {reserved} · занято {} из {}", used_s - reserved, money(used_g), money(*gmv_cap))
                    } else if used_s < i64::from(*sales_lim) && used_g < *gmv_cap {
                        format!(
                            "0% · осталось {} из {} продаж · {} из {}",
                            i64::from(*sales_lim) - used_s,
                            sales_lim,
                            money(*gmv_cap - used_g),
                            money(*gmv_cap)
                        )
                    } else {
                        "0% квота выбрана → ступень тарифа".to_owned()
                    }
                } else {
                    String::new()
                };
                if let Some(expiry) = windows.get(&mid) {
                    promo_zero_label.push_str(&format!(" · до {expiry} МСК"));
                }
                let direct_ref_url = if !free && !seller_username.is_empty() && status == "published" {
                    format!("{origin}/module/{slug}?ref=author-{seller_username}")
                } else {
                    String::new()
                };
                ModuleRow {
                    cover: super::cloud_checkout::cover_path(cover),
                    code: status.clone(),
                    id: mid.to_string(),
                    slug,
                    title,
                    status: match status.as_str() {
                        "published" => "Опубликован",
                        "archived" => "В архиве",
                        "draft" => "Черновик",
                        "pending_review" => "На модерации",
                        _ => "Отклонён",
                    }
                    .into(),
                    free,
                    downloads,
                    orders,
                    qty,
                    gross: money(gross),
                    promo_zero_label,
                    direct_ref_url,
                }
            },
        )
        .collect();
    let tracking:String=sqlx::query_scalar("SELECT to_char(started_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY') FROM download_tracking").fetch_one(&mut *tx).await?;
    let path = id.map_or("/seller/modules".into(), |id| {
        format!("/seller/modules/{id}/statistics")
    });
    let page = p.page.unwrap_or(1).clamp(1, 100000);
    let link = |n| format!("{path}?from={start}&to={end}&page={n}#operations");
    let mut next = String::new();
    let mut prev = String::new();
    let mut historic = 0;
    let (mut versions, mut days, mut operations) = (vec![], vec![], vec![]);
    if let Some(id) = id {
        historic = sqlx::query_scalar(
            "SELECT total FROM previous_paid_downloads WHERE seller_id=$1 AND module_id=$2",
        )
        .bind(owner)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .unwrap_or(0);
        versions=sqlx::query_as("SELECT version,label,sum(total)::bigint FROM module_issue_days WHERE seller_id=$1 AND module_id=$2 AND day BETWEEN $3::text::date AND $4::text::date GROUP BY version,label ORDER BY sum(total) DESC,version,label").bind(owner).bind(id).bind(&start).bind(&end).fetch_all(&mut *tx).await?;
        let timeline:Vec<(String,i64,i64)>=sqlx::query_as("WITH span AS (SELECT ($3::text::date+i) AS day FROM generate_series(0,$4::text::date-$3::text::date) i),
        d AS (SELECT day,sum(total)::bigint n FROM module_issue_days WHERE seller_id=$1 AND module_id=$2 AND day BETWEEN $3::text::date AND $4::text::date GROUP BY day),
        t AS (SELECT (at AT TIME ZONE 'Europe/Moscow')::date AS day,count(DISTINCT order_id) n FROM author_trades($1,$2) WHERE seller_id=$1 AND module_id=$2 AND kind='sale' AND at>=($3::text::date::timestamp AT TIME ZONE 'Europe/Moscow') AND at<(($4::text::date+1)::timestamp AT TIME ZONE 'Europe/Moscow') GROUP BY 1)
        SELECT span.day::text,coalesce(d.n,0),coalesce(t.n,0) FROM span LEFT JOIN d USING(day) LEFT JOIN t USING(day) ORDER BY span.day DESC").bind(owner).bind(id).bind(&start).bind(&end).fetch_all(&mut *tx).await?;
        let peak = timeline
            .iter()
            .map(|(_, n, q)| n + q)
            .max()
            .unwrap_or(1)
            .max(1);
        days = timeline
            .into_iter()
            .map(|(date, downloads, sales)| Day {
                date,
                downloads,
                sales,
                width: (downloads + sales) * 100 / peak,
            })
            .collect();
        let data:Vec<(String,String,Uuid,i64,i64,i64,String,i32)>=sqlx::query_as("SELECT to_char(at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI'),kind,order_id,gross,refund,credit,reference,qty FROM author_trades($1,$2) WHERE seller_id=$1 AND module_id=$2 AND at>=($3::text::date::timestamp AT TIME ZONE 'Europe/Moscow') AND at<(($4::text::date+1)::timestamp AT TIME ZONE 'Europe/Moscow') ORDER BY at DESC,reference,kind LIMIT 26 OFFSET $5").bind(owner).bind(id).bind(&start).bind(&end).bind(i64::from(page-1)*25).fetch_all(&mut *tx).await?;
        if data.len() > 25 {
            next = link(page + 1);
        }
        if page > 1 {
            prev = link(page - 1);
        }
        operations = data
            .into_iter()
            .take(25)
            .map(|(at, kind, order, g, r, c, reference, qty)| {
                (
                    at,
                    if kind == "sale" {
                        "Продажа"
                    } else {
                        "Возврат"
                    }
                    .into(),
                    order.to_string(),
                    money(g - r),
                    money(c),
                    reference,
                    qty,
                )
            })
            .collect();
    }
    tx.commit().await?;
    let view = Activity {
        admin:super::auth::admin_session(&s,&h).await?.is_some(),
        lang,
        path,
        preset:if p.from.is_some(){0}else{p.days.unwrap_or(30)},
        title,
        start,
        end,
        id: id.map(|v| v.to_string()).unwrap_or_default(),
        downloads: rows.iter().map(|r| r.downloads).sum(),
        rows,
        orders,
        qty,
        gross: money(gross),
        net: money(gross - refunds),
        credit: money(credit),
        refunds: money(refunds),
        tracking,
        historic,
        versions,
        days,
        operations,
        next,
        prev,
        launch_program_banner,launch_summary,
    };
    let mut response = if crate::delivery::hx_target_is(&h,"section","author-report")
    {
        super::session::no_store(HtmlTemplate(view.as_report()))
    } else {
        super::session::no_store(HtmlTemplate(view))
    };
    response.headers_mut().append(
        axum::http::header::VARY,
        axum::http::HeaderValue::from_static("HX-Request, HX-Target"),
    );
    Ok(response)
}

pub async fn library(
    s: &AppState,
    buyer: Uuid,
    lang: &str,
    page: u32,
) -> Result<(Vec<LibraryItem>, bool), AppError> {
    let rows:Vec<(Uuid,String,String,String,String,String,bool,bool,Option<Uuid>,Option<String>,bool)>=sqlx::query_as("WITH entries AS (
      SELECT module_id,last_issued at,NULL::uuid ord,false active FROM buyer_free_modules WHERE buyer_id=$1 UNION ALL
      SELECT i.module_id,o.paid_at,o.id,o.status='paid' AND i.refunded_by IS NULL FROM orders o JOIN order_items i ON i.order_id=o.id LEFT JOIN cloudpayments_orders c ON c.order_id=o.id LEFT JOIN business_orders b ON b.order_id=o.id WHERE o.buyer_id=$1 AND o.paid_at IS NOT NULL AND o.status IN ('paid','refunded') AND ((o.provider='cloudpayments' AND NOT c.is_test AND NOT c.smoke) OR (o.provider='bank_invoice' AND NOT b.is_test AND b.reconciliation='verified'))),
      grouped AS (SELECT module_id,max(at) at,bool_or(active) AS active,(array_agg(ord ORDER BY active DESC,at DESC,ord) FILTER(WHERE ord IS NOT NULL))[1] ord FROM entries GROUP BY module_id)
      SELECT m.id,m.title,m.slug,coalesce(m.cover_url,''),m.current_version,m.status,m.public_archive,m.is_free,g.ord,(SELECT d.slug FROM module_docs_pages d WHERE d.module_id=m.id AND d.is_published ORDER BY d.sort_order,d.id LIMIT 1),((m.status='published' AND m.is_free) OR (g.active AND NOT m.is_free AND (m.status='published' OR (m.status='archived' AND m.public_archive))))
      FROM grouped g JOIN modules m ON m.id=g.module_id ORDER BY g.at DESC,m.id LIMIT 13 OFFSET $2")
     .bind(buyer).bind(i64::from(page.saturating_sub(1))*12).fetch_all(&s.db).await?;
    let more = rows.len() > 12;
    let accessible: Vec<_> = rows.iter().take(12).filter(|r| r.10).map(|r| r.0).collect();
    let mut downloads = super::downloads::available_for_modules(s, &accessible, Some(buyer)).await?;
    let mut result = vec![];
    for (id, title, slug, cover, version, status, archived, free, order, doc, _) in
        rows.into_iter().take(12)
    {
        let page = status == "published" || status == "archived" && archived;
        let files = downloads.remove(&id).unwrap_or_default();
        let version = files.first().map(|f| f.version.clone()).unwrap_or(version);
        let docs = doc
            .filter(|_| page)
            .map(|c| {
                format!(
                    "{}{}",
                    s.config.docs_origin.as_str().trim_end_matches('/'),
                    miropencart_templates::locale::path(lang, &format!("/{slug}/{c}"))
                )
            })
            .unwrap_or_default();
        result.push(LibraryItem {
            title,
            slug,
            cover,
            version,
            status: if status == "archived" {
                "В архиве"
            } else if files.is_empty() {
                "Скачивание недоступно"
            } else if free {
                "Бесплатный модуль"
            } else {
                "Куплен"
            },
            page,
            docs,
            order: order.map(|v| v.to_string()).unwrap_or_default(),
            files,
        });
    }
    Ok((result, more))
}
