use super::{
    admin_access,
    auth::{AdminSession, require_same_origin},
    visitor,
};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    state::AppState,
};
use axum::{Extension, Form, extract::State, http::HeaderMap, response::Redirect};
use miropencart_templates::{FiscalReview, ReviewRow};
use uuid::Uuid;

pub async fn show(
    State(s): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Extension(a): Extension<AdminSession>,
) -> Result<impl axum::response::IntoResponse, AppError> {
    if a.user_id != admin_access::OWNER {
        return Err(AppError::Forbidden);
    }
    let rows = sqlx::query_as::<_,(Uuid,String,String,i64,String,String,String,String,String)>(
 "SELECT j.id, CASE WHEN j.exchange_receipt IS NOT NULL THEN 'Биржа · '||j.exchange_receipt::text WHEN j.fee_order IS NOT NULL THEN 'Комиссия · '||j.fee_order::text ELSE coalesce(j.order_id::text,'Подписка · '||j.subscription_job::text) END,j.kind,j.amount,coalesce(j.proof->>'fd','—'),
 CASE c.result WHEN 'matched' THEN 'ОФД · ФП, сумма и операция совпали' WHEN 'different' THEN 'Расхождение с ОФД' WHEN 'absent' THEN 'В выгрузке ОФД пока нет' ELSE CASE WHEN j.proof IS NULL THEN 'Нет подтверждения кассы'
 WHEN j.ofd_at IS NULL THEN 'Ожидает отправки в ОФД' ELSE 'Касса подтвердила отправку' END END,
 coalesce(r.id::text,''),coalesce(CASE r.problem WHEN 'wrong' THEN 'Ошибка в реквизитах' WHEN 'missing' THEN 'Чек отсутствует' ELSE 'Повторный чек' END || ' · ' || r.reason,''),CASE WHEN r.reviewed_at IS NOT NULL THEN 'Проверено владельцем'
 WHEN r.id IS NULL THEN '' ELSE 'Черновик' END
 FROM mspos_jobs j LEFT JOIN fiscal_ofd_check c ON c.job=j.id LEFT JOIN fiscal_review r ON r.job=j.id AND r.dismissed_at IS NULL
 ORDER BY (r.id IS NOT NULL) DESC, (c.result IN ('absent','different')) DESC NULLS LAST, j.created_at DESC LIMIT 100")
 .fetch_all(&s.db).await?.into_iter().map(|(job,order,kind,sum,fd,status,id,reason,stage)| ReviewRow {
 job:job.to_string(),order,kind:if kind=="Income" {"Приход"}else{"Возврат прихода"}.into(),
 sum:format!("{}.{:02}",sum/100,sum%100),fd,status,id,reason,stage}).collect();
    Ok(visitor::no_store(HtmlTemplate(FiscalReview { lang, rows })))
}

#[derive(serde::Deserialize)]
pub struct Action {
    id: Uuid,
    action: String,
    #[serde(default)]
    reason: String,
    #[serde(default)]
    problem: String,
    #[serde(default)]
    verified: String,
}
pub async fn save(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
    headers: HeaderMap,
    Form(f): Form<Action>,
) -> Result<impl axum::response::IntoResponse, AppError> {
    require_same_origin(&s, &headers)?;
    let mut tx = admin_access::management(&s, a).await?;
    super::payouts::strong(&mut tx, a).await?;
    let err = || {
        AppError::BadRequest(
            "Проверьте основание и обновите журнал. Данные могли измениться.".into(),
        )
    };
    let job:Uuid=sqlx::query_scalar("SELECT j.id FROM mspos_jobs j WHERE j.id=CASE WHEN $2='draft' THEN $1 ELSE (SELECT job FROM fiscal_review WHERE id=$1) END FOR UPDATE")
 .bind(f.id).bind(&f.action).fetch_optional(&mut *tx).await?.ok_or_else(err)?;
    let snapshot:serde_json::Value=sqlx::query_scalar("SELECT jsonb_build_object('order',coalesce(order_id,fee_order,exchange_receipt,subscription_job),'agreement',fee_contract,'kind',kind,'amount',amount,'proof',proof,'items',body->'Items','ofd',ofd_at AT TIME ZONE 'UTC') FROM mspos_jobs WHERE id=$1").bind(job).fetch_one(&mut *tx).await?;
    let result=match f.action.as_str(){
 "draft" if (12..=500).contains(&f.reason.trim().chars().count()) && matches!(f.problem.as_str(),"missing"|"wrong"|"duplicate") =>
 sqlx::query("INSERT INTO fiscal_review(job,owner_id,reason,problem,snapshot) VALUES($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING")
 .bind(job).bind(a.user_id).bind(f.reason.trim()).bind(f.problem).bind(snapshot).execute(&mut *tx).await?,
 "review" if f.verified=="yes"=>sqlx::query("UPDATE fiscal_review SET reviewed_at=now() WHERE id=$1 AND owner_id=$2 AND snapshot=$3 AND reviewed_at IS NULL AND dismissed_at IS NULL")
 .bind(f.id).bind(a.user_id).bind(snapshot).execute(&mut *tx).await?,
 "dismiss"=>sqlx::query("UPDATE fiscal_review SET dismissed_at=now() WHERE id=$1 AND owner_id=$2 AND reviewed_at IS NULL AND dismissed_at IS NULL")
 .bind(f.id).bind(a.user_id).execute(&mut *tx).await?,
 _=>return Err(err())
 };
    if result.rows_affected() != 1 {
        return Err(err());
    }
    tx.commit().await?;
    Ok(visitor::no_store(Redirect::to("/admin/payments/journal")))
}

pub(super) async fn sync(s: &AppState) -> Result<(), AppError> {
    if !std::path::Path::new("/run/secrets/miro-ofd-key").is_file() {
        return Ok(());
    }
    let Ok(rn) = std::env::var("MSPOS_RN") else {
        return Err(AppError::Forbidden);
    };
    let out = tokio::time::timeout(
        std::time::Duration::from_secs(45),
        tokio::process::Command::new("/usr/bin/python3")
            .env_clear()
            .args(["-I", "-B", "-c", include_str!("../services/ofd.py"), &rn])
            .kill_on_drop(true)
            .output(),
    )
    .await
    .ok()
    .and_then(Result::ok)
    .filter(|o| o.status.success() && o.stdout.len() < 1024 * 1024)
    .ok_or(AppError::Forbidden)?;
    let records: serde_json::Value =
        serde_json::from_slice(&out.stdout).map_err(|_| AppError::Forbidden)?;
    sqlx::query("INSERT INTO fiscal_ofd_check(job,result)
 SELECT j.id,CASE WHEN d.fd IS NULL THEN 'absent'
 WHEN d.fp=j.proof->>'fp' AND d.amount=j.amount::text AND d.op=CASE j.kind WHEN 'Income' THEN '1' WHEN 'IncomeReturn' THEN '2' END THEN 'matched'
 ELSE 'different' END
 FROM mspos_jobs j LEFT JOIN jsonb_to_recordset($1) d(fn text,fd text,fp text,amount text,op text)
 ON d.fn=j.proof->>'fn' AND d.fd=j.proof->>'fd'
 WHERE j.proof->>'registration'=$2 AND j.created_at BETWEEN now()-interval '48 hours' AND now()-interval '15 minutes'
 ON CONFLICT(job) DO UPDATE SET result=excluded.result,checked_at=now()")
 .bind(records).bind(rn).execute(&s.db).await?;
    Ok(())
}
