use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::error::AppError;

pub struct Quote {
    pub unit: i64,
    pub total: i64,
    pub percent: i16,
    pub promo: Option<Uuid>,
}

pub fn normalize_code(input: &str) -> Option<String> {
    let code = input.trim().to_ascii_uppercase();
    (code.len() >= 2
        && code.len() <= 40
        && code.as_bytes()[0].is_ascii_alphanumeric()
        && code
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')))
    .then_some(code)
}

fn percentage(base: i64, percent: i16) -> i64 {
    (i128::from(base) - i128::from(base) * i128::from(percent) / 100) as i64
}

pub async fn quote(
    tx: &mut Transaction<'_, Postgres>,
    module: Uuid,
    base: i64,
    quantity: i32,
    code: &str,
    buyer: Option<(Uuid, bool)>,
) -> Result<Quote, AppError> {
    if !(1..=100).contains(&quantity) {
        return Err(AppError::BadRequest(
            "Введите количество от 1 до 100".into(),
        ));
    }
    let campaign: i64 = sqlx::query_scalar("SELECT module_public_unit_price($1,$2)")
        .bind(module)
        .bind(base)
        .fetch_one(&mut **tx)
        .await?;
    let volume: i16 = sqlx::query_scalar(
        "SELECT coalesce((SELECT discount_percent FROM module_volume_discounts
         WHERE module_id=$1 AND min_qty<=$2 ORDER BY discount_percent DESC LIMIT 1),0::smallint)",
    )
    .bind(module)
    .bind(quantity)
    .fetch_one(&mut **tx)
    .await?;
    let mut unit = campaign;
    let mut percent = if base > 0 {
        ((i128::from(base - unit) * 100) / i128::from(base)) as i16
    } else {
        0
    };
    if percentage(base, volume) < unit {
        unit = percentage(base, volume);
        percent = volume;
    }
    let mut promo = None;
    if !code.trim().is_empty() {
        let invalid = || AppError::BadRequest("Промокод недоступен для этого заказа".into());
        let code = normalize_code(code).ok_or_else(invalid)?;
        let (id, discount, max_uses, per_buyer): (Uuid, i16, Option<i32>, Option<i32>) =
            sqlx::query_as(
                "SELECT id,discount_percent,max_uses,per_buyer FROM module_promo_codes
             WHERE module_id=$1 AND code=$2 AND enabled AND active_period @> now() FOR UPDATE",
            )
            .bind(module)
            .bind(code)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or_else(invalid)?;
        if let Some((buyer, test)) = buyer {
            let (total, personal): (i64, i64) = sqlx::query_as(
                "SELECT count(*), count(*) FILTER (WHERE o.buyer_id=$2)
                 FROM (
                    SELECT order_id,promo_id,is_test,expires_at,checked_at IS NOT NULL AS submitted FROM cloudpayments_orders
                    UNION ALL
                    SELECT b.order_id,b.promo_id,b.is_test,b.expires_at,
                      EXISTS(SELECT 1 FROM elba_documents d WHERE d.order_id=b.order_id AND d.kind='bill' AND
                         d.status IN ('sending','review') AND b.amount_received>0)
                    FROM business_orders b WHERE b.promo_id IS NOT NULL
                 ) p JOIN orders o ON o.id=p.order_id
                 WHERE p.promo_id=$1 AND p.is_test=$3 AND (
                    o.status IN ('paid','refunded') OR
                    (o.status='pending' AND (p.expires_at>now() OR p.submitted))
                 )",
            )
            .bind(id)
            .bind(buyer)
            .bind(test)
            .fetch_one(&mut **tx)
            .await?;
            if max_uses.is_some_and(|max| total >= i64::from(max))
                || per_buyer.is_some_and(|max| personal >= i64::from(max))
            {
                return Err(invalid());
            }
        }
        let price = percentage(base, discount);
        if price < unit {
            unit = price;
            promo = Some(id);
            percent = discount;
        }
    }
    let total = unit
        .checked_mul(i64::from(quantity))
        .ok_or_else(|| AppError::BadRequest("Сумма заказа слишком велика".into()))?;
    Ok(Quote {
        unit,
        total,
        percent,
        promo,
    })
}
