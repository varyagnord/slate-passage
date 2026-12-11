use super::auth::AdminSession;
use crate::{
    error::{AppError, HtmlTemplate},
    services::{auth, mail},
    state::AppState,
};
use axum::{
    Form,
    extract::{Extension, Query, State},
    http::{HeaderValue, header::REFERRER_POLICY},
    response::{Redirect, Response},
};
use serde::Deserialize;

#[derive(Deserialize)]
pub struct EmailForm {
    email: String,
}

pub async fn request(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Form(form): Form<EmailForm>,
) -> Result<Redirect, AppError> {
    if !actor.fresh {
        return Err(AppError::Forbidden);
    }
    let email = mail::email_address(&form.email)
        .ok_or_else(|| AppError::BadRequest("Проверьте адрес почты.".into()))?;
    if !auth::permit(
        &state.db,
        "staff-email-user",
        &actor.user_id.to_string(),
        3,
        900,
    )
    .await?
        || !auth::permit(&state.db, "staff-email-address", &email, 5, 3600).await?
    {
        return Err(AppError::BadRequest("Попробуйте снова чуть позже.".into()));
    }
    let token = auth::issue_token()?;
    let digest = auth::token_hash(&token).ok_or(AppError::Forbidden)?;
    sqlx::query("INSERT INTO staff_notification_email(user_id,pending_email,pending_digest,pending_until,pending_epoch)
        SELECT id,$2,$3,now()+interval '30 minutes',auth_epoch FROM users
        WHERE id=$1 AND role_code='superadmin' AND NOT is_anonymized
        ON CONFLICT(user_id) DO UPDATE SET pending_email=excluded.pending_email,
         pending_digest=excluded.pending_digest,pending_until=excluded.pending_until,pending_epoch=excluded.pending_epoch")
        .bind(actor.user_id).bind(&email).bind(digest.as_slice()).execute(&state.db).await?;
    if mail::send_action(
        &state.config.primary_origin,
        &email,
        mail::AccountAction::StaffNotifications,
        &token,
        "ru",
    )
    .await
    .is_err()
    {
        sqlx::query("UPDATE staff_notification_email SET pending_email=NULL,pending_digest=NULL,pending_until=NULL,pending_epoch=NULL
            WHERE user_id=$1 AND pending_digest=$2")
            .bind(actor.user_id).bind(digest.as_slice()).execute(&state.db).await?;
        return Err(AppError::BadRequest(
            "Письмо пока не удалось отправить. Попробуйте позже.".into(),
        ));
    }
    Ok(Redirect::to("/admin/security?email=pending#staff-email"))
}

#[derive(Deserialize)]
pub struct Token {
    token: String,
}

#[derive(Deserialize)]
pub struct ConfirmationLink {
    token: Option<String>,
}

pub async fn page(Query(link): Query<ConfirmationLink>) -> Response {
    // An email client opens this page cross-site, before the Strict admin cookie
    // can be sent. Only the same-origin form may consume the code.
    let token = link
        .token
        .filter(|token| auth::token_hash(token).is_some())
        .unwrap_or_default();
    super::session::no_store((
        [(REFERRER_POLICY, HeaderValue::from_static("origin"))],
        HtmlTemplate(miropencart_templates::StaffEmailConfirm { token }),
    ))
}

pub async fn confirm(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Form(form): Form<Token>,
) -> Result<Redirect, AppError> {
    let digest = auth::token_hash(&form.token).ok_or(AppError::Forbidden)?;
    let mut tx = state.db.begin().await?;
    let changed = sqlx::query("UPDATE staff_notification_email e SET email=e.pending_email,verified_at=now(),
        pending_email=NULL,pending_digest=NULL,pending_until=NULL,pending_epoch=NULL
        FROM users u WHERE e.user_id=u.id AND u.id=$1 AND u.role_code='superadmin' AND NOT u.is_anonymized
        AND e.pending_digest=$2 AND e.pending_until>now() AND e.pending_epoch=u.auth_epoch")
        .bind(actor.user_id).bind(digest.as_slice()).execute(&mut *tx).await?.rows_affected();
    if changed == 1 {
        super::admin_access::audited(
            &mut tx,
            actor.user_id,
            actor.user_id,
            "notification-email-confirmed",
        )
        .await?;
        tx.commit().await?;
    }
    Ok(Redirect::to(if changed == 1 {
        "/admin/security?email=confirmed#staff-email"
    } else {
        "/admin/security?email=expired#staff-email"
    }))
}

pub async fn deliver_notices(state: AppState) {
    loop {
        // Claim before SMTP to avoid duplicating a message after an ambiguous timeout.
        let result: Result<Option<(uuid::Uuid, String, String, String)>, sqlx::Error> =
            sqlx::query_as(
                "WITH ready AS (
                SELECT n.id,e.email FROM payout_owner_notices n
                JOIN staff_notification_email e ON e.user_id=$1 AND e.verified_at<=n.created_at
                JOIN users u ON u.id=e.user_id AND u.role_code='superadmin' AND NOT u.is_anonymized
                WHERE n.email_claimed_at IS NULL AND n.read_at IS NULL
                ORDER BY n.id LIMIT 1 FOR UPDATE OF n SKIP LOCKED
             )
             UPDATE payout_owner_notices n SET email_claimed_at=now() FROM ready
             WHERE n.id=ready.id RETURNING n.id,n.title,n.target,ready.email",
            )
            .bind(super::admin_access::OWNER)
            .fetch_optional(&state.db)
            .await;
        if let Ok(Some((id, title, target, address))) = result {
            let delivered =
                mail::send_staff_notice(&state.config.primary_origin, &address, &title, &target)
                    .await
                    .is_ok();
            let _ = sqlx::query("UPDATE payout_owner_notices SET email_finished=$2 WHERE id=$1")
                .bind(id)
                .bind(delivered)
                .execute(&state.db)
                .await;
            if !delivered {
                tracing::warn!(notice=%id,"Staff notice email delivery not confirmed");
            }
        }
        tokio::time::sleep(std::time::Duration::from_secs(30)).await;
    }
}
