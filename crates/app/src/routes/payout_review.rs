use super::{
    auth::AdminSession,
    payouts::{bad, owner, strong},
};
use crate::{error::AppError, services::payouts::nonnegative_rubles, state::AppState};
use axum::{
    Form, Json,
    extract::{Extension, Path, State},
    response::{Redirect, Response},
};
use serde::Deserialize;
use uuid::Uuid;

pub async fn notices(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
) -> Result<Response, AppError> {
    owner(a)?;
    let (total,rows):(i64,serde_json::Value)=sqlx::query_as("SELECT
        (SELECT count(*) FROM payout_owner_notices WHERE read_at IS NULL),
        coalesce(jsonb_agg(to_jsonb(n) ORDER BY n.id DESC),'[]') FROM
        (SELECT id,title,target,read_at IS NULL AS unread,
                to_char(created_at AT TIME ZONE 'Europe/Moscow','DD.MM HH24:MI') AS created_at
         FROM payout_owner_notices ORDER BY id DESC LIMIT 50) n")
        .fetch_one(&s.db).await?;
    Ok(super::visitor::no_store(Json(
        serde_json::json!({"unread":total,"items":rows}),
    )))
}
pub async fn read(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
    Path(id): Path<Uuid>,
) -> Result<axum::http::StatusCode, AppError> {
    owner(a)?;
    sqlx::query("UPDATE payout_owner_notices SET read_at=now() WHERE id=$1 AND read_at IS NULL")
        .bind(id)
        .execute(&s.db)
        .await?;
    Ok(axum::http::StatusCode::NO_CONTENT)
}
pub async fn read_all(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
) -> Result<axum::http::StatusCode, AppError> {
    owner(a)?;
    sqlx::query("UPDATE payout_owner_notices SET read_at=now() WHERE read_at IS NULL")
        .execute(&s.db)
        .await?;
    Ok(axum::http::StatusCode::NO_CONTENT)
}

pub async fn approve(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
    Path(id): Path<Uuid>,
) -> Result<Redirect, AppError> {
    let mut tx = s.db.begin().await?;
    strong(&mut tx, a).await?;
    sqlx::query("SELECT id FROM payout_instructions WHERE id=$1 FOR UPDATE")
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(AppError::NotFound)?;
    let problem:Option<String>=sqlx::query_scalar("SELECT payout_tax_problem(seller_id) FROM payout_instruction_status WHERE id=$1 AND state='reserved'")
        .bind(id).fetch_optional(&mut *tx).await?.ok_or_else(||bad("Распоряжение уже обработано."))?;
    if let Some(reason) = problem {
        return Err(bad(&reason));
    }
    sqlx::query("INSERT INTO payout_owner_approvals(instruction_id,owner_id) VALUES($1,$2) ON CONFLICT DO NOTHING").bind(id).bind(a.user_id).execute(&mut *tx).await?;
    sqlx::query("UPDATE payout_owner_notices SET read_at=coalesce(read_at,now()) WHERE dedup='approval:'||$1::uuid::text").bind(id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Redirect::to(&format!("/admin/payouts#instruction-{id}")))
}
#[derive(Deserialize)]
pub struct Evidence {
    seller: Uuid,
    outside_income: String,
    document: String,
}
pub async fn evidence(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
    Form(f): Form<Evidence>,
) -> Result<Redirect, AppError> {
    let cents = nonnegative_rubles(&f.outside_income)
        .ok_or_else(|| bad("Введите годовой доход вне площадки в рублях."))?;
    let reference = f.document.trim();
    if !(4..=200).contains(&reference.chars().count()) {
        return Err(bad("Укажите основание и номер подтверждающего документа."));
    }
    let mut tx = s.db.begin().await?;
    strong(&mut tx, a).await?;
    let inserted=sqlx::query("INSERT INTO payout_npd_evidence(seller_id,inn,business_day,outside_income,evidence_ref,owner_id)
        SELECT user_id,inn,(now() AT TIME ZONE 'Europe/Moscow')::date,$2,$3,$4 FROM seller_profiles
        WHERE user_id=$1 AND inn IS NOT NULL AND verified_at IS NOT NULL AND tax_regime='npd' AND legal_type IN ('ip','self_employed_npd')")
        .bind(f.seller).bind(cents).bind(reference).bind(a.user_id).execute(&mut *tx).await?;
    if inserted.rows_affected() != 1 {
        return Err(bad("Нужен подтверждённый профиль плательщика НПД."));
    }
    tx.commit().await?;
    Ok(Redirect::to("/admin/payouts#npd"))
}
