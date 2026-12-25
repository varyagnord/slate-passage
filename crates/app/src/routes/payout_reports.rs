use super::{
    auth::{AdminSession, require_same_origin},
    media::seller_id,
    payouts::{bad, strong, valid_date},
};
use crate::{error::AppError, state::AppState};
use axum::{
    Form,
    extract::{Extension, Path, State},
    http::HeaderMap,
    response::Redirect,
};
use serde::Deserialize;
use uuid::Uuid;

#[derive(Deserialize)]
pub struct Publish {
    seller: Uuid,
    month: String,
}
pub async fn publish(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
    Form(f): Form<Publish>,
) -> Result<Redirect, AppError> {
    let month = format!("{}-01", f.month);
    valid_date(&month)?;
    let mut tx = s.db.begin().await?;
    strong(&mut tx, a).await?;
    let legal: String =
        sqlx::query_scalar("SELECT legal_type FROM seller_profiles WHERE user_id=$1 FOR UPDATE")
            .bind(f.seller)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| bad("Профиль автора не найден."))?;
    let unsettled:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM payout_sale_balances v JOIN payout_policy p ON p.singleton WHERE v.seller_id=$1
        AND v.paid_at>=p.starts_at AND v.sale_legal_model='agent'
        AND ((EXISTS(SELECT FROM npd_lines n WHERE n.item_id=v.item_id) AND NOT EXISTS(
              SELECT FROM npd_tax_positions t WHERE t.item_id=v.item_id AND t.period IS NOT NULL))
           OR (coalesce((SELECT period FROM npd_tax_positions t WHERE t.item_id=v.item_id),
                  date_trunc('month',v.paid_at AT TIME ZONE 'Europe/Moscow')::date)=$2::text::date
              AND NOT EXISTS(SELECT FROM payout_report_rows x WHERE x.item_id=v.item_id))))")
        .bind(f.seller).bind(&month).fetch_one(&mut *tx).await?;
    if unsettled {
        return Err(bad(
            "Сначала сверьте возвраты и начисления за весь отчётный месяц.",
        ));
    }
    let report:Option<Uuid>=sqlx::query_scalar("INSERT INTO monthly_agent_reports(seller_id,report_month,legal_type,orders_count,npd_tax_base_kopecks,gross_sales_kopecks,refunds_kopecks,platform_fee_kopecks,seller_net_kopecks)
        SELECT $1,$2::text::date,$3,count(*)::int,sum(line_total_kopecks-gross_refund),sum(line_total_kopecks),sum(gross_refund),sum(fee_after_refund),sum(remaining)
        FROM payout_report_rows v WHERE v.seller_id=$1 AND v.report_period=$2::text::date
        AND $2::text::date<date_trunc('month',now() AT TIME ZONE 'Europe/Moscow')::date
        HAVING count(*)>0
        ON CONFLICT(seller_id,report_month) DO NOTHING RETURNING id")
        .bind(f.seller).bind(&month).bind(legal).fetch_optional(&mut *tx).await?;
    let id=match report{Some(id)=>id,None=>sqlx::query_scalar("SELECT id FROM monthly_agent_reports WHERE seller_id=$1 AND report_month=$2::text::date AND report_month<date_trunc('month',now() AT TIME ZONE 'Europe/Moscow')::date")
        .bind(f.seller).bind(&month).fetch_optional(&mut *tx).await?.ok_or_else(||bad("Нужен завершённый месяц со сверенными начислениями. Расхождения по возвратам требуют сверки."))?};
    let prior: Option<(i32, String,bool)> =
        sqlx::query_as("SELECT revision,state,EXISTS(
        (SELECT item_id,remaining,line_total_kopecks,gross_refund,fee_after_refund,rate,buyer_inn,buyer_name,npd_period
         FROM payout_report_rows v WHERE v.seller_id=r.seller_id AND v.report_period=r.report_month
         EXCEPT SELECT item_id,amount,gross,refunded,fee,npd_rate,npd_buyer_inn,npd_buyer_name,npd_tax_period FROM payout_report_items WHERE report_version=r.id)
        UNION ALL
        (SELECT item_id,amount,gross,refunded,fee,npd_rate,npd_buyer_inn,npd_buyer_name,npd_tax_period FROM payout_report_items WHERE report_version=r.id
         EXCEPT SELECT item_id,remaining,line_total_kopecks,gross_refund,fee_after_refund,rate,buyer_inn,buyer_name,npd_period
         FROM payout_report_rows v WHERE v.seller_id=r.seller_id AND v.report_period=r.report_month))
        FROM current_payout_reports r WHERE report_id=$1")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
    let revision = match prior {
        None => 1,
        Some((n, state, changed)) if state == "objected" || changed => n + 1,
        _ => return Err(bad("Действующая версия отчёта уже опубликована.")),
    };
    let version:Uuid=sqlx::query_scalar("INSERT INTO payout_report_versions(report_id,revision,publisher,auto_accept_at)
        VALUES($1,$2,$3,(SELECT (day+1)::timestamp AT TIME ZONE 'Europe/Moscow' FROM payout_calendar
          WHERE working AND day>(now() AT TIME ZONE 'Europe/Moscow')::date ORDER BY day OFFSET 4 LIMIT 1)) RETURNING id")
        .bind(id).bind(revision).bind(a.user_id).fetch_one(&mut *tx).await?;
    let inserted=sqlx::query("INSERT INTO payout_report_items(report_version,item_id,amount,gross,refunded,fee,npd_rate,npd_buyer_inn,npd_buyer_name,npd_tax_period)
        SELECT $1,v.item_id,v.remaining,v.line_total_kopecks,v.gross_refund,v.fee_after_refund,v.rate,v.buyer_inn,v.buyer_name,v.npd_period
        FROM payout_report_rows v WHERE v.seller_id=$2 AND v.report_period=$3::text::date")
        .bind(version).bind(f.seller).bind(&month).execute(&mut *tx).await?;
    if inserted.rows_affected() == 0 {
        return Err(bad("Нет начислений для отчёта."));
    }
    tx.commit().await?;
    let _ = crate::services::author_notifications::enqueue_event(
        &s.db,
        f.seller,
        crate::services::author_notifications::AuthorEventKind::Payout,
        Some(&format!("payout_report:{version}")),
        &format!("Опубликован отчёт агента за {}", f.month),
        "Проверьте расчёт начислений и примите отчёт в кабинете выплат.",
        "/seller/payouts#reports",
    )
    .await;
    Ok(Redirect::to("/admin/payouts#reports"))
}
#[derive(Deserialize)]
pub struct Decision {
    decision: String,
    #[serde(default)]
    note: String,
}
pub async fn decide(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Form(f): Form<Decision>,
) -> Result<Redirect, AppError> {
    require_same_origin(&s, &headers)?;
    let seller = seller_id(&s, &headers).await?;
    if !matches!(f.decision.as_str(), "accepted" | "objected")
        || f.note.len() > 4000
        || (f.decision == "objected" && f.note.trim().is_empty())
    {
        return Err(bad("Для возражения опишите расхождение."));
    }
    let mut tx = s.db.begin().await?;
    sqlx::query("SELECT user_id FROM seller_profiles WHERE user_id=$1 FOR UPDATE")
        .bind(seller)
        .fetch_one(&mut *tx)
        .await?;
    let accepted = f.decision == "accepted";
    let changed=sqlx::query("INSERT INTO payout_report_decisions(report_version,actor,decision,note)
        SELECT id,$2,$3,$4 FROM current_payout_reports WHERE id=$1 AND seller_id=$2 AND state='published' ON CONFLICT DO NOTHING")
        .bind(id).bind(seller).bind(&f.decision).bind(f.note.trim()).execute(&mut *tx).await?;
    if changed.rows_affected() == 0 {
        return Err(bad("Обновите страницу и проверьте состояние отчёта."));
    }
    if accepted {
        super::npd::enqueue_agent_fee_receipt_for_version(
            &mut tx,
            id,
            s.config.primary_origin.host_str(),
        )
        .await?;
    }
    tx.commit().await?;
    Ok(Redirect::to("/seller/payouts#reports"))
}
pub async fn list(
    s: &AppState,
    seller: Option<Uuid>,
) -> Result<Vec<(String, String, String, String, String)>, AppError> {
    Ok(sqlx::query_as("SELECT r.id::text,u.display_name||' · '||to_char(r.report_month,'MM.YYYY')||' · v'||r.revision,
        r.state,coalesce(to_char(r.auto_accept_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI'),'только явное принятие'),
        coalesce(r.note,'') FROM current_payout_reports r JOIN users u ON u.id=r.seller_id
        WHERE $1::uuid IS NULL OR r.seller_id=$1 ORDER BY r.published_at DESC LIMIT 100").bind(seller).fetch_all(&s.db).await?)
}

pub async fn lines(
    s: &AppState,
    seller: Option<Uuid>,
) -> Result<Vec<(String, String, String, String)>, AppError> {
    Ok(sqlx::query_as("SELECT r.id::text,oi.order_id::text,coalesce(m.title,'Модуль'),concat(CASE WHEN ri.npd_rate=4 THEN 'НПД 4% (физлицо) · ' WHEN ri.npd_rate=6 THEN concat('НПД 6% · ИНН ',coalesce(ri.npd_buyer_inn,'—'),CASE WHEN nullif(btrim(coalesce(ri.npd_buyer_name,'')),'') IS NOT NULL THEN concat(' (',btrim(ri.npd_buyer_name),')') ELSE '' END,' · ') ELSE '' END,'Продажа ',(ri.gross::numeric/100)::numeric(20,2),' ₽ · возвраты ',(ri.refunded::numeric/100)::numeric(20,2),' ₽ · комиссия ',(ri.fee::numeric/100)::numeric(20,2),' ₽ · автору ',(ri.amount::numeric/100)::numeric(20,2))
        FROM current_payout_reports r JOIN payout_report_items ri ON ri.report_version=r.id JOIN order_items oi ON oi.id=ri.item_id
        JOIN modules m ON m.id=oi.module_id WHERE $1::uuid IS NULL OR r.seller_id=$1 ORDER BY r.published_at DESC,oi.order_id")
        .bind(seller).fetch_all(&s.db).await?)
}
