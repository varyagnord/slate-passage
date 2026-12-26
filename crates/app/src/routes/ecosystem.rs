//! Consolidated P1 & P2 Ecosystem Routes:
//! - GR-08: Customer "My Stores" stack profiles + 4-state compatibility matrix
//! - GR-09: Free "Mir OpenCart" Admin Connector revocable SHA-256 tokens & Heartbeat API
//! - GR-07: Developer Demand analytics (anonymity threshold >= 5) & one-shot release watch
//! - GR-12: Studio Organizations & Author-Approved License Transfers
//! - GR-15: Approval-Gated Support Knowledge Base Drafts
//! - GR-16: Compatibility-Filtered Holdout Recommendations API

use axum::{
    Extension, Form, Json,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Redirect},
};
use miropencart_templates::roadmap::{
    ConnectorTokenView, CustomerStoresTemplate, DemandTopicRow, SellerDemandTemplate,
    StoreCardView, StoreCompatibilityRow, StudioOrgView,
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::{auth::require_same_origin, customer, visitor::no_store};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    state::AppState,
};

fn hash_connector_token(raw: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"miropencart:connector:v1:");
    hasher.update(raw.as_bytes());
    hasher.finalize().into()
}

fn compat_status_label(status: &str) -> &'static str {
    match status {
        "verified" => "Подтверждено в лаборатории",
        "declared" => "Заявлено автором",
        "conflict" => "Обнаружен конфликт",
        _ => "Не проверено",
    }
}

fn evidence_label(kind: &str, sha: &str, tested: &str) -> String {
    let prefix = match kind {
        "lab_sandbox" => "Протокол лаборатории",
        "author_declaration" => "Декларация автора",
        "buyer_report" => "Отчёт магазина",
        "staff_audit" => "Проверка редакции",
        _ => "Без протокола",
    };
    if sha.is_empty() {
        format!("{prefix} · {tested}")
    } else {
        let short_sha: String = sha.chars().take(10).collect();
        format!("{prefix} · {tested} · #{short_sha}")
    }
}

fn sanitize_store_domain(raw: &str) -> Result<String, AppError> {
    let cleaned = raw
        .trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .split('/')
        .next()
        .unwrap_or("")
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if cleaned.len() < 3
        || cleaned.len() > 190
        || !cleaned.contains('.')
        || !cleaned
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-'))
    {
        return Err(AppError::BadRequest("Укажите корректный домен магазина.".into()));
    }
    Ok(cleaned)
}

#[derive(Deserialize)]
pub struct StoresQuery {
    #[serde(default)]
    notice: String,
    #[serde(default)]
    issued: String,
}

