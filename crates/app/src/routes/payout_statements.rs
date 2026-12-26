//! Import normalized, booked movements and dated balances atomically.
use super::{
    auth::AdminSession,
    payout_treasury::{account_digest, lock_funds, reference},
    payouts::{bad, strong},
};
use crate::{error::AppError, services::signature_crypto::sha256, state::AppState};
use axum::{
    extract::{Extension, Multipart, State},
    response::Redirect,
};
use serde::Deserialize;
use uuid::Uuid;

#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Statement {
    pub(super) bank: String,
    pub(super) bik: String,
    pub(super) account: String,
    pub(super) currency: String,
    pub(super) reference: String,
    #[serde(default)]
    pub(super) beneficiary: String,
    pub(super) as_of: String,
    pub(super) closing_kopecks: i64,
    pub(super) movements: Vec<Movement>,
}
#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Movement {
    pub(super) operation: String,
    pub(super) direction: String,
    pub(super) booked_at: String,
    pub(super) amount_kopecks: i64,
    pub(super) counterparty_bik: String,
    pub(super) counterparty_account: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) counterparty_inn: Option<String>,
    #[serde(skip)] // derived from the bank API only, outside the statement digest
    pub(super) invoice: Option<String>,
    pub(super) document: Option<Uuid>,
    pub(super) reverses: Option<String>,
    #[serde(default)]
    pub(super) beneficiary: String,
}
fn instant(value: &str) -> Result<f64, AppError> {
    time::OffsetDateTime::parse(value, &time::format_description::well_known::Rfc3339)
        .map(|v| v.unix_timestamp_nanos() as f64 / 1e9)
        .map_err(|_| bad("Укажите дату и время выписки с часовым поясом."))
}
pub async fn import(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
    mut upload: Multipart,
) -> Result<Redirect, AppError> {
    if !a.fresh {
        return Err(AppError::Forbidden);
    }
    let field = upload
        .next_field()
        .await
        .map_err(|_| bad("Ошибка загрузки выписки."))?
        .ok_or_else(|| bad("Выберите файл выписки."))?;
    let bytes = field
        .bytes()
        .await
        .map_err(|_| bad("Не удалось прочитать выписку."))?;
    let doc: Statement =
        serde_json::from_slice(&bytes).map_err(|_| bad("Проверьте поля и формат JSON выписки."))?;
    let mut tx = s.db.begin().await?;
    strong(&mut tx, a).await?;
    save(&mut tx, a.user_id, doc, sha256(&bytes), false).await?;
    tx.commit().await?;
    Ok(Redirect::to("/admin/payouts#settlements"))
}

