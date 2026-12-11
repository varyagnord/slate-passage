//! Checkout settlement is fixed before creating a bank document.
use crate::{error::AppError, services::elba};
use sqlx::{PgExecutor, Postgres, Transaction};
use uuid::Uuid;

#[derive(sqlx::FromRow)]
pub struct Route {
    pub mode: String,
    pub bank: String,
    pub account_id: Option<Uuid>,
    organization: Option<String>,
    elba_bank_id: Option<String>,
    beneficiary: Option<String>,
}
pub async fn route<'e>(
    db: impl PgExecutor<'e>,
    seller: Uuid,
    lock: bool,
) -> Result<Route, AppError> {
    macro_rules! route_sql { () => { "SELECT CASE WHEN b.bank_reference IS NULL THEN 'operating' ELSE p.mode END AS mode,p.preferred_bank AS bank,
        CASE WHEN b.bank_reference IS NOT NULL THEN n.id END AS account_id,n.organization,n.elba_bank_id,b.bank_reference AS beneficiary
        FROM payout_policy p LEFT JOIN payout_nominal_accounts n ON n.id=p.nominal_account AND p.mode='nominal' AND n.bank=p.preferred_bank
        LEFT JOIN payout_selected_beneficiaries b ON b.account_id=n.id AND b.seller_id=$1 WHERE p.singleton" }; }
    let query = if lock {
        concat!(route_sql!(), " FOR SHARE OF p")
    } else {
        route_sql!()
    };
    Ok(sqlx::query_as(query).bind(seller).fetch_one(db).await?)
}
impl Route {
    pub fn invoice(&self, settings: &mut elba::Settings, billing: &mut elba::Billing) -> bool {
        if self.mode == "operating" {
            return true;
        }
        if !billing.is_agent_sale
            || settings.test
            || self.beneficiary.is_none()
            || self.organization.as_ref() != Some(&settings.organization)
        {
            return false;
        }
        let Some(id) = &self.elba_bank_id else {
            return false;
        };
        let Some(bank) = settings
            .banks
            .iter()
            .find(|b| b.id == *id && b.account.len() == 20 && b.bik.len() == 9)
        else {
            return false;
        };
        billing.bank = bank.clone();
        settings.bank_id = id.clone();
        true
    }
    pub async fn freeze(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        order: Uuid,
    ) -> Result<(), AppError> {
        sqlx::query("INSERT INTO payout_order_routes(order_id,mode,preferred_bank,account_id,beneficiary_ref) VALUES($1,$2,$3,$4,$5)")
            .bind(order).bind(&self.mode).bind(&self.bank).bind(self.account_id).bind(&self.beneficiary).execute(&mut **tx).await?;
        Ok(())
    }
}

/// Parse monetary form fields without rounding or floating point.
pub fn rubles(input: &str) -> Option<i64> {
    nonnegative_rubles(input).filter(|n| *n>0)
}

pub fn nonnegative_rubles(input: &str) -> Option<i64> {
    let value = input.trim();
    let (whole, frac) = value.split_once([',', '.']).unwrap_or((value, ""));
    if whole.is_empty()
        || !whole.bytes().all(|c| c.is_ascii_digit())
        || frac.len() > 2
        || !frac.bytes().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    let cents = match frac.len() {
        0 => 0,
        1 => frac.parse::<i64>().ok()? * 10,
        _ => frac.parse().ok()?,
    };
    whole
        .parse::<i64>()
        .ok()?
        .checked_mul(100)?
        .checked_add(cents)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn zero_external_income_is_valid() {
        assert_eq!(super::nonnegative_rubles("0,00"), Some(0));
        assert_eq!(super::nonnegative_rubles("-1"), None);
        assert_eq!(super::rubles("0"), None);
    }
    #[test]
    fn nominal_billing_requires_the_same_organization_and_a_beneficiary() {
        let mut settings:elba::Settings=serde_json::from_value(serde_json::json!({"organization":"org","bank_id":"default","banks":[{"id":"nominal","account":"40702810840020002503","bik":"044525104","name":"Банк","correspondent":""}]})).unwrap();
        let mut bill:elba::Billing=serde_json::from_value(serde_json::json!({"bank":settings.banks[0],"label":"","vat":"","close_kind":"","bill_template":"","act_template":"","is_agent_sale":true})).unwrap();
        let mut route = Route {
            mode: "nominal".into(),
            bank: "tochka".into(),
            account_id: Some(Uuid::nil()),
            organization: Some("org".into()),
            elba_bank_id: Some("nominal".into()),
            beneficiary: None,
        };
        assert!(!route.invoice(&mut settings, &mut bill));
        route.beneficiary = Some("bank-ref".into());
        settings.test = true;
        assert!(!route.invoice(&mut settings, &mut bill));
        settings.test = false;
        settings.organization = "another".into();
        assert!(!route.invoice(&mut settings, &mut bill));
        settings.organization = "org".into();
        bill.is_agent_sale = false;
        assert!(!route.invoice(&mut settings, &mut bill));
        bill.is_agent_sale = true;
        assert!(route.invoice(&mut settings, &mut bill));
        assert_eq!(
            (bill.bank.id.as_str(), settings.bank_id.as_str()),
            ("nominal", "nominal")
        );
    }
    #[test]
    fn amounts_are_exact() {
        assert_eq!(rubles("2,01"), Some(201));
        assert_eq!(rubles("0.1"), Some(10));
        for invalid in ["NaN", "-10.00", "0", "0,001", "1e5", "9223372036854775808"] {
            assert_eq!(rubles(invalid), None);
        }
    }
}
