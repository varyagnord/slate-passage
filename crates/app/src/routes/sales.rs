use super::auth::{AdminSession, require_same_origin};
use crate::{error::AppError, state::AppState};
use axum::{
    Form,
    extract::{Extension, State},
    http::HeaderMap,
    response::Redirect,
};
use serde::Deserialize;

#[derive(sqlx::FromRow)]
pub(super) struct Policy {
    pub revision: i64,
    pub scope: String,
    pub own: bool,
    pub authors: bool,
    pub ip: bool,
    pub ooo: bool,
    pub npd: bool,
    pub shared_npd: bool,
}
impl Policy {
    pub fn seller_enabled(&self, category: Option<&str>) -> bool {
        self.authors
            && match category {
                Some("npd") => self.shared_npd,
                Some("ip") => self.ip,
                Some("ooo") => self.ooo,
                _ => false,
            }
    }

    pub fn permits(&self, smoke: bool, own: bool, npd: bool) -> bool {
        if npd {
            return self.npd && !smoke;
        }
        if smoke {
            return self.scope == "smoke" && own;
        }
        self.scope == "public" && if own { self.own } else { self.authors }
    }
}

pub(super) async fn load(
    s: &AppState,
    db: impl sqlx::PgExecutor<'_>,
    lock: bool,
) -> sqlx::Result<Policy> {
    let sql = if lock {
        "SELECT revision,scope,own,authors,npd,ip,ooo,shared_npd FROM card_sales FOR SHARE"
    } else {
        "SELECT revision,scope,own,authors,npd,ip,ooo,shared_npd FROM card_sales"
    };
    let mut p: Policy = sqlx::query_as(sql).fetch_one(db).await?;
    if p.scope == "inherit" {
        p.scope = match s.config.cloudpayments_live_scope.as_str() {
            "smoke" => "smoke",
            "public" => "public",
            _ => "off",
        }
        .into();
        p.authors = p.scope == "public";
        p.npd = super::npd::card_ready(s);
    }
    Ok(p)
}

// Re-read immutable order attributes, including for previously issued payment links.
pub(super) async fn permits_order(
    s: &AppState,
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: uuid::Uuid,
) -> sqlx::Result<bool> {
    let p = load(s, &mut **tx, true).await?;
    let (smoke,own,npd,local):(bool,bool,bool,bool)=sqlx::query_as("SELECT p.smoke, bool_and(i.sale_legal_model='direct_platform'), p.fiscal_source='npd_kkt',p.fiscal_source='mspos'
 FROM cloudpayments_orders p JOIN order_items i ON i.order_id=p.order_id WHERE p.order_id=$1 GROUP BY p.smoke,p.fiscal_source")
 .bind(id).fetch_one(&mut **tx).await?;
    if !own && !npd {
        let shared_seller:Option<uuid::Uuid>=sqlx::query_scalar("SELECT sp.user_id FROM npd_orders n
            JOIN seller_agreements a ON a.id=n.seller_agreement JOIN seller_profiles sp ON sp.user_id=a.user_id
            WHERE n.order_id=$1 AND n.pilot_id IS NULL FOR UPDATE OF sp").bind(id).fetch_optional(&mut **tx).await?;
        if let Some(seller) = shared_seller {
            if !local
                || !p.shared_npd
                || !sqlx::query_scalar::<_, bool>("SELECT commerce_allowed($1,0)")
                    .bind(seller)
                    .fetch_one(&mut **tx)
                    .await?
            {
                return Ok(false);
            }
        }
        let authorized:bool = sqlx::query_scalar("SELECT coalesce(bool_and(coalesce(
          (((a.legal_type='ip' AND $2 OR a.legal_type='ooo' AND $3) AND sp.tax_regime NOT IN ('npd','none') AND n.order_id IS NULL)
          OR ($4 AND a.legal_type IN ('ip','self_employed_npd') AND sp.tax_regime='npd'
              AND n.pilot_id IS NULL AND n.seller_inn=sp.inn AND n.seller_agreement=a.id AND sp.user_id=$5))
          AND a.legal_type=sp.legal_type AND sp.inn=a.inn AND sp.verified_at IS NOT NULL
          AND EXISTS(SELECT FROM users u WHERE u.id=i.seller_id AND u.is_seller AND u.seller_status='approved' AND NOT u.is_anonymized)
          AND EXISTS(SELECT FROM legal_documents l WHERE l.id=a.legal_doc_id AND l.doc_type='seller_agency_offer' AND l.is_active AND l.effective_from<=now())
          AND EXISTS(SELECT FROM modules m WHERE m.id=i.module_id AND m.seller_id=i.seller_id AND m.checkout_ready AND m.status='published')
          AND (NOT $6 OR (sp.tax_regime IN ('npd','usn_no_vat') AND sp.selling_state='active'
             AND EXISTS(SELECT FROM marketplace_seller_fiscal f WHERE f.seller_id=i.seller_id AND f.is_agent_sale AND f.vat_code IS NULL)
             AND NOT EXISTS(SELECT FROM seller_tax_schedules t WHERE t.seller_id=i.seller_id AND t.valid_during @> now() AND t.vat_code IS NOT NULL)))
          AND sp.selling_state IN ('active','grace_period') AND sp.payout_state='ready',false)),false)
          FROM order_items i LEFT JOIN seller_agreements a ON a.id=i.seller_agreement_id AND a.user_id=i.seller_id
          LEFT JOIN seller_profiles sp ON sp.user_id=i.seller_id LEFT JOIN npd_orders n ON n.order_id=i.order_id WHERE i.order_id=$1 AND i.sale_legal_model<>'direct_platform'")
          .bind(id).bind(p.ip).bind(p.ooo).bind(p.shared_npd).bind(shared_seller).bind(local).fetch_one(&mut **tx).await?;
        if !authorized
            || !reconciliation(&mut **tx).await?
            || local && !agent_device(&mut **tx).await?
        {
            return Ok(false);
        }
    }
    Ok(p.permits(smoke, own, npd) && (!local || smoke || catalog(s, &mut **tx).await?))
}