pub(super) async fn save(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    actor: Uuid,
    doc: Statement,
    digest: String,
    from_bank: bool,
) -> Result<(), AppError> {
    if doc.currency != "RUB"
        || !matches!(doc.bank.as_str(), "tochka" | "tbank" | "sber" | "kontur")
        || !reference(&doc.reference)
        || doc.closing_kopecks < 0
        || doc.movements.len() > 5000
        || doc.beneficiary.len() > 128
    {
        return Err(bad("Проверьте банк, валюту, остаток и номер выписки."));
    }
    let source = account_digest(&doc.bik, &doc.account)?;
    lock_funds(tx, &source).await?;
    if sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM payout_bank_statements WHERE source_digest=$1 AND bank<>$2)",
    )
    .bind(&source)
    .bind(&doc.bank)
    .fetch_one(&mut **tx)
    .await?
    {
        return Err(bad("Для этого счёта уже зарегистрирован другой банк."));
    }
    let as_of = instant(&doc.as_of)?;
    if sqlx::query_scalar::<_, bool>("SELECT to_timestamp($1)>clock_timestamp()")
        .bind(as_of)
        .fetch_one(&mut **tx)
        .await?
    {
        return Err(bad("Дата выписки ещё не наступила."));
    }
    let id=sqlx::query_scalar::<_,Uuid>("INSERT INTO payout_bank_statements(bank,source_digest,beneficiary,reference,as_of,closing,digest,actor,bank_api)
        VALUES($1,$2,$3,$4,to_timestamp($5),$6,$7,$8,$9) ON CONFLICT DO NOTHING RETURNING id")
        .bind(&doc.bank).bind(&source).bind(&doc.beneficiary).bind(&doc.reference).bind(as_of).bind(doc.closing_kopecks)
        .bind(&digest).bind(actor).bind(from_bank).fetch_optional(&mut **tx).await?;
    let Some(id) = id else {
        let same:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM payout_bank_statements WHERE bank=$1 AND source_digest=$2 AND beneficiary=$3 AND reference=$4 AND digest=$5)")
            .bind(&doc.bank).bind(&source).bind(&doc.beneficiary).bind(&doc.reference).bind(&digest).fetch_one(&mut **tx).await?;
        if !same {
            return Err(bad(
                "Под этим номером или на этот момент уже загружена другая выписка.",
            ));
        }
        return Ok(());
    };
    for m in doc.movements {
        let at = instant(&m.booked_at)?;
        if at > as_of
            || !matches!(m.direction.as_str(), "debit" | "credit")
            || m.counterparty_inn.as_deref().is_some_and(|inn|crate::services::commission::validate_inn_checksum(inn).is_err())
            || m.amount_kopecks <= 0
            || !reference(&m.operation)
            || m.reverses.as_ref().is_some_and(|r| !reference(r))
            || m.beneficiary.len() > 128
            || (!doc.beneficiary.is_empty() && m.beneficiary != doc.beneficiary)
        {
            return Err(bad("Некорректная операция в выписке."));
        }
        let other = match account_digest(&m.counterparty_bik, &m.counterparty_account) {
            Ok(value) => Some(value),
            Err(_)
                if from_bank
                    && m.counterparty_bik.is_empty()
                    && m.counterparty_account.is_empty() =>
            {
                None
            }
            Err(error) => return Err(error),
        };
        // Re-importing overlapping periods must agree on every financial field.
        let saved=sqlx::query("INSERT INTO payout_bank_postings(statement_id,bank,source_digest,beneficiary,operation,booked_at,direction,currency,amount,counterparty_digest,document,reverses,counterparty_inn)
            VALUES($1,$2,$3,$4,$5,to_timestamp($6),$7,'RUB',$8,$9,$10,$11,$12) ON CONFLICT DO NOTHING")
            .bind(id).bind(&doc.bank).bind(&source).bind(&m.beneficiary).bind(&m.operation).bind(at).bind(&m.direction)
            .bind(m.amount_kopecks).bind(&other).bind(m.document).bind(&m.reverses).bind(&m.counterparty_inn).execute(&mut **tx).await?;
        if saved.rows_affected() == 0 {
            let same=sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM payout_bank_postings WHERE bank=$1 AND source_digest=$2 AND operation=$3 AND beneficiary=$4 AND booked_at=to_timestamp($5) AND direction=$6 AND amount=$7 AND counterparty_digest IS NOT DISTINCT FROM $8 AND document IS NOT DISTINCT FROM $9 AND reverses IS NOT DISTINCT FROM $10 AND (counterparty_inn IS NOT DISTINCT FROM $11 OR counterparty_inn IS NULL OR $11::text IS NULL))")
                .bind(&doc.bank).bind(&source).bind(&m.operation).bind(&m.beneficiary).bind(at).bind(&m.direction).bind(m.amount_kopecks)
                .bind(&other).bind(m.document).bind(&m.reverses).bind(&m.counterparty_inn).fetch_one(&mut **tx).await?;
            if !same {
                let added = if !from_bank && m.direction == "credit" {
                    if let (Some(document), Some(original), Some(counterparty)) =
                        (m.document, m.reverses.as_deref(), other.as_deref())
                    {
                        sqlx::query("INSERT INTO payout_bank_return_evidence(posting_id,instruction_id,reverses,statement_id)
                            SELECT m.id,d.instruction_id,d.operation,$9 FROM payout_bank_postings m
                            JOIN payout_bank_statements s ON s.id=m.statement_id AND s.bank_api
                            JOIN payout_statement_matches d ON d.instruction_id=$6 AND d.operation=$7 AND d.kind='executed'
                                 AND d.bank=m.bank AND d.source_digest=m.source_digest
                            JOIN payout_bank_postings original ON original.id=d.posting_id AND original.counterparty_digest=m.counterparty_digest
                            WHERE m.bank=$1 AND m.source_digest=$2 AND m.operation=$3 AND m.direction='credit'
                              AND (m.document IS NULL OR m.document=$6) AND m.reverses IS NULL
                              AND m.counterparty_digest=$4 AND m.amount=$5 AND m.beneficiary=$8
                              AND (m.booked_at AT TIME ZONE 'Europe/Moscow')::date=(to_timestamp($10) AT TIME ZONE 'Europe/Moscow')::date
                            ON CONFLICT(posting_id) DO NOTHING")
                            .bind(&doc.bank).bind(&source).bind(&m.operation).bind(counterparty).bind(m.amount_kopecks)
                            .bind(document).bind(original).bind(&m.beneficiary).bind(id).bind(at)
                            .execute(&mut **tx).await?.rows_affected() == 1
                    } else {
                        false
                    }
                } else {
                    false
                };
                if !added {
                    return Err(bad(
                        "Банк указал другие данные для ранее загруженной операции. Проверьте выписку.",
                    ));
                }
            }
        }
    }
    Ok(())
}