/// Customer account page: "Мои магазины" (GR-08), Connector Tokens (GR-09), and Studios (GR-12).
pub async fn account_stores(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
    Query(q): Query<StoresQuery>,
) -> Result<impl IntoResponse, AppError> {
    let Some(user) = customer::current(&state, &headers).await? else {
        return Ok(Redirect::to("/auth/login?next=/account/stores").into_response());
    };

    let raw_stores: Vec<(Uuid, String, String, String, String, String, String, i64)> =
        sqlx::query_as(
            "SELECT s.id,
                    s.title,
                    s.domain,
                    s.cms_family,
                    s.cms_version,
                    s.php_version,
                    s.theme_name,
                    coalesce((
                        SELECT count(*) FROM store_connector_tokens t
                        WHERE t.store_id = s.id AND t.revoked_at IS NULL
                    ), 0)::bigint
             FROM customer_stores s
             WHERE s.user_id = $1
             ORDER BY s.updated_at DESC",
        )
        .bind(user.id)
        .fetch_all(&state.db)
        .await?;

    // Fetch buyer's purchased modules once and match against compatibility evidence per store
    let purchased: Vec<(Uuid, String, String)> = sqlx::query_as(
        "SELECT DISTINCT m.id, m.title, m.slug
         FROM orders o
         JOIN order_items i ON i.order_id = o.id
         JOIN modules m ON m.id = i.module_id
         WHERE o.buyer_id = $1 AND o.status = 'paid' AND i.refunded_by IS NULL
         ORDER BY m.title ASC
         LIMIT 50",
    )
    .bind(user.id)
    .fetch_all(&state.db)
    .await?;

    let mut stores = Vec::with_capacity(raw_stores.len());
    for (id, title, domain, cms_family, cms_version, php_version, theme_name, active_tokens) in
        raw_stores
    {
        let mut compat_rows = Vec::with_capacity(purchased.len());
        if !purchased.is_empty() {
            let mod_ids: Vec<Uuid> = purchased.iter().map(|(mid, _, _)| *mid).collect();
            let ev_rows: Vec<(Uuid, String, String, String, String)> = sqlx::query_as(
                "SELECT module_id,
                        status,
                        evidence_kind,
                        archive_sha256,
                        to_char(tested_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY')
                 FROM actual_compatibility
                 WHERE module_id = ANY($1)
                   AND cms_family = $2
                   AND cms_version = $3
                   AND php_version = $4 AND theme IN ('*',lower($5)) ORDER BY CASE status WHEN 'conflict' THEN 0 WHEN 'verified' THEN 1 ELSE 2 END" ,
            )
            .bind(&mod_ids)
            .bind(&cms_family)
            .bind(&cms_version)
            .bind(&php_version)
            .bind(&theme_name)
            .fetch_all(&state.db)
            .await?;

            for (mid, mtitle, mslug) in &purchased {
                if let Some((_, status, kind, sha, tested)) =
                    ev_rows.iter().find(|r| r.0 == *mid)
                {
                    compat_rows.push(StoreCompatibilityRow {
                        module_title: mtitle.clone(),
                        module_slug: mslug.clone(),
                        status: status.clone(),
                        status_label: compat_status_label(status).to_owned(),
                        evidence_label: evidence_label(kind, sha, tested),
                    });
                } else {
                    compat_rows.push(StoreCompatibilityRow {
                        module_title: mtitle.clone(),
                        module_slug: mslug.clone(),
                        status: "untested".to_owned(),
                        status_label: compat_status_label("untested").to_owned(),
                        evidence_label: format!("{cms_family} {cms_version} · PHP {php_version}"),
                    });
                }
            }
        }
        stores.push(StoreCardView {
            id: id.to_string(),
            title,
            domain,
            cms_family,
            cms_version,
            php_version,
            theme_name,
            active_tokens,
            compat_rows,
        });
    }

    let raw_tokens: Vec<(Uuid, String, String, String, String)> = sqlx::query_as(
        "SELECT t.id,
                s.title,
                coalesce(nullif(t.plugin_version, ''), 'не подключался'),
                coalesce(to_char(t.last_seen_at AT TIME ZONE 'Europe/Moscow', 'DD.MM HH24:MI'), '—'),
                to_char(t.created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY')
         FROM store_connector_tokens t
         JOIN customer_stores s ON s.id = t.store_id
         WHERE t.user_id = $1 AND t.revoked_at IS NULL
         ORDER BY t.created_at DESC",
    )
    .bind(user.id)
    .fetch_all(&state.db)
    .await?;

    let tokens = raw_tokens
        .into_iter()
        .map(
            |(id, store_title, plugin_version, last_seen, created_at)| ConnectorTokenView {
                id: id.to_string(),
                store_title,
                plugin_version,
                last_seen,
                created_at,
            },
        )
        .collect();

    let raw_studios: Vec<(Uuid, String, String, i64, i64)> = sqlx::query_as(
        "SELECT o.id,
                o.title,
                m.role,
                (SELECT count(*) FROM customer_stores s WHERE s.studio_id = o.id)::bigint,
                (SELECT count(*) FROM studio_members sm WHERE sm.studio_id = o.id)::bigint
         FROM studio_members m
         JOIN studio_orgs o ON o.id = m.studio_id
         WHERE m.user_id = $1
         ORDER BY o.created_at DESC",
    )
    .bind(user.id)
    .fetch_all(&state.db)
    .await?;

    let studios = raw_studios
        .into_iter()
        .map(|(id, title, role, stores_count, members_count)| StudioOrgView {
            id: id.to_string(),
            title,
            role,
            stores_count,
            members_count,
        })
        .collect();

    Ok(no_store(HtmlTemplate(CustomerStoresTemplate {
        lang,
        stores,
        tokens,
        studios,
        issued_token_once: q.issued,
        notice: q.notice,
    }))
    .into_response())
}

#[derive(Deserialize)]
pub struct SaveStoreForm {
    title: String,
    domain: String,
    cms_family: String,
    cms_version: String,
    php_version: String,
    #[serde(default)]
    theme_name: String,
}

pub async fn upsert_store(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<SaveStoreForm>,
) -> Result<Redirect, AppError> {
    require_same_origin(&state, &headers)?;
    let user = customer::current(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    let title: String = form.title.trim().chars().take(96).collect();
    if title.is_empty() {
        return Err(AppError::BadRequest("Укажите название магазина.".into()));
    }
    let domain = sanitize_store_domain(&form.domain)?;
    let cms_family = match form.cms_family.as_str() {
        "opencart" | "ocstore" => form.cms_family.as_str(),
        _ => return Err(AppError::BadRequest("Выберите OpenCart или ocStore.".into())),
    };
    let cms_version: String = form.cms_version.trim().chars().take(24).collect();
    let php_version: String = form.php_version.trim().chars().take(16).collect();
    let theme_name: String = form.theme_name.trim().chars().take(64).collect();
    if cms_version.len() < 3 || php_version.len() < 3 {
        return Err(AppError::BadRequest("Укажите версии CMS и PHP.".into()));
    }

    sqlx::query(
        "INSERT INTO customer_stores (user_id, title, domain, cms_family, cms_version, php_version, theme_name)
         VALUES ($1, $2, $3, $4, $5, $6, $7)
         ON CONFLICT (user_id, domain)
         DO UPDATE SET
             title = EXCLUDED.title,
             cms_family = EXCLUDED.cms_family,
             cms_version = EXCLUDED.cms_version,
             php_version = EXCLUDED.php_version,
             theme_name = EXCLUDED.theme_name,
             updated_at = now()",
    )
    .bind(user.id)
    .bind(&title)
    .bind(&domain)
    .bind(cms_family)
    .bind(&cms_version)
    .bind(&php_version)
    .bind(if theme_name.is_empty() { "default" } else { &theme_name })
    .execute(&state.db)
    .await?;

    Ok(Redirect::to("/account/stores?notice=store_saved"))
}

pub async fn delete_store(
    State(state): State<AppState>,
    Path(store_id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Redirect, AppError> {
    require_same_origin(&state, &headers)?;
    let user = customer::current(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    sqlx::query("DELETE FROM customer_stores WHERE id = $1 AND user_id = $2")
        .bind(store_id)
        .bind(user.id)
        .execute(&state.db)
        .await?;
    Ok(Redirect::to("/account/stores?notice=store_deleted"))
}

/// GR-09: Issues a revocable bearer token for the free OpenCart admin connector.
/// Only the SHA-256 hash is stored in PostgreSQL; the plaintext token is returned once.
pub async fn issue_connector_token(
    State(state): State<AppState>,
    Path(store_id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Redirect, AppError> {
    require_same_origin(&state, &headers)?;
    let user = customer::current(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;

    let owns_store: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM customer_stores WHERE id = $1 AND user_id = $2)",
    )
    .bind(store_id)
    .bind(user.id)
    .fetch_one(&state.db)
    .await?;
    if !owns_store {
        return Err(AppError::NotFound);
    }

    let raw_token = format!("moc_conn_{}{}", Uuid::now_v7().simple(), Uuid::new_v4().simple());
    let digest = hash_connector_token(&raw_token);

    sqlx::query(
        "INSERT INTO store_connector_tokens (store_id, user_id, token_hash)
         VALUES ($1, $2, $3)",
    )
    .bind(store_id)
    .bind(user.id)
    .bind(digest.as_slice())
    .execute(&state.db)
    .await?;

    Ok(Redirect::to(&format!(
        "/account/stores?notice=token_issued&issued={raw_token}"
    )))
}

pub async fn revoke_connector_token(
    State(state): State<AppState>,
    Path(token_id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Redirect, AppError> {
    require_same_origin(&state, &headers)?;
    let user = customer::current(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    sqlx::query(
        "UPDATE store_connector_tokens SET revoked_at = now() WHERE id = $1 AND user_id = $2 AND revoked_at IS NULL",
    )
    .bind(token_id)
    .bind(user.id)
    .execute(&state.db)
    .await?;
    Ok(Redirect::to("/account/stores?notice=token_revoked"))
}

#[derive(Deserialize)]
pub struct ConnectorHeartbeatPayload {
    #[serde(default)]
    plugin_version: String,
    #[serde(default)]
    cms_version: String,
    #[serde(default)]
    php_version: String,
}

/// GR-09: Signed OpenCart Admin Connector heartbeat endpoint (`Authorization: Bearer moc_conn_...`).
/// Returns minimal licensed modules metadata, latest versions, and compatibility statuses.
pub async fn api_connector_heartbeat(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<ConnectorHeartbeatPayload>,
) -> Result<impl IntoResponse, AppError> {
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|s| s.starts_with("moc_conn_") && s.len() >= 32)
        .ok_or(AppError::Unauthorized)?;

    let digest = hash_connector_token(bearer);
    let token_row: Option<(Uuid, Uuid, Uuid, String, String, String, String)> = sqlx::query_as(
        "SELECT t.id, t.store_id, t.user_id, s.domain, s.cms_family, s.cms_version, s.php_version
         FROM store_connector_tokens t
         JOIN customer_stores s ON s.id = t.store_id
         WHERE t.token_hash = $1 AND t.revoked_at IS NULL",
    )
    .bind(digest.as_slice())
    .fetch_optional(&state.db)
    .await?;

    let Some((token_id, store_id, user_id, domain, cms_family, cms_version, php_version)) =
        token_row
    else {
        return Err(AppError::Unauthorized);
    };

    let plugin_ver: String = body.plugin_version.trim().chars().take(32).collect();
    sqlx::query(
        "UPDATE store_connector_tokens
         SET last_seen_at = now(),
             plugin_version = CASE WHEN $2 <> '' THEN $2 ELSE plugin_version END
         WHERE id = $1",
    )
    .bind(token_id)
    .bind(&plugin_ver)
    .execute(&state.db)
    .await?;

    let eff_cms = if body.cms_version.trim().len() >= 3 {
        body.cms_version.trim().chars().take(24).collect::<String>()
    } else {
        cms_version
    };
    let eff_php = if body.php_version.trim().len() >= 3 {
        body.php_version.trim().chars().take(16).collect::<String>()
    } else {
        php_version
    };

    let modules: Vec<(Uuid, String, String, String, String)> = sqlx::query_as(
        "SELECT DISTINCT m.id,
                m.title,
                m.slug,
                coalesce(m.current_version, '1.0.0'),
                coalesce(ev.status, 'untested')
         FROM orders o
         JOIN order_items i ON i.order_id = o.id
         JOIN modules m ON m.id = i.module_id
         LEFT JOIN LATERAL (SELECT status FROM actual_compatibility ev WHERE ev.module_id = m.id
          AND ev.cms_family = $2
          AND ev.cms_version = $3
          AND ev.php_version = $4 AND ev.theme IN ('*',lower((SELECT theme_name FROM customer_stores WHERE id=$5)))
          ORDER BY CASE status WHEN 'conflict' THEN 0 WHEN 'verified' THEN 1 ELSE 2 END LIMIT 1) ev ON true
         WHERE o.buyer_id = $1 AND o.status = 'paid' AND i.refunded_by IS NULL
         ORDER BY m.title ASC
         LIMIT 100",
    )
    .bind(user_id)
    .bind(&cms_family)
    .bind(&eff_cms)
    .bind(&eff_php)
    .bind(store_id)
    .fetch_all(&state.db)
    .await?;

    let items: Vec<serde_json::Value> = modules
        .into_iter()
        .map(|(id, title, slug, version, compat)| {
            serde_json::json!({
                "module_id": id,
                "title": title,
                "slug": slug,
                "latest_version": version,
                "compatibility": compat,
                "docs_url": format!("{}/module/{slug}", state.config.primary_origin.as_str().trim_end_matches('/'))
            })
        })
        .collect();

    Ok(no_store(Json(serde_json::json!({
        "store_id": store_id,
        "domain": domain,
        "cms_family": cms_family,
        "cms_version": eff_cms,
        "php_version": eff_php,
        "backup_required_before_update": true,
        "modules": items
    }))))
}

#[derive(Deserialize)]
pub struct CreateStudioForm {
    title: String,
    #[serde(default)]
    website: String,
}

/// GR-12: Creates a Studio organization with isolated client workspaces.
pub async fn create_studio(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<CreateStudioForm>,
) -> Result<Redirect, AppError> {
    require_same_origin(&state, &headers)?;
    let user = customer::current(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    let title: String = form.title.trim().chars().take(120).collect();
    if title.len() < 2 {
        return Err(AppError::BadRequest("Укажите название студии (от 2 символов).".into()));
    }
    let website: String = form.website.trim().chars().take(200).collect();

    let mut tx = state.db.begin().await?;
    let studio_id: Uuid = sqlx::query_scalar(
        "INSERT INTO studio_orgs (owner_id, title, website) VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(user.id)
    .bind(&title)
    .bind(&website)
    .fetch_one(&mut *tx)
    .await?;

    sqlx::query(
        "INSERT INTO studio_members (studio_id, user_id, role) VALUES ($1, $2, 'owner')",
    )
    .bind(studio_id)
    .bind(user.id)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(Redirect::to("/account/stores?notice=studio_created"))
}

// Keep only known product categories, even when a query contains private data.
fn missing_topic(query: &str) -> Option<&'static str> {
    for word in query.to_lowercase().split(|c: char| !c.is_alphanumeric()) {
        let topic = match word {
            "доставка" | "доставки" | "delivery" | "сдэк" | "cdek" => "Доставка",
            "оплата" | "оплаты" | "эквайринг" | "payment" => "Оплата",
            "1с" | "1c" => "1С",
            "seo" | "сео" => "SEO",
            "фильтр" | "фильтры" | "filter" => "Фильтры",
            "импорт" | "import" => "Импорт",
            "экспорт" | "export" => "Экспорт",
            "ozon" | "озон" => "Ozon",
            "wildberries" | "вб" => "Wildberries",
            "телеграм" | "telegram" => "Telegram",
            "whatsapp" | "ватсап" => "WhatsApp",
            "crm" | "срм" => "CRM",
            "касса" | "кассы" | "ккт" => "Онлайн-кассы",
            "бонусы" | "лояльность" => "Программы лояльности",
            _ => continue,
        };
        return Some(topic);
    }
    None
}

#[test]
fn misses_never_persist_free_text() {
    assert_eq!(missing_topic("Импорт клиент@example.org"), Some("Импорт"));
    assert_eq!(missing_topic("private.example.org 79876543210"), None);
    assert_eq!(missing_topic("CRM"), Some("CRM"));
}

pub(super) async fn record_miss(state: &AppState, headers: &HeaderMap, query: &str) {
    let Some(topic) = missing_topic(query) else { return };
    let Ok(Some(user)) = customer::current(state, headers).await else { return };
    if !user.email_verified { return }
    // Best effort only. Never queue work behind checkout queries.
    let Some(mut conn) = state.db.try_acquire() else { return };
    let write = sqlx::query(
        "INSERT INTO catalog_miss_topics (topic,user_id) VALUES ($1,$2)
         ON CONFLICT (user_id,topic) DO UPDATE SET last_seen=now()
         WHERE catalog_miss_topics.last_seen < now()-interval '1 hour'"
    ).bind(topic).bind(user.id).execute(&mut *conn);
    let _ = tokio::time::timeout(std::time::Duration::from_millis(40), write).await;
}

pub async fn seller_demand(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, AppError> {
    let Some(user) = customer::current(&state, &headers).await? else {
        return Ok(Redirect::to("/auth/login?next=/seller/demand").into_response());
    };
    if !user.is_seller {
        return Err(AppError::Forbidden);
    }

    let raw_topics: Vec<(String, i64, i64, String)> = sqlx::query_as(
        "WITH interest AS (
            SELECT lower(topic_slug) AS topic, user_id, false AS missed, topic_slug AS label
            FROM developer_demand_watches WHERE created_at >= now()-interval '30 days'
            UNION ALL
            SELECT lower(topic), user_id, true, topic FROM catalog_miss_topics
            WHERE last_seen >= now()-interval '30 days'
        ), ranked AS (
            SELECT topic, coalesce(max(label) FILTER (WHERE missed), min(label)) AS label,
                   count(DISTINCT user_id) AS people
            FROM interest GROUP BY topic HAVING count(DISTINCT user_id) >= 5
            ORDER BY people DESC, topic LIMIT 40
        )
        SELECT r.label, r.people, count(w.user_id) FILTER (WHERE w.notified_at IS NULL),
               CASE WHEN count(DISTINCT w.user_id) >= 5
                    THEN coalesce(mode() WITHIN GROUP (ORDER BY nullif(w.oc_version_hint,'')), '—')
                    ELSE '—' END
        FROM ranked r LEFT JOIN developer_demand_watches w ON lower(w.topic_slug)=r.topic
        GROUP BY r.topic,r.label,r.people ORDER BY r.people DESC,r.topic",
    )
    .fetch_all(&state.db)
    .await?;

    let topics = raw_topics
        .into_iter()
        .map(|(topic, unique_sessions, watchers, oc_version_hint)| DemandTopicRow {
            topic: topic.trim_start_matches("search.miss.").to_owned(),
            unique_sessions,
            watchers,
            oc_version_hint,
        })
        .collect();

    let kb_pending_count: i64 = sqlx::query_scalar(
        "SELECT count(*)::bigint FROM support_kb_drafts WHERE seller_id = $1 AND status = 'draft'",
    )
    .bind(user.id)
    .fetch_one(&state.db)
    .await?;

    Ok(no_store(HtmlTemplate(SellerDemandTemplate {
        lang,
        topics,
        kb_pending_count,
    }))
    .into_response())
}

#[derive(Deserialize)]
pub struct DemandWatchPayload {
    topic_slug: String,
    #[serde(default)]
    oc_version_hint: String,
    consent: bool,
}

/// GR-07: One-shot buyer notification watch for missing catalog solutions (explicit consent required).
pub async fn api_demand_watch(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<DemandWatchPayload>,
) -> Result<impl IntoResponse, AppError> {
    require_same_origin(&state, &headers)?;
    if !body.consent {
        return Err(AppError::BadRequest(
            "Требуется явное согласие на однократное уведомление.".into(),
        ));
    }
    let user = customer::current(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    let slug: String = body.topic_slug.trim().chars().take(80).collect();
    if slug.len() < 2 {
        return Err(AppError::BadRequest("Укажите тему запроса.".into()));
    }
    let hint: String = body.oc_version_hint.trim().chars().take(24).collect();

    let unsub: Uuid = sqlx::query_scalar(
        "INSERT INTO developer_demand_watches (user_id, topic_slug, oc_version_hint)
         VALUES ($1, $2, $3)
         ON CONFLICT (user_id, topic_slug)
         DO UPDATE SET oc_version_hint = EXCLUDED.oc_version_hint
         RETURNING unsubscribe_token",
    )
    .bind(user.id)
    .bind(&slug)
    .bind(&hint)
    .fetch_one(&state.db)
    .await?;

    Ok(Json(serde_json::json!({
        "subscribed": true,
        "unsubscribe_token": unsub
    })))
}

/// GR-15: Explicit seller approval before an anonymized support Q&A draft enters the public KB.
pub async fn seller_approve_kb_draft(
    State(state): State<AppState>,
    Path(draft_id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<StatusCode, AppError> {
    require_same_origin(&state, &headers)?;
    let user = customer::current(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    if !user.is_seller {
        return Err(AppError::Forbidden);
    }

    let updated = sqlx::query(
        "UPDATE support_kb_drafts
         SET status = 'approved', approved_by = $2, approved_at = now()
         WHERE id = $1 AND seller_id = $2 AND status = 'draft'",
    )
    .bind(draft_id)
    .bind(user.id)
    .execute(&state.db)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(AppError::NotFound);
    }
    Ok(StatusCode::NO_CONTENT)
}

/// GR-16: Compatibility-filtered recommendations with deterministic 80/20 treatment/control holdout.
pub async fn api_recommendations(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, AppError> {
    let Some(user) = customer::current(&state, &headers).await? else {
        return Ok(no_store(Json(serde_json::json!({
            "cohort": "guest",
            "items": []
        }))));
    };

    // Deterministic 20% holdout control group by last byte of user UUID
    let default_cohort = if user.id.as_bytes()[15] % 5 == 0 {
        "control"
    } else {
        "treatment"
    };

    let (cohort, consent_ok): (String, bool) = sqlx::query_as(
        "INSERT INTO recommendation_assignments (user_id, cohort, consent_ok)
         VALUES ($1, $2, true)
         ON CONFLICT (user_id) DO UPDATE SET user_id = EXCLUDED.user_id
         RETURNING cohort, consent_ok",
    )
    .bind(user.id)
    .bind(default_cohort)
    .fetch_one(&state.db)
    .await?;

    if !consent_ok || cohort == "control" {
        return Ok(no_store(Json(serde_json::json!({
            "cohort": cohort,
            "items": []
        }))));
    }

    let recs: Vec<(Uuid, String, String, i64)> = sqlx::query_as(
        "SELECT m.id, m.title, m.slug, m.price_kopecks
         FROM modules m
         WHERE m.status = 'published' AND NOT m.is_demo
           AND NOT EXISTS (
               SELECT 1 FROM orders o
               JOIN order_items i ON i.order_id = o.id
               WHERE o.buyer_id = $1 AND o.status = 'paid' AND i.module_id = m.id
           )
           AND NOT EXISTS (
               SELECT 1 FROM actual_compatibility ev
               JOIN customer_stores s ON s.user_id = $1
                 AND s.cms_family = ev.cms_family
                 AND s.cms_version = ev.cms_version
                 AND s.php_version = ev.php_version
               WHERE ev.module_id = m.id AND ev.status = 'conflict'
           )
         ORDER BY m.sales_count DESC, m.updated_at DESC
         LIMIT 6",
    )
    .bind(user.id)
    .fetch_all(&state.db)
    .await?;

    let items: Vec<serde_json::Value> = recs
        .into_iter()
        .map(|(id, title, slug, price_kopecks)| {
            serde_json::json!({
                "id": id,
                "title": title,
                "slug": slug,
                "price_kopecks": price_kopecks
            })
        })
        .collect();

    Ok(no_store(Json(serde_json::json!({
        "cohort": cohort,
        "items": items
    }))))
}
