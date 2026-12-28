//! Direct licence sales. Never reassign a job after dispatch, even after a timeout.
use super::{
    auth::{AdminSession, require_same_origin},
    visitor,
};
use crate::{error::AppError, state::AppState};
use axum::{
    Form, Json,
    extract::{Extension, State},
    http::HeaderMap,
    response::{Redirect, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use subtle::ConstantTimeEq;
use uuid::Uuid;

fn configured(state: &AppState) -> bool {
    state.config.cloudpayments_live_scope == "smoke"
        && state.config.cloudpayments_mode == "live"
        && state.config.cloudpayments_fiscal_mode == "cloud_checks"
        && state.config.cloudpayments_smoke_module == "store-contact-schema"
        && state.config.primary_origin.as_str() == "https://miropencart.ru/"
        && !state.config.cloudpayments_public_id.is_empty()
        && std::env::var("MSPOS_ONLY_TERMINAL").as_deref()
            == Ok(state.config.cloudpayments_public_id.as_str())
        && std::env::var("MSPOS_ACCEPTANCE").as_deref() == Ok("ofd_verified_no_provider_receipts")
        && std::env::var("MSPOS_MAIL").is_ok_and(|v| matches!(v.as_str(), "site" | "ofd"))
        && key().is_some()
}
fn key() -> Option<String> {
    std::env::var("MSPOS_DEVICE_SECRET")
        .ok()
        .filter(|v| v.len() == 64 && v.bytes().all(|c| c.is_ascii_hexdigit()))
}
pub(super) fn allowed(state: &AppState) -> bool {
    configured(state)
}
pub(super) fn label(route: &str) -> &'static str {
    match route {
        "pause" => "Приём новых оплат приостановлен",
        "mspos" => "Собственная касса MSPOS-K",
        "cloud_checks" => "Cloud-Чеки",
        "cloud_kassir_own_kkt" => "CloudKassir",
        _ => "Прежняя настройка сервера",
    }
}

pub(super) fn ready(s: &AppState, route: &str, alive: bool) -> bool {
    let c = &s.config;
    if !super::cloud_checkout::available(s) {
        return false;
    }
    match route {
        "mspos" => alive && configured(s),
        "cloud_checks" => c.cloudpayments_fiscal_mode == "cloud_checks",
        "cloud_kassir_own_kkt" => {
            !c.cloudkassir_api_secret.trim().is_empty()
                && !c.cloudkassir_api_secret.contains("replace_me")
                && (c.cloudpayments_fiscal_mode == route
                    || (c.cloudpayments_live_scope == "smoke"
                        && std::env::var("CLOUDKASSIR_TERMINAL").as_deref()
                            == Ok(c.cloudpayments_public_id.as_str())))
        }
        _ => false,
    }
}

fn transition(current: &str, next: &str, revision: i64, expected: i64, ready: bool) -> bool {
    revision == expected
        && current != next
        && (next == "pause"
            || (current == "pause"
                && ready
                && matches!(next, "mspos" | "cloud_checks" | "cloud_kassir_own_kkt")))
}

pub(crate) async fn mode(
    tx: &mut Transaction<'_, Postgres>,
    s: &AppState,
) -> Result<String, AppError> {
    let (mode,alive):(String,bool)=sqlx::query_as("SELECT mode,coalesce(alive_until>clock_timestamp() AND terminal=$1,false) FROM mspos_control FOR SHARE")
        .bind(&s.config.cloudpayments_public_id).fetch_one(&mut **tx).await?;
    // A legacy default must never silently override a terminal reserved for MSPOS.
    let pinned = std::env::var("MSPOS_ONLY_TERMINAL").as_deref()
        == Ok(s.config.cloudpayments_public_id.as_str());
    let mode = if mode == "configured" && !pinned {
        s.config.cloudpayments_fiscal_mode.clone()
    } else {
        mode
    };
    if !ready(s, &mode, alive) {
        return Err(AppError::BadRequest(
            "Приём карт приостановлен для проверки кассы.".into(),
        ));
    }
    Ok(mode)
}
#[derive(Deserialize)]
pub struct Choice {
    mode: String,
    revision: i64,
}
pub async fn change(
    State(s): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    headers: HeaderMap,
    Form(f): Form<Choice>,
) -> Result<Redirect, AppError> {
    require_same_origin(&s, &headers)?;
    if actor.user_id != super::admin_access::OWNER || !actor.fresh {
        return Err(AppError::Forbidden);
    }
    let mut tx = s.db.begin().await?;
    let (mode,rev,alive):(String,i64,bool)=sqlx::query_as("SELECT mode,revision,coalesce(alive_until>clock_timestamp() AND terminal=$1,false) FROM mspos_control FOR UPDATE")
        .bind(&s.config.cloudpayments_public_id).fetch_one(&mut *tx).await?;
    if !transition(&mode,&f.mode,rev,f.revision,ready(&s,&f.mode,alive))
        || (f.mode!="pause" && sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM cloudpayments_orders p JOIN orders o ON o.id=p.order_id
         WHERE NOT p.is_test AND p.terminal_public_id=$1 AND ((o.status='pending' AND p.expires_at>now()) OR o.fiscal_receipt_status IN ('submitted','refund_submitted'))) OR EXISTS(SELECT FROM mspos_jobs WHERE ofd_at IS NULL)
         OR EXISTS(SELECT FROM exchange_card_orders c JOIN exchange_deals d ON d.id=c.deal_id
 WHERE c.terminal=$1 AND (d.status IN ('awaiting_funding','in_progress','disputed') OR (c.refund_request IS NOT NULL AND c.refunded_tx IS NULL)))
 OR EXISTS(SELECT FROM subscription_invoices WHERE terminal_public_id=$1 AND NOT is_test AND status='pending' AND voided_at IS NULL AND (expires_at IS NULL OR expires_at>now()))")
         .bind(&s.config.cloudpayments_public_id).fetch_one(&mut *tx).await?) {
        return Err(AppError::BadRequest("Обновите страницу. Проверьте паузу, незавершённые расчёты и допуск терминала.".into()))
    }
    sqlx::query("UPDATE mspos_control SET mode=$1,revision=revision+1")
        .bind(&f.mode)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO mspos_audit(revision,actor,mode) VALUES($1,$2,$3)")
        .bind(rev + 1)
        .bind(actor.user_id)
        .bind(f.mode)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Redirect::to("/admin/payments#mspos"))
}
pub(super) async fn queue(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    refund: Option<(&str, i64)>,
) -> Result<(), AppError> {
    let Some((total, raw)) = sqlx::query_as::<_, (i64, Value)>(
        "SELECT o.total_kopecks,o.fiscal_receipt_payload FROM orders o
        JOIN cloudpayments_orders p ON p.order_id=o.id AND p.fiscal_source='mspos' WHERE o.id=$1",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?
    else {
        return Ok(());
    };
    let (op, kind, amount, body) = if let Some((reference, n)) = refund {
        (
            format!("cloud:{reference}"),
            "IncomeReturn",
            n,
            if raw["cloudpayments"]["customerReceipt"]["Items"].as_array().is_some_and(|x|x.len()>1){
                let positions:Vec<i32>=sqlx::query_scalar("SELECT receipt_position FROM order_items WHERE order_id=$1 AND refunded_by=$2 ORDER BY receipt_position")
                .bind(id).bind(reference).fetch_all(&mut **tx).await?;
                super::basket::selected_receipt(raw,&positions,n)?
            } else {super::cloud_refunds::refund_snapshot(&raw, total, n)?},
        )
    } else {
        ("sale".into(), "Income", total, raw)
    };
    sqlx::query("INSERT INTO mspos_jobs(order_id,operation,kind,amount,body) VALUES($1,$2,$3,$4,$5) ON CONFLICT(order_id,operation) DO NOTHING")
        .bind(id).bind(op).bind(kind).bind(amount).bind(&body["cloudpayments"]["customerReceipt"]).execute(&mut **tx).await?;
    Ok(())
}
#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Device {
    Heartbeat {
        #[serde(default)]
        catalog: bool,
        #[serde(default)]
        agent_sdk: bool,
        ready: bool,
        register_reserved: bool,
        unresolved: bool,
        zone: i32,
        registration: String,
        storage: String,
        shift_open: bool,
        ofd_queue: i32,
    },
    Pull,
    Confirm {
        id: Uuid,
        proof: Proof,
        ofd: bool,
    },
}
#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Proof {
    #[serde(rename = "fn")]
    storage: String,
    fd: u32,
    fp: u32,
    registration: String,
    amount: i64,
    kind: String,
    timestamp: String,
}
fn number(s: &str) -> bool {
    s.len() == 16 && s.bytes().all(|c| c.is_ascii_digit()) && s.bytes().any(|c| c != b'0')
}
fn verified(p: &Proof) -> bool {
    p.fd > 0
        && p.fp > 0
        && number(&p.storage)
        && number(&p.registration)
        && std::env::var("MSPOS_FN").as_deref() == Ok(p.storage.as_str())
        && std::env::var("MSPOS_RN").as_deref() == Ok(p.registration.as_str())
        && time::OffsetDateTime::parse(&p.timestamp, &time::format_description::well_known::Rfc3339)
            .is_ok_and(|d| {
                d.offset().whole_seconds() == 10800
                    && d.unix_timestamp() <= time::OffsetDateTime::now_utc().unix_timestamp() + 300
            })
}
pub async fn exchange(
    State(s): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<Device>,
) -> Result<Response, AppError> {
    let Some(token) = key() else {
        return Err(AppError::NotFound);
    };
    let bearer = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    if !bool::from(token.as_bytes().ct_eq(bearer.as_bytes())) {
        return Err(AppError::Forbidden);
    }
    let terminal = &s.config.cloudpayments_public_id;
    let v3=headers.get("x-miro-npd-offset").is_some_and(|v|v=="3");
    let fee_ready=v3 && headers.get("x-miro-npd-fee").is_some_and(|v|v=="1");
    let fee_return=headers.get("x-miro-fee-return").is_some_and(|v|v=="1");
    let exchange_sdk=headers.get("x-miro-exchange").is_some_and(|v|v=="1");
    let subscription_sdk=headers.get("x-miro-subscriptions").is_some_and(|v|v=="1");
    let mut tx = s.db.begin().await?;
    let result = match req {
        Device::Heartbeat {
            catalog,agent_sdk,
            ready,
            register_reserved,
            unresolved,
            zone,
            registration,
            storage,
            shift_open,
            ofd_queue,
        } => {
            let ready = ready
                && register_reserved
                && !unresolved
                && zone == 2
                && std::env::var("MSPOS_FN").as_deref() == Ok(storage.as_str())
                && std::env::var("MSPOS_RN").as_deref() == Ok(registration.as_str())
                && configured(&s)
                && ofd_queue == 0
                && ["MSPOS_FN", "MSPOS_RN"]
                    .iter()
                    .all(|n| std::env::var(n).is_ok_and(|v| number(&v)));
            sqlx::query("UPDATE mspos_control SET fee_return_sdk=$10,exchange_sdk=$9,sale_fee_sdk=$8,subscription_sdk=$7,agent_sdk=$6,catalog=$5,last_contact=now(),shift_open=$1,ofd_queue=$2,terminal=$3,
                alive_until=CASE WHEN $4 AND NOT EXISTS(SELECT FROM mspos_jobs WHERE claimed_at IS NOT NULL AND proof IS NULL) THEN now()+interval '60 seconds' END")
                .bind(shift_open).bind(ofd_queue).bind(terminal).bind(ready).bind(catalog).bind(agent_sdk).bind(subscription_sdk).bind(fee_ready).bind(exchange_sdk).bind(fee_return).execute(&mut *tx).await?;
            json!({"ready":ready,"npd_offset_v3":v3})
        }
        Device::Pull => {
            if !configured(&s) {
                return Err(AppError::Forbidden);
            }
            let active:bool=sqlx::query_scalar("SELECT coalesce(terminal=$1 AND alive_until>clock_timestamp(),false) FROM mspos_control FOR UPDATE")
                .bind(terminal).fetch_one(&mut *tx).await?;
            if !active {
                return Err(AppError::Forbidden);
            }
            // Pausing new payments must not strand an already captured payment.
            let task=sqlx::query_scalar::<_,Value>("WITH next AS (SELECT j.id FROM mspos_jobs j
                 LEFT JOIN cloudpayments_orders p ON j.order_id=p.order_id
                 LEFT JOIN agency_fee_events af ON af.id=j.agency_event
                 LEFT JOIN exchange_card_receipts xr ON xr.id=j.exchange_receipt
                 LEFT JOIN exchange_card_orders xc ON xc.deal_id=xr.deal_id
                 LEFT JOIN subscription_receipt_jobs sj ON sj.request_id=j.subscription_job
                 LEFT JOIN subscription_invoices si ON si.id=sj.invoice_id
                 WHERE j.claimed_at IS NULL AND (
                    (af.terminal=$1 AND $2 AND (SELECT sale_fee_sdk FROM mspos_control)
                     AND ((af.deal_id IS NOT NULL AND (NOT EXISTS(SELECT FROM exchange_card_orders WHERE deal_id=af.deal_id)
                          OR EXISTS(SELECT FROM exchange_card_receipts cr JOIN mspos_jobs cj ON cj.exchange_receipt=cr.id
                                    WHERE cr.deal_id=af.deal_id AND cr.phase='offset' AND cj.proof IS NOT NULL)))
                        OR ($4 AND af.original IS NOT NULL AND EXISTS(SELECT FROM mspos_jobs orig WHERE orig.id=af.original AND orig.ofd_at IS NOT NULL)))) OR
                    ($2 AND j.fee_order IS NOT NULL AND (SELECT sale_fee_sdk FROM mspos_control)
                      AND EXISTS(SELECT FROM mspos_jobs sale WHERE sale.order_id=j.fee_order
                        AND sale.operation='sale' AND sale.terminal=$1 AND sale.proof IS NOT NULL)
                      AND NOT EXISTS(SELECT FROM marketplace_refund_operations r WHERE r.order_id=j.fee_order)
                      AND j.created_at>now()-interval '10 minutes')
                    OR (p.terminal_public_id=$1 AND p.fiscal_source='mspos') OR
                    (xc.terminal=$1 AND $3 AND (SELECT exchange_sdk AND agent_sdk FROM mspos_control)
                     AND (xr.phase='prepay' OR EXISTS(SELECT FROM exchange_card_receipts r JOIN mspos_jobs sale ON sale.exchange_receipt=r.id
                      WHERE r.deal_id=xr.deal_id AND r.phase='prepay' AND sale.ofd_at IS NOT NULL))) OR
                    (si.terminal_public_id=$1 AND si.fiscal_source='mspos' AND NOT si.is_test AND sj.state='pending'
                     AND (SELECT subscription_sdk FROM mspos_control)
                     AND (sj.kind='income' OR EXISTS(SELECT FROM subscription_receipt_jobs sale WHERE sale.invoice_id=sj.invoice_id AND sale.kind='income' AND sale.state='issued'))))
                 AND NOT EXISTS(SELECT FROM mspos_jobs WHERE claimed_at IS NOT NULL AND proof IS NULL)
                 AND (j.agency_event IS NOT NULL OR j.exchange_receipt IS NOT NULL OR j.subscription_job IS NOT NULL OR j.kind='Income' OR EXISTS(SELECT FROM mspos_jobs sale WHERE sale.order_id=j.order_id
                    AND sale.kind='Income' AND sale.proof IS NOT NULL))
                 ORDER BY j.created_at,j.id LIMIT 1 FOR UPDATE OF j)
                 UPDATE mspos_jobs SET claimed_at=now(),terminal=$1 FROM next WHERE mspos_jobs.id=next.id
                 RETURNING jsonb_build_object('id',mspos_jobs.id,'kind',kind,'amount',amount,'receipt',body,'source',CASE WHEN agency_event IS NOT NULL THEN CASE WHEN kind='IncomeReturn' THEN 'mspos-fee-return-v1' ELSE 'mspos-npd-offset-v3' END WHEN exchange_receipt IS NOT NULL THEN 'mspos-exchange-v1' WHEN fee_order IS NULL THEN 'mspos' ELSE 'mspos-npd-offset-v3' END)")
                .bind(terminal).bind(fee_ready).bind(exchange_sdk).bind(fee_return).fetch_optional(&mut *tx).await?;
            if task.is_some() {
                sqlx::query("UPDATE mspos_control SET alive_until=NULL")
                    .execute(&mut *tx)
                    .await?;
            }
            json!({"task":task})
        }
        Device::Confirm { id, proof, ofd } => {
            if !verified(&proof) || terminal.is_empty() {
                return Err(AppError::Forbidden);
            }
            let (order,subscription_job,fee_order,exchange_receipt):(Option<Uuid>,Option<Uuid>,Option<Uuid>,Option<Uuid>)=sqlx::query_as("SELECT order_id,subscription_job,fee_order,coalesce(exchange_receipt,agency_event) FROM mspos_jobs
                WHERE id=$1 AND terminal=$2 AND claimed_at IS NOT NULL AND kind=$3 AND amount=$4
                AND $5::text::timestamptz>=created_at-interval '5 minutes' FOR UPDATE")
                .bind(id).bind(terminal).bind(&proof.kind).bind(&proof.amount).bind(&proof.timestamp)
                .fetch_optional(&mut *tx).await?.ok_or(AppError::Forbidden)?;
            if let Some(order_id)=order {
                sqlx::query("SELECT id FROM orders WHERE id=$1 FOR UPDATE").bind(order_id).fetch_one(&mut *tx).await?;
            } else if subscription_job.is_none() && fee_order.is_none() && exchange_receipt.is_none(){return Err(AppError::Forbidden)}
            let previous: Option<Value> =
                sqlx::query_scalar("SELECT proof FROM mspos_jobs WHERE id=$1 FOR UPDATE")
                    .bind(id)
                    .fetch_one(&mut *tx)
                    .await?;
            let data = json!(proof);
            if previous.as_ref().is_some_and(|p| p != &data) {
                return Err(AppError::Forbidden);
            }
            let first: bool =
                sqlx::query_scalar("SELECT ofd_at IS NULL FROM mspos_jobs WHERE id=$1")
                    .bind(id)
                    .fetch_one(&mut *tx)
                    .await?;
            sqlx::query("UPDATE mspos_jobs SET proof=$2,ofd_at=coalesce(ofd_at,CASE WHEN $3 THEN now() END) WHERE id=$1")
                .bind(id).bind(data).bind(ofd).execute(&mut *tx).await?;
            if ofd && first {
                if std::env::var("MSPOS_MAIL").as_deref() == Ok("ofd") {
                    sqlx::query("UPDATE mspos_jobs SET delivery='ofd' WHERE id=$1")
                        .bind(id)
                        .execute(&mut *tx)
                        .await?;
                }
                if let Some(order)=order {
                sqlx::query("INSERT INTO cloudkassir_receipts(id,order_id,kind,amount_kopecks,fiscal_number,document_number,
                    fiscal_sign,receipt_url,source,confirmed_at,refund_transaction_id)
                    SELECT 'mspos-'||id,order_id,kind,amount,$2,$3,$4,$5,'mspos',now(),
                    CASE WHEN kind='IncomeReturn' THEN substr(operation,7) END FROM mspos_jobs WHERE id=$1")
                    .bind(id).bind(&proof.storage).bind(proof.fd.to_string()).bind(proof.fp.to_string())
                    .bind(crate::services::receipt_mail::kontur_url(&proof.storage,&proof.fd.to_string(),&proof.fp.to_string())).execute(&mut *tx).await?;
                super::cloud_checkout::reconcile_receipts(&mut tx, order).await?; }
            }
            json!({"id":id,"recorded":true})
        }
    };
    tx.commit().await?;
    Ok(visitor::no_store(Json(result)))
}

#[cfg(test)]
mod tests {
    use super::transition;
    #[test]
    fn switch_requires_pause_readiness_and_fresh_revision() {
        for target in ["cloud_checks", "cloud_kassir_own_kkt", "mspos"] {
            assert!(transition(target, "pause", 5, 5, false));
            assert!(transition("pause", target, 6, 6, true));
            assert!(!transition("pause", target, 6, 5, true));
            assert!(!transition("pause", target, 6, 6, false));
            for from in [
                "configured",
                "cloud_checks",
                "cloud_kassir_own_kkt",
                "mspos",
            ] {
                assert!(!transition(from, target, 6, 6, true));
            }
        }
        for invalid in ["configured", "pause", "off", ""] {
            assert!(!transition("pause", invalid, 6, 6, true));
        }
    }
}
