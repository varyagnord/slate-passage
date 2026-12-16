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
    pub npd: bool,
}
impl Policy {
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
        "SELECT revision,scope,own,authors,npd FROM card_sales FOR SHARE"
    } else {
        "SELECT revision,scope,own,authors,npd FROM card_sales"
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
    Ok(p.permits(smoke, own, npd) && (!local || smoke || catalog(s, &mut **tx).await?))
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
    authors: Option<String>,
    npd: Option<String>,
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
    let (own, authors, npd) = (f.own.is_some(), f.authors.is_some(), f.npd.is_some());
    let invalid = || {
        AppError::BadRequest("Режим недоступен. Обновите страницу и проверьте готовность терминала, кассы и модулей.".into())
    };
    if !matches!(f.scope.as_str(), "off" | "smoke" | "public") || npd && !super::npd::card_ready(&s)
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
            let (_, direct, agent) = super::cloud_checkout::catalog_status(&s).await?;
            if !own && !authors || own && !direct || authors && !agent {
                return Err(invalid());
            }
        }
    }
    sqlx::query("WITH saved AS (UPDATE card_sales SET revision=revision+1,scope=$1,own=$2,authors=$3,npd=$4 RETURNING *)
 INSERT INTO card_sales_history(revision,actor,scope,own,authors,npd) SELECT revision,$5,scope,own,authors,npd FROM saved")
 .bind(f.scope).bind(own).bind(authors).bind(npd).bind(actor.user_id).execute(&mut *tx).await?;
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
            npd: false,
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
        p.own = false;
        assert!(p.permits(false, false, false));
        assert!(!p.permits(false, true, false));
    }
}
