use super::{
    admin_access::{OWNER, management},
    auth::{AdminSession, require_same_origin},
    session,
};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    state::AppState,
};
use axum::{
    Extension, Form,
    extract::{Query, State},
    http::HeaderMap,
    response::{IntoResponse, Redirect, Response},
};
use miropencart_templates::ReleasePolicy;
use serde::Deserialize;
use uuid::Uuid;

const PAGE: &str = "/admin/security/releases";
fn bad() -> AppError {
    AppError::BadRequest(
        "Проверьте выбор, срок и обоснование. Возможно, запись уже изменена.".into(),
    )
}

#[derive(Deserialize)]
pub struct Search {
    #[serde(default)]
    q: String,
}
pub async fn desk(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Query(Search { q }): Query<Search>,
) -> Result<Response, AppError> {
    if a.user_id != OWNER {
        return Err(AppError::Forbidden);
    }
    if q.len() > 200 {
        return Err(bad());
    }
    let counts: (i64, i64, i64) = sqlx::query_as(
        "SELECT count(*)
         FILTER(WHERE coalesce(c.background,c.state)='running'),count(*)
         FILTER(WHERE coalesce(c.background,c.state)='queued'
         AND NOT coalesce(r.paused,false) AND coalesce(r.lab_mode,lab_default_mode())<>'off'),count(*)
         FILTER(WHERE coalesce(c.background,c.state)='queued'
         AND r.paused)
         FROM release_candidates c
         LEFT JOIN effective_release_rule r USING(module_id,seller_id)",
    )
    .fetch_one(&s.db)
    .await?;
    let default_mode = sqlx::query_scalar("SELECT lab_default_mode()").fetch_one(&s.db).await?;
    let heartbeat: Option<String> = sqlx::query_scalar(
        "SELECT upper(host)||CASE WHEN seen_at > now()-interval '6 minutes' THEN ' · исполнитель доступен' ELSE ' · нет свежего сигнала' END
         ||' · '||to_char(seen_at AT TIME ZONE 'Europe/Moscow','DD.MM HH24:MI')||' мск' FROM lab_heartbeat")
        .fetch_optional(&s.db).await?;
    let history = sqlx::query_as(
        "SELECT m.title,r.version,to_char(u.applied_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI'),v.reason
         FROM release_rule_usage u
         JOIN module_releases r ON r.id=u.release_id
         JOIN modules m ON m.id=r.module_id
         JOIN release_reviews v ON v.id=u.review_id
         ORDER BY u.applied_at DESC
         LIMIT 20",
    )
    .fetch_all(&s.db)
    .await?;
    let choices = sqlx::query_as(
        "SELECT m.id::text,u.id::text,m.title,m.slug,u.username
         FROM modules m
         JOIN users u ON u.id=m.seller_id
         WHERE NOT u.is_anonymized
         AND strpos(lower(concat_ws(' ',m.title,m.slug,u.username)),lower($1))>0
         ORDER BY (m.slug IN ('strizh','strizh-lite')) DESC,m.title,m.id
         LIMIT 40",
    )
    .bind(&q)
    .fetch_all(&s.db)
    .await?;
    let rules = sqlx::query_as(
        "SELECT r.id::text,coalesce(m.title,'Все модули автора'),u.username,r.automatic,r.paused,r.allow_reviewed,to_char(r.expires_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI'),r.reason,coalesce(m.slug,''),r.lab_mode
         FROM release_rules r
         JOIN users u ON u.id=r.seller_id
         LEFT JOIN modules m ON m.id=r.module_id
         WHERE r.revoked_at IS NULL
         AND r.expires_at>now()
         ORDER BY r.created_at DESC",
    )
    .fetch_all(&s.db)
    .await?;
    let findings = sqlx::query_as(
        "SELECT o.id::text,m.title,u.username,o.version,o.files,coalesce(v.id,o.id)::text,v.id IS NOT NULL,coalesce(to_char(v.expires_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY'),''),coalesce(r.allow_reviewed,false),coalesce(v.reason,'')
         FROM release_observations o
         JOIN modules m ON m.id=o.module_id
         AND m.seller_id=o.seller_id
         JOIN users u ON u.id=o.seller_id
         LEFT JOIN release_reviews v ON v.observation=o.id
         AND v.revoked_at IS NULL
         AND v.expires_at>now()
         LEFT JOIN effective_release_rule r ON r.module_id=m.id
         WHERE strpos(lower(concat_ws(' ',m.title,m.slug,u.username)),lower($1))>0
         ORDER BY v.id IS NULL,o.seen_at DESC
         LIMIT 100",
    )
    .bind(&q)
    .fetch_all(&s.db)
    .await?;
    Ok(session::no_store(HtmlTemplate(ReleasePolicy {
        lang,
        default_mode,
        heartbeat: heartbeat.unwrap_or_else(|| "Координатор ещё не подключался".into()),
        counts,
        history,
        q,
        choices,
        rules,
        findings,
    })))
}

#[derive(Deserialize)]
pub struct Decision {
    action: String,
    id: Uuid,
    seller: Option<Uuid>,
    scope: Option<String>,
    lab: Option<String>,
    days: Option<i32>,
    reason: Option<String>,
    reviewed: Option<String>,
}
pub async fn decide(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
    headers: HeaderMap,
    Form(f): Form<Decision>,
) -> Result<Response, AppError> {
    require_same_origin(&s, &headers)?;
    let mut tx = management(&s, a).await?;
    let reason = f.reason.as_deref().unwrap_or("").trim();
    if matches!(f.action.as_str(), "save" | "review" | "default")
        && !(5..=320).contains(&reason.chars().count())
    {
        return Err(bad());
    }
    let changed = match f.action.as_str() {
        "default" => {
            let mode = f.lab.as_deref().filter(|v| matches!(*v, "advisory" | "review" | "off")).ok_or_else(bad)?;
            sqlx::query("INSERT INTO lab_default_history(mode,actor,reason) VALUES($1,$2,$3)")
                .bind(mode).bind(OWNER).bind(reason).execute(&mut *tx).await?
        }
        "save" => {
            let seller = f.seller.ok_or_else(bad)?;
            let module = match f.scope.as_deref() {
                Some("author") => None,
                Some("module") => Some(f.id),
                _ => return Err(bad()),
            };
            let lab = f.lab.as_deref().ok_or_else(bad)?;
            let (automatic, paused) = match lab {
                "advisory" | "off" => (false, false),
                "auto" => (true, false),
                "pause" => (false, true),
                "review" => (false, false),
                _ => return Err(bad()),
            };
            let days = f
                .days
                .filter(|d| matches!(d, 7 | 30 | 90))
                .ok_or_else(bad)?;
            if sqlx::query_scalar::<_, Uuid>(
                "SELECT id
         FROM modules
         WHERE id=$1
         AND seller_id=$2 FOR SHARE",
            )
            .bind(f.id)
            .bind(seller)
            .fetch_optional(&mut *tx)
            .await?
            .is_none()
            {
                return Err(bad());
            }
            sqlx::query(
                "UPDATE release_rules
         SET revoked_at=now(),revoked_by=$3
         WHERE seller_id=$1
         AND module_id IS NOT DISTINCT
         FROM $2
         AND revoked_at IS NULL",
            )
            .bind(seller)
            .bind(module)
            .bind(OWNER)
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "INSERT INTO release_rules(seller_id,module_id,automatic,paused,allow_reviewed,reason,actor,expires_at,lab_mode)
         VALUES($1,$2,$3,$4,$5,$6,$7,now()+make_interval(days=>$8),$9)",
            )
            .bind(seller)
            .bind(module)
            .bind(automatic)
            .bind(paused)
            .bind(f.reviewed.as_deref() == Some("yes"))
            .bind(reason)
            .bind(OWNER)
            .bind(days)
            .bind(lab)
            .execute(&mut *tx)
            .await?
        }
        "review" => {
            sqlx::query(
                "UPDATE release_reviews
         SET revoked_at=now()
         WHERE observation=$1
         AND expires_at<=now()
         AND revoked_at IS NULL",
            )
            .bind(f.id)
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "INSERT INTO release_reviews(observation,actor,reason) SELECT o.id,$2,$3
         FROM release_observations o
         JOIN effective_release_rule r USING(module_id,seller_id)
         WHERE o.id=$1
         AND r.allow_reviewed
         ON CONFLICT DO NOTHING",
            )
            .bind(f.id)
            .bind(OWNER)
            .bind(reason)
            .execute(&mut *tx)
            .await?
        }
        "revoke" => {
            sqlx::query(
                "UPDATE release_rules
         SET revoked_at=now(),revoked_by=$2
         WHERE id=$1
         AND revoked_at IS NULL",
            )
            .bind(f.id)
            .bind(OWNER)
            .execute(&mut *tx)
            .await?
        }
        "withdraw" => {
            sqlx::query(
                "UPDATE release_reviews
         SET revoked_at=now()
         WHERE id=$1
         AND revoked_at IS NULL",
            )
            .bind(f.id)
            .execute(&mut *tx)
            .await?
        }
        _ => return Err(bad()),
    };
    if changed.rows_affected() != 1 {
        return Err(bad());
    }
    tx.commit().await?;
    Ok(Redirect::to(PAGE).into_response())
}