pub(super) async fn reconciliation(db: impl sqlx::PgExecutor<'_>) -> sqlx::Result<bool> {
    if std::env::var("PAYOUT_AGENT_RECONCILIATION").as_deref() != Ok("1") {
        return Ok(false);
    }
    Ok(!sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM cp_expected e JOIN orders o ON o.id=e.sale
            LEFT JOIN cp_lines l ON l.operation=e.operation LEFT JOIN cp_tax_reviews t ON t.batch=l.batch
            WHERE t.batch IS NULL AND o.paid_at<now()-interval '7 days')
            OR EXISTS(SELECT FROM cp_batches b JOIN payout_bank_postings m ON m.id=b.posting JOIN payout_bank_postings rev
            ON rev.bank=m.bank AND rev.source_digest=m.source_digest AND rev.reverses=m.operation)").fetch_one(db).await?)
}

// Shared rollout is explicit and does not record an OFD acceptance.
pub(super) async fn agent_device(db: impl sqlx::PgExecutor<'_>) -> sqlx::Result<bool> {
    if std::env::var("MSPOS_AGENT_ACCEPTED").as_deref() != Ok("1")
        && std::env::var("MSPOS_SHARED_AGENCY").as_deref() != Ok("1")
    {
        return Ok(false);
    }
    sqlx::query_scalar("SELECT coalesce(agent_sdk AND alive_until>clock_timestamp() AND mode='mspos',false) FROM mspos_control").fetch_one(db).await
}

