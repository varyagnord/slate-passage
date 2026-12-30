use super::{
    auth::{AdminSession, require_same_origin},
    customer,
    session::{self, Kind},
};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    services::mail,
    state::AppState,
};
use axum::{
    Extension, Form,
    extract::{Path, Query, State},
    http::HeaderMap,
    response::{Redirect, Response},
};
use miropencart_templates::{AdminApplicationsTemplate, ApplicationRow, AuthorApplicationTemplate};
use serde::Deserialize;
use sqlx::{Postgres, Transaction};
use std::time::Duration;
use uuid::Uuid;

#[derive(Deserialize)]
pub struct ApplicationQuery {
    #[serde(default)]
    submitted: bool,
    #[serde(default)]
    begin: bool,
}

pub async fn page(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Query(query): Query<ApplicationQuery>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let path = |route| miropencart_templates::locale::path(&lang, route);
    let (remaining,direct,base,extra,quota,cap,first_rate):(i64,i16,i16,i16,i32,i64,i16)=sqlx::query_as(
        "SELECT cfg.capacity-(SELECT count(*) FROM first50_seats),d.direct_traffic_fee_bps,
          f.default_agent_fee_bps,f.sublicense_extra_fee_bps,cfg.sales,cfg.cap,cfg.rate1
         FROM first50_offer cfg CROSS JOIN author_fee_policy d CROSS JOIN platform_fiscal_config f
         WHERE d.singleton AND f.singleton"
    ).fetch_one(&state.db).await?;
    let direct_label=super::growth_program::pct_input(direct);
    let Some(user) = customer::current(&state, &headers).await? else {
        if query.begin {
            return session::redirect(
                &path("/auth/login"),
                Kind::AuthorReturn.cookie(&state, "apply".into(), Duration::from_secs(3600)),
            );
        }
        return Ok(session::no_store(HtmlTemplate(AuthorApplicationTemplate {
        remaining,direct,base,extra,direct_label,quota,cap,first_rate,
            lang, status:"guest".into(), name:String::new(), proposal:String::new(), feedback:String::new(),
        })));
    };
    let (status, name, proposal, feedback): (String,String,String,String) = sqlx::query_as(
        "SELECT u.seller_status, coalesce(a.author_name,u.display_name),coalesce(a.proposal,''),coalesce(a.feedback,'')
         FROM users u LEFT JOIN LATERAL (SELECT author_name,proposal,feedback FROM author_applications
             WHERE user_id=u.id ORDER BY submitted_at DESC LIMIT 1) a ON true WHERE u.id=$1")
        .bind(user.id).fetch_one(&state.db).await?;
    if status == "approved" && !query.submitted {
        return Ok(session::no_store(Redirect::to("/seller/modules")));
    }
    Ok(session::no_store(HtmlTemplate(AuthorApplicationTemplate {
        remaining,direct,base,extra,direct_label,quota,cap,first_rate,
        lang,
        status,
        name,
        proposal,
        feedback,
    })))
}

#[derive(Deserialize)]
pub struct Application {
    name: String,
    proposal: String,
}

async fn set_status(
    tx: &mut Transaction<'_, Postgres>,
    user: Uuid,
    status: &str,
    name: &str,
) -> Result<(), AppError> {
    sqlx::query("UPDATE users SET seller_status=$2, is_seller=($2='approved'), display_name=CASE WHEN $2='approved' THEN $3 ELSE display_name END, updated_at=now() WHERE id=$1")
        .bind(user).bind(status).bind(name).execute(&mut **tx).await?;
    Ok(())
}

pub async fn apply(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
    Form(form): Form<Application>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let user = customer::current(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    let name = form.name.trim();
    let proposal = form.proposal.trim();
    if !(2..=100).contains(&name.chars().count()) || !(5..=1500).contains(&proposal.chars().count())
    {
        return Err(AppError::BadRequest(
            "Укажите имя от 2 до 100 символов и описание от 5 до 1500 символов.".into(),
        ));
    }
    let mut tx = state.db.begin().await?;
    let status: String =
        sqlx::query_scalar("SELECT seller_status FROM users WHERE id=$1 FOR UPDATE")
            .bind(user.id)
            .fetch_one(&mut *tx)
            .await?;
    let mut approved_now = false;
    if status == "none" || status == "rejected" {
        let auto=sqlx::query_scalar::<_,bool>("SELECT coalesce((SELECT value->>'seller_registration_mode' FROM site_settings WHERE key='marketplace'),'manual_approval')='auto_approve'").fetch_one(&mut *tx).await?;
        let status = if auto { "approved" } else { "pending" };
        sqlx::query("INSERT INTO author_applications(user_id,author_name,proposal,status,reviewed_at,mail_due) VALUES($1,$2,$3,$4,CASE WHEN $4='approved' THEN now() END,CASE WHEN $4='approved' THEN now() END)")
            .bind(user.id).bind(name).bind(proposal).bind(status).execute(&mut *tx).await?;
        set_status(&mut tx, user.id, status, name).await?;
        approved_now = auto;
    }
    tx.commit().await?;
    if approved_now {
        state.cache.bump_catalog();
    }
    Ok(session::no_store(Redirect::to(
        &miropencart_templates::locale::path(&lang, "/authors/apply?submitted=true"),
    )))
}

pub async fn queue(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
) -> Result<Response, AppError> {
    let rows: Vec<(String,String,String,String,String)>=sqlx::query_as("SELECT a.id::text,author_name,u.username,proposal,to_char(submitted_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI') FROM author_applications a JOIN users u ON u.id=a.user_id WHERE a.status='pending' AND u.seller_status='pending' AND NOT u.is_anonymized ORDER BY submitted_at LIMIT 100").fetch_all(&state.db).await?;
    let rows = rows
        .into_iter()
        .map(|(id, name, account, proposal, date)| ApplicationRow {
            id,
            name,
            account,
            proposal,
            date,
        })
        .collect();
    Ok(session::no_store(HtmlTemplate(AdminApplicationsTemplate {
        lang,
        rows,
    })))
}
#[derive(Deserialize)]
pub struct Decision {
    decision: String,
    #[serde(default)]
    feedback: String,
}

pub async fn decide(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Path(id): Path<Uuid>,
    Form(form): Form<Decision>,
) -> Result<Response, AppError> {
    let (status, feedback) = match form.decision.as_str() {
        "approve" => ("approved", ""),
        "revise" if (1..=1000).contains(&form.feedback.trim().chars().count()) => {
            ("rejected", form.feedback.trim())
        }
        _ => {
            return Err(AppError::BadRequest(
                "Укажите решение и причину возврата.".into(),
            ));
        }
    };
    let mut tx = state.db.begin().await?;
    let (user,name):(Uuid,String)=sqlx::query_as("SELECT u.id,a.author_name FROM author_applications a JOIN users u ON u.id=a.user_id WHERE a.id=$1 AND a.status='pending' AND u.seller_status='pending' AND NOT u.is_anonymized FOR UPDATE OF u,a").bind(id).fetch_optional(&mut *tx).await?.ok_or_else(||AppError::BadRequest("Эта заявка уже рассмотрена или отозвана.".into()))?;
    sqlx::query("UPDATE author_applications SET status=$2,reviewer=$3,reviewed_at=now(),feedback=$4,mail_due=now() WHERE id=$1")
        .bind(id).bind(status).bind(actor.user_id).bind(feedback).execute(&mut *tx).await?;
    set_status(&mut tx, user, status, &name).await?;
    tx.commit().await?;
    if status == "approved" {
        state.cache.bump_catalog();
    }
    Ok(session::no_store(Redirect::to(
        "/admin/authors/applications",
    )))
}

async fn deliver_one(state: &AppState) -> anyhow::Result<bool> {
    let next:Option<(Uuid,String,Option<String>,String)>=sqlx::query_as("WITH next AS (SELECT id FROM author_applications WHERE mail_due<=now() ORDER BY mail_due LIMIT 1 FOR UPDATE SKIP LOCKED)
       UPDATE author_applications a SET mail_due=now()+interval '10 minutes' FROM next,users u WHERE a.id=next.id AND u.id=a.user_id
       RETURNING a.id,a.status,CASE WHEN u.email_verified_at IS NOT NULL AND NOT u.is_anonymized THEN u.email END,u.preferred_lang")
       .fetch_optional(&state.db).await?;
    let Some((id, status, email, lang)) = next else {
        return Ok(false);
    };
    if let Some(email) = email {
        mail::send_author_decision(
            &state.config.primary_origin,
            &email,
            &lang,
            status == "approved",
        )
        .await?;
    }
    sqlx::query("UPDATE author_applications SET mail_due=NULL WHERE id=$1")
        .bind(id)
        .execute(&state.db)
        .await?;
    Ok(true)
}
pub async fn deliver_decisions(state: AppState) {
    loop {
        match deliver_first50(&state).await {
            Ok(true) => continue,
            Ok(false) => {}
            Err(_) => tracing::warn!("first50 notice deferred"),
        }
        match deliver_one(&state).await {
            Ok(true) => continue,
            Ok(false) => {}
            Err(e) => tracing::warn!(error=%e,"author decision notification delayed"),
        }
        tokio::time::sleep(Duration::from_secs(30)).await;
    }
}

// Commit the deduplicated inbox item before SMTP. Retry only the mail, without
// keeping a database connection open or writing recipient information to logs.
async fn deliver_first50(state: &AppState) -> anyhow::Result<bool> {
    let next:Option<(Uuid,String,Option<String>,String)>=sqlx::query_as(
        "WITH picked AS (
            SELECT n.participant,n.event,p.seller_id,u.email,u.email_verified_at
            FROM first50_notices n JOIN first50_active p ON p.id=n.participant
            JOIN users u ON u.id=p.seller_id
            WHERE n.delivered IS NULL AND n.due<=now() AND NOT u.is_anonymized
              AND (n.lease_until IS NULL OR n.lease_until<now())
            ORDER BY n.due LIMIT 1 FOR UPDATE OF n SKIP LOCKED
         ), leased AS (
            UPDATE first50_notices n SET lease_until=now()+interval '10 minutes'
            FROM picked k WHERE (n.participant,n.event)=(k.participant,k.event)
            RETURNING n.*, k.seller_id, CASE WHEN k.email_verified_at IS NOT NULL THEN k.email END AS recipient
         ), inbox AS (
            INSERT INTO user_notifications(id,user_id,category,severity,title,body,href,dedupe_key)
            SELECT uuidv7(),seller_id,'sales','info','Первые 50 авторов',body,'/seller/modules',
                'first50:'||participant||':'||event FROM leased ON CONFLICT DO NOTHING
         ) SELECT participant,event,recipient,body FROM leased")
        .fetch_optional(&state.db).await?;
    let Some((id,event,email,body))=next else {return Ok(false)};
    if let Some(email)=email {
        mail::send_first50(&state.config.primary_origin,&email,&body).await?;
    }
    sqlx::query("UPDATE first50_notices SET delivered=now() WHERE participant=$1 AND event=$2")
        .bind(id).bind(event).execute(&state.db).await?;
    Ok(true)
}