pub(super) async fn catalog(s: &AppState, db: impl sqlx::PgExecutor<'_>) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT coalesce(catalog AND mode='mspos' AND terminal=$1 AND alive_until>clock_timestamp()
 AND EXISTS(SELECT FROM mspos_jobs a JOIN mspos_jobs b ON a.order_id=b.order_id AND b.terminal=a.terminal
 WHERE a.terminal=$1 AND a.kind='Income' AND b.kind='IncomeReturn' AND a.ofd_at IS NOT NULL AND b.ofd_at IS NOT NULL),false)
 FROM mspos_control").bind(&s.config.cloudpayments_public_id).fetch_one(db).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Choice {
    revision: i64,
    scope: String,
    own: Option<String>,
    ip: Option<String>,
    ooo: Option<String>,
    npd: Option<String>,
    shared_npd: Option<String>,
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
    let (ip, ooo) = (f.ip.is_some(), f.ooo.is_some());
    let shared = f.shared_npd.is_some();
    let (own, authors, npd) = (f.own.is_some(), ip || ooo || shared, f.npd.is_some());
    let invalid = || {
        AppError::BadRequest("Режим недоступен. Обновите страницу и проверьте готовность терминала, кассы и модулей.".into())
    };
    if !matches!(f.scope.as_str(), "off" | "smoke" | "public")
        || npd && (shared || !super::npd::card_ready(&s))
    {
        return Err(invalid());
    }
    let mut tx = s.db.begin().await?;
    let rev: i64 = sqlx::query_scalar("SELECT revision FROM card_sales FOR UPDATE")
        .fetch_one(&mut *tx)
        .await?;
    if rev != f.revision {
        return Err(invalid());
    }
    if f.scope != "off" {
        let (route,alive,cards):(String,bool,bool)=sqlx::query_as("SELECT CASE WHEN mode='configured' THEN $1 ELSE mode END,coalesce(terminal=$2 AND alive_until>clock_timestamp(),false), (SELECT cards FROM acquiring_routes WHERE provider='cloudpayments') FROM mspos_control FOR SHARE")
 .bind(&s.config.cloudpayments_fiscal_mode).bind(&s.config.cloudpayments_public_id).fetch_one(&mut *tx).await?;
        if !cards
            || s.config.cloudpayments_mode != "live"
            || !super::mspos::ready(&s, &route, alive)
        {
            return Err(invalid());
        }
        if f.scope == "smoke" {
            if !super::cloud_checkout::cloud_checks(&s)
                || s.config.cloudpayments_live_scope != "smoke"
                || s.config.cloudpayments_smoke_module.is_empty()
                || (s.config.cloudpayments_smoke_buyer.is_none()
                    && s.config.cloudpayments_smoke_email.is_empty())
            {
                return Err(invalid());
            }
        } else {
            let (_, direct, ready_ip, ready_ooo, _) =
                super::cloud_checkout::catalog_status(&s).await?;
            let armed = route == "mspos"
                && agent_device(&mut *tx).await?
                && catalog(&s, &mut *tx).await?
                && reconciliation(&mut *tx).await?;
            if !own && !authors
                || own && !direct
                || !armed && (shared || ip && !ready_ip || ooo && !ready_ooo)
            {
                return Err(invalid());
            }
        }
    }
    sqlx::query("WITH saved AS (UPDATE card_sales SET revision=revision+1,scope=$1,own=$2,authors=$3,npd=$4,ip=$6,ooo=$7,shared_npd=$8 RETURNING *)
 INSERT INTO card_sales_history(revision,actor,scope,own,authors,npd,ip,ooo,shared_npd) SELECT revision,$5,scope,own,authors,npd,ip,ooo,shared_npd FROM saved")
 .bind(f.scope).bind(own).bind(authors).bind(npd).bind(actor.user_id).bind(ip).bind(ooo).bind(shared).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Redirect::to("/admin/payments#sales"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn permissions() {
        let mut p = Policy {
            scope: "off".into(),
            revision: 0,
            own: true,
            authors: false,
            ip: false,
            ooo: false,
            npd: false,
            shared_npd: false,
        };
        for mode in ["off", "smoke", "public", "invalid"] {
            p.scope = mode.into();
            assert_eq!(p.permits(true, true, false), mode == "smoke");
            assert_eq!(p.permits(false, true, false), mode == "public");
            assert!(!p.permits(false, false, false));
            assert!(!p.permits(false, false, true));
        }
        p.scope = "public".into();
        p.authors = true;
        p.ip = true;
        assert!(p.seller_enabled(Some("ip")));
        assert!(!p.seller_enabled(Some("ooo")));
        assert!(!p.seller_enabled(Some("self_employed_npd")));
        assert!(!p.seller_enabled(None));
        p.own = false;
        assert!(p.permits(false, false, false));
        assert!(!p.permits(false, true, false));
    }
}
