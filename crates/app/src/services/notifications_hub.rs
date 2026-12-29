//! Unified Notification Inbox + Web Push + Announcement Broadcast Dispatcher.
//! Connects buyer/author transactional events, module release graph fan-out,
//! real-time `/ws/live` counter pushes, and RFC 8291 Web Push outbox.

use std::collections::HashSet;

use uuid::Uuid;

use crate::{
    services::{chat_hub::UserLiveEvent, dm_bridge, web_push},
    state::AppState,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotifyCategory {
    OrdersBilling,
    ModuleUpdates,
    Messages,
    Announcements,
    Sales,
    System,
}

impl NotifyCategory {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OrdersBilling => "orders_billing",
            Self::ModuleUpdates => "module_updates",
            Self::Messages => "messages",
            Self::Announcements => "announcements",
            Self::Sales => "sales",
            Self::System => "system",
        }
    }

    pub fn label_ru(self) -> &'static str {
        match self {
            Self::OrdersBilling => "Заказы и подписки",
            Self::ModuleUpdates => "Обновления модулей",
            Self::Messages => "Сообщения и ответы",
            Self::Announcements => "Новости площадки",
            Self::Sales => "Продажи и выплаты",
            Self::System => "Системные",
        }
    }
}

pub fn category_pref_allowed(
    category: NotifyCategory,
    orders_billing: bool,
    module_updates: bool,
    messages: bool,
    announcements: bool,
    sales: bool,
) -> bool {
    match category {
        NotifyCategory::OrdersBilling => orders_billing,
        NotifyCategory::ModuleUpdates => module_updates,
        NotifyCategory::Messages => messages,
        NotifyCategory::Announcements => announcements,
        NotifyCategory::Sales => sales,
        NotifyCategory::System => true,
    }
}

pub async fn dispatch_user(
    state: &AppState,
    user_id: Uuid,
    category: NotifyCategory,
    severity: &str,
    title: &str,
    body: &str,
    href: &str,
    dedupe_key: Option<&str>,
    urgency: &str,
    push_tag: &str,
) {
    let notif_id = Uuid::now_v7();
    let sev = match severity {
        "success" | "warning" | "critical" => severity,
        _ => "info",
    };

    let inserted: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO user_notifications
            (id, user_id, category, severity, title, body, href, dedupe_key)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
         ON CONFLICT (user_id, dedupe_key) WHERE dedupe_key IS NOT NULL DO NOTHING
         RETURNING id",
    )
    .bind(notif_id)
    .bind(user_id)
    .bind(category.as_str())
    .bind(sev)
    .bind(title)
    .bind(body)
    .bind(href)
    .bind(dedupe_key)
    .fetch_optional(&state.db)
    .await
    .ok()
    .flatten();

    if inserted.is_none() && dedupe_key.is_some() {
        return;
    }

    let cfg = web_push::load_runtime_config(&state.db).await;
    if cfg.ready() {
        let urg = match urgency {
            "very-low" | "low" | "high" => urgency,
            _ => "normal",
        };
        let queued: i64 = sqlx::query_scalar(
            "WITH pref AS (
                 SELECT COALESCE(
                     CASE $2
                         WHEN 'orders_billing' THEN notify_orders_billing
                         WHEN 'module_updates' THEN notify_module_updates
                         WHEN 'messages'       THEN notify_messages
                         WHEN 'announcements'  THEN notify_announcements
                         WHEN 'sales'          THEN notify_sales
                         ELSE TRUE
                     END,
                     TRUE
                 ) AS allowed
                 FROM (SELECT 1) d
                 LEFT JOIN user_notification_prefs p ON p.user_id = $1
             ),
             ins AS (
                 INSERT INTO web_push_outbox
                     (id, subscription_id, user_id, category, urgency, title, body, url, tag, is_broadcast)
                 SELECT uuidv7(), s.id, $1, $2, $3, $4, $5, $6, $7, FALSE
                 FROM web_push_subscriptions s, pref
                 WHERE s.user_id = $1 AND s.revoked_at IS NULL AND pref.allowed
                 RETURNING 1
             )
             SELECT count(*)::bigint FROM ins",
        )
        .bind(user_id)
        .bind(category.as_str())
        .bind(urg)
        .bind(title)
        .bind(body)
        .bind(if href.is_empty() { "/" } else { href })
        .bind(push_tag)
        .fetch_one(&state.db)
        .await
        .unwrap_or(0);
        if queued > 0 {
            web_push::wake_worker();
        }
    }

    dm_bridge::push_user_unread_counters(state, user_id).await;
    state.chat_hub.publish_user_live(
        user_id,
        UserLiveEvent::ToastNotice {
            kind: sev.to_owned(),
            title: title.to_owned(),
            href: href.to_owned(),
        },
    );
}

/// Graph-traversal batch fan-out to buyers and active subscribers when an author releases a new version.
pub async fn notify_module_release(
    state: AppState,
    module_id: Uuid,
    seller_id: Uuid,
    module_slug: String,
    module_title: String,
    release_id: Uuid,
    version: String,
) {
    let result: Result<(), sqlx::Error> = async {
        let mut tx = state.db.begin().await?;
        let recipients = queue_release(
            &state,
            &mut tx,
            module_id,
            seller_id,
            module_slug,
            module_title,
            release_id,
            version,
        )
        .await?;
        tx.commit().await?;
        announce_release(&state, recipients).await;
        Ok(())
    }
    .await;
    if let Err(e) = result {
        tracing::error!(%release_id,error=%e,"release notices failed");
    }
}
pub(crate) async fn queue_release(
    state: &AppState,
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,

    module_id: Uuid,
    seller_id: Uuid,
    module_slug: String,
    module_title: String,
    release_id: Uuid,
    version: String,
) -> Result<(Vec<Uuid>, String, String), sqlx::Error> {
    let recipients: Vec<(Uuid, bool)> = sqlx::query_as(
        "WITH licensed_users AS (
             SELECT o.buyer_id AS user_id
             FROM order_items oi
             JOIN orders o ON o.id = oi.order_id
             WHERE oi.module_id = $1 AND o.status = 'paid'
             UNION
             SELECT ms.buyer_id AS user_id
             FROM module_subscriptions ms
             WHERE ms.module_id = $1 AND ms.status IN ('trialing', 'active', 'past_due')
             UNION SELECT user_id FROM oss_follow WHERE module_id=$1
         )
         SELECT lu.user_id, COALESCE(pref.notify_module_updates, TRUE)
         FROM licensed_users lu
         LEFT JOIN user_notification_prefs pref ON pref.user_id = lu.user_id
         WHERE lu.user_id <> $2",
    )
    .bind(module_id)
    .bind(seller_id)
    .fetch_all(&mut **tx)
    .await?;

    if recipients.is_empty() {
        return Ok((vec![], String::new(), String::new()));
    }

    let title = format!("Обновление «{module_title}» · v{version}");
    let body = "Доступна новая версия модуля в вашем кабинете.";
    let href = format!("/module/{module_slug}#releases");
    let dedupe = format!("release:{release_id}");
    let tag = format!("module-release-{module_id}");

    let mut n_ids = Vec::with_capacity(recipients.len());
    let mut n_uids = Vec::with_capacity(recipients.len());
    let mut push_uid_set = HashSet::new();

    for (uid, wants_push) in &recipients {
        n_ids.push(Uuid::now_v7());
        n_uids.push(*uid);
        if *wants_push {
            push_uid_set.insert(*uid);
        }
    }

    let inserted_uids: Vec<Uuid> = sqlx::query_scalar(
        "INSERT INTO user_notifications
            (id, user_id, category, severity, title, body, href, dedupe_key)
         SELECT nid, uid, 'module_updates', 'info', $3, $4, $5, $6
         FROM UNNEST($1::uuid[], $2::uuid[]) AS t(nid, uid)
         ON CONFLICT (user_id, dedupe_key) WHERE dedupe_key IS NOT NULL DO NOTHING
         RETURNING user_id",
    )
    .bind(&n_ids)
    .bind(&n_uids)
    .bind(&title)
    .bind(body)
    .bind(&href)
    .bind(&dedupe)
    .fetch_all(&mut **tx)
    .await?;

    let target_push_uids: Vec<Uuid> = inserted_uids
        .iter()
        .copied()
        .filter(|uid| push_uid_set.contains(uid))
        .collect();

    let cfg = web_push::load_runtime_config(&state.db).await;
    if cfg.ready() && !target_push_uids.is_empty() {
        let _: i64 = sqlx::query_scalar(
            "WITH ins AS (
                 INSERT INTO web_push_outbox
                     (id, subscription_id, user_id, category, urgency, title, body, url, tag, is_broadcast)
                 SELECT uuidv7(), s.id, s.user_id, 'module_updates', 'normal', $2, $3, $4, $5, FALSE
                 FROM web_push_subscriptions s
                 WHERE s.user_id = ANY($1) AND s.revoked_at IS NULL
                 RETURNING 1
             )
             SELECT count(*)::bigint FROM ins",
        )
        .bind(&target_push_uids)
        .bind(&title)
        .bind(body)
        .bind(&href)
        .bind(&tag)
        .fetch_one(&mut **tx).await?;
    }
    Ok((inserted_uids, title, href))
}
pub(crate) async fn announce_release(
    state: &AppState,
    (inserted_uids, title, href): (Vec<Uuid>, String, String),
) {
    if inserted_uids.is_empty() {
        return;
    }
    web_push::wake_worker();

    for uid in inserted_uids {
        dm_bridge::push_user_unread_counters(state, uid).await;
        if state.chat_hub.is_user_live_online(uid) {
            state.chat_hub.publish_user_live(
                uid,
                crate::services::chat_hub::UserLiveEvent::ToastNotice {
                    kind: "info".to_owned(),
                    title: title.clone(),
                    href: href.clone(),
                },
            );
        }
    }
}

/// Broadcast a sitewide announcement into Inbox, Web Push, and/or Messenger channels.
pub async fn broadcast_announcement(
    state: &AppState,
    announcement_id: Uuid,
) -> anyhow::Result<(usize, usize)> {
    let row: Option<(String, String, String, String, String, String, bool, bool, bool, bool)> =
        sqlx::query_as(
            "SELECT title, body, cta_href, severity, audience,
                    channel_inbox::text, channel_inbox, channel_push, channel_messenger, respect_quiet_hours
             FROM site_announcements WHERE id = $1",
        )
        .bind(announcement_id)
        .fetch_optional(&state.db)
        .await?;

    let Some((
        title,
        body,
        cta_href,
        severity,
        audience,
        _ci_txt,
        ch_inbox,
        ch_push,
        ch_messenger,
        respect_quiet,
    )) = row
    else {
        return Ok((0, 0));
    };

    let href = if cta_href.is_empty() {
        "/"
    } else {
        cta_href.as_str()
    };
    let target_users: Vec<Uuid> = match audience.as_str() {
        "buyers" => sqlx::query_scalar(
            "SELECT DISTINCT o.buyer_id FROM orders o WHERE o.status = 'paid'",
        )
        .fetch_all(&state.db)
        .await
        .unwrap_or_default(),
        "sellers" => sqlx::query_scalar(
            "SELECT DISTINCT m.seller_id FROM modules m WHERE m.seller_id IS NOT NULL",
        )
        .fetch_all(&state.db)
        .await
        .unwrap_or_default(),
        "subscribers" => sqlx::query_scalar(
            "SELECT DISTINCT buyer_id FROM module_subscriptions WHERE status IN ('trialing', 'active', 'past_due')",
        )
        .fetch_all(&state.db)
        .await
        .unwrap_or_default(),
        _ => sqlx::query_scalar("SELECT id FROM users")
            .fetch_all(&state.db)
            .await
            .unwrap_or_default(),
    };

    let dedupe = format!("ann:{announcement_id}");
    let mut inbox_count = 0usize;
    let mut push_count = 0usize;

    if ch_inbox && !target_users.is_empty() {
        let inserted: Vec<Uuid> = sqlx::query_scalar(
            "INSERT INTO user_notifications
                (id, user_id, category, severity, title, body, href, dedupe_key, announcement_id)
             SELECT uuidv7(), uid, 'announcements', $2, $3, $4, $5, $6, $7
             FROM UNNEST($1::uuid[]) AS uid
             ON CONFLICT (user_id, dedupe_key) WHERE dedupe_key IS NOT NULL DO NOTHING
             RETURNING user_id",
        )
        .bind(&target_users)
        .bind(if severity == "critical" {
            "critical"
        } else if severity == "warning" {
            "warning"
        } else {
            "info"
        })
        .bind(&title)
        .bind(&body)
        .bind(href)
        .bind(&dedupe)
        .bind(announcement_id)
        .fetch_all(&state.db)
        .await
        .unwrap_or_default();
        inbox_count = inserted.len();
        state.cache.invalidate_user_counters_batch(&inserted).await;
    }

    let cfg = web_push::load_runtime_config(&state.db).await;
    if ch_push && cfg.ready() && !target_users.is_empty() {
        let urgency = if severity == "critical" || !respect_quiet {
            "high"
        } else {
            "normal"
        };
        let tag = format!("ann-{announcement_id}");
        let queued: i64 = sqlx::query_scalar(
            "WITH ins AS (
                 INSERT INTO web_push_outbox
                     (id, subscription_id, user_id, announcement_id, category, urgency,
                      title, body, url, tag, is_broadcast)
                 SELECT uuidv7(), s.id, s.user_id, $2, 'announcements', $3, $4, $5, $6, $7, $8
                 FROM web_push_subscriptions s
                 LEFT JOIN user_notification_prefs p ON p.user_id = s.user_id
                 WHERE s.user_id = ANY($1)
                   AND s.revoked_at IS NULL
                   AND COALESCE(p.notify_announcements, TRUE) = TRUE
                   AND NOT EXISTS (
                       SELECT 1 FROM web_push_outbox existing
                       WHERE existing.subscription_id = s.id AND existing.announcement_id = $2
                   )
                 RETURNING 1
             )
             SELECT count(*)::bigint FROM ins",
        )
        .bind(&target_users)
        .bind(announcement_id)
        .bind(urgency)
        .bind(&title)
        .bind(&body)
        .bind(href)
        .bind(&tag)
        .bind(respect_quiet)
        .fetch_one(&state.db)
        .await
        .unwrap_or(0);
        push_count = queued.max(0) as usize;
        if push_count > 0 {
            web_push::wake_worker();
        }
    }

    if ch_messenger && matches!(audience.as_str(), "all" | "sellers") {
        let clean_title: String = title.chars().take(180).collect();
        let clean_body: String = body.chars().take(1200).collect();
        let clean_href = if href.starts_with('/') && !href.starts_with("//") {
            href
        } else {
            "/account/notifications"
        };
        let dedupe_prefix = format!("ann:{announcement_id}:");
        let _ = sqlx::query(
            "WITH target_sellers AS (
                 SELECT DISTINCT m.seller_id
                 FROM modules m
                 WHERE m.seller_id IS NOT NULL
             )
             INSERT INTO author_notify_outbox
                (seller_id, provider, event_kind, dedupe_key, title, body, target_path, run_at)
             SELECT p.seller_id,
                    c.provider,
                    'moderation',
                    $1 || p.seller_id::text,
                    $2,
                    $3,
                    $4,
                    now()
             FROM target_sellers ts
             JOIN author_notification_prefs p ON p.seller_id = ts.seller_id AND p.notify_moderation = true
             JOIN author_notify_channels c ON c.enabled = true AND c.token_cipher IS NOT NULL
             WHERE (
                 (c.provider = 'telegram' AND p.telegram_enabled = true AND p.telegram_chat_id IS NOT NULL)
                 OR
                 (c.provider = 'max' AND p.max_enabled = true AND p.max_chat_id IS NOT NULL)
             )
             ON CONFLICT (seller_id, provider, dedupe_key) WHERE dedupe_key IS NOT NULL
             DO NOTHING",
        )
        .bind(&dedupe_prefix)
        .bind(&clean_title)
        .bind(&clean_body)
        .bind(clean_href)
        .execute(&state.db)
        .await;
    }

    let _ = sqlx::query(
        "UPDATE site_announcements
         SET inbox_dispatched_at = CASE WHEN $2 THEN now() ELSE inbox_dispatched_at END,
             push_dispatched_at = CASE WHEN $3 THEN now() ELSE push_dispatched_at END,
             updated_at = now()
         WHERE id = $1",
    )
    .bind(announcement_id)
    .bind(ch_inbox && inbox_count > 0)
    .bind(ch_push && push_count > 0)
    .execute(&state.db)
    .await;

    Ok((inbox_count, push_count))
}

/// Transactional enqueue for buyer & author In-App + Web Push notifications when an order is paid.
pub async fn enqueue_order_paid_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    order_id: Uuid,
) -> sqlx::Result<()> {
    let order_info: Option<(Uuid, String)> = sqlx::query_as(
        "SELECT o.buyer_id,
                coalesce(string_agg(DISTINCT m.title, ', ' ORDER BY m.title), 'Модуль')
         FROM orders o
         LEFT JOIN order_items oi ON oi.order_id = o.id
         LEFT JOIN modules m ON m.id = oi.module_id
         WHERE o.id = $1
         GROUP BY o.buyer_id",
    )
    .bind(order_id)
    .fetch_optional(&mut **tx)
    .await?;

    let Some((buyer_id, modules_list)) = order_info else {
        return Ok(());
    };

    let seller_rows: Vec<(Uuid, String, i64)> = sqlx::query_as(
        "SELECT oi.seller_id,
                string_agg(DISTINCT m.title, ', ' ORDER BY m.title),
                coalesce(sum(oi.seller_net_kopecks), 0)::bigint
         FROM order_items oi
         JOIN modules m ON m.id = oi.module_id
         WHERE oi.order_id = $1 AND oi.seller_id IS NOT NULL
         GROUP BY oi.seller_id",
    )
    .bind(order_id)
    .fetch_all(&mut **tx)
    .await?;

    let cfg_enabled: bool =
        sqlx::query_scalar("SELECT web_push_enabled FROM site_push_settings WHERE id = 1")
            .fetch_optional(&mut **tx)
            .await?
            .unwrap_or(false);

    // 1. Buyer notification
    let buyer_title = "Заказ оплачен";
    let buyer_body: String = format!("Доступ открыт: {modules_list}")
        .chars()
        .take(240)
        .collect();
    let buyer_href = format!("/account/orders/{order_id}");
    let buyer_dedupe = format!("order-paid-buyer:{order_id}");
    let inserted_buyer: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO user_notifications
            (id, user_id, category, severity, title, body, href, dedupe_key)
         VALUES ($1, $2, 'orders_billing', 'success', $3, $4, $5, $6)
         ON CONFLICT (user_id, dedupe_key) WHERE dedupe_key IS NOT NULL DO NOTHING
         RETURNING id",
    )
    .bind(Uuid::now_v7())
    .bind(buyer_id)
    .bind(buyer_title)
    .bind(&buyer_body)
    .bind(&buyer_href)
    .bind(&buyer_dedupe)
    .fetch_optional(&mut **tx)
    .await?;

    if inserted_buyer.is_some() && cfg_enabled {
        sqlx::query(
            "INSERT INTO web_push_outbox
                (id, subscription_id, user_id, category, urgency, title, body, url, tag, is_broadcast)
             SELECT uuidv7(), s.id, $1, 'orders_billing', 'high', $2, $3, $4, $5, FALSE
             FROM web_push_subscriptions s
             LEFT JOIN user_notification_prefs p ON p.user_id = s.user_id
             WHERE s.user_id = $1
               AND s.revoked_at IS NULL
               AND COALESCE(p.notify_orders_billing, TRUE)",
        )
        .bind(buyer_id)
        .bind(buyer_title)
        .bind(&buyer_body)
        .bind(&buyer_href)
        .bind(format!("order-{order_id}"))
        .execute(&mut **tx)
        .await?;
    }

    // 2. Seller notifications (batched via UNNEST)
    let mut s_uids = Vec::with_capacity(seller_rows.len());
    let mut s_bodies = Vec::with_capacity(seller_rows.len());
    let mut s_dedupes = Vec::with_capacity(seller_rows.len());
    for (seller_id, s_modules, net_kop) in seller_rows {
        if seller_id == buyer_id {
            continue;
        }
        let rub = format!("{}.{:02}", net_kop / 100, (net_kop % 100).abs());
        let s_body: String = format!("{s_modules} · начислено {rub} ₽")
            .chars()
            .take(240)
            .collect();
        let s_dedupe = format!("order-paid-seller:{order_id}:{seller_id}");
        s_uids.push(seller_id);
        s_bodies.push(s_body);
        s_dedupes.push(s_dedupe);
    }
    if !s_uids.is_empty() {
        let s_title = "Новая продажа модуля";
        let inserted_sellers: Vec<Uuid> = sqlx::query_scalar(
            "INSERT INTO user_notifications
                (id, user_id, category, severity, title, body, href, dedupe_key)
             SELECT uuidv7(), uid, 'sales', 'success', $4, s_body, '/seller/payouts', s_dedupe
             FROM UNNEST($1::uuid[], $2::text[], $3::text[]) AS t(uid, s_body, s_dedupe)
             ON CONFLICT (user_id, dedupe_key) WHERE dedupe_key IS NOT NULL DO NOTHING
             RETURNING user_id",
        )
        .bind(&s_uids)
        .bind(&s_bodies)
        .bind(&s_dedupes)
        .bind(s_title)
        .fetch_all(&mut **tx)
        .await?;

        if cfg_enabled && !inserted_sellers.is_empty() {
            sqlx::query(
                "INSERT INTO web_push_outbox
                    (id, subscription_id, user_id, category, urgency, title, body, url, tag, is_broadcast)
                 SELECT uuidv7(), s.id, t.uid, 'sales', 'high', $4, t.s_body, '/seller/payouts', $5, FALSE
                 FROM UNNEST($1::uuid[], $2::text[]) AS t(uid, s_body)
                 JOIN web_push_subscriptions s ON s.user_id = t.uid AND s.revoked_at IS NULL
                 LEFT JOIN user_notification_prefs p ON p.user_id = t.uid
                 WHERE t.uid = ANY($3)
                   AND COALESCE(p.notify_sales, TRUE)",
            )
            .bind(&s_uids)
            .bind(&s_bodies)
            .bind(&inserted_sellers)
            .bind(s_title)
            .bind(format!("sale-{order_id}"))
            .execute(&mut **tx)
            .await?;
        }
    }

    Ok(())
}

/// Transactional enqueue for subscription renewal / decline / dunning Inbox + Web Push.
pub async fn enqueue_subscription_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    user_id: Uuid,
    severity: &str,
    title: &str,
    body: &str,
    href: &str,
    dedupe_key: &str,
) -> sqlx::Result<()> {
    let sev = match severity {
        "success" | "warning" | "critical" => severity,
        _ => "info",
    };
    let inserted: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO user_notifications
            (id, user_id, category, severity, title, body, href, dedupe_key)
         VALUES ($1, $2, 'orders_billing', $3, $4, $5, $6, $7)
         ON CONFLICT (user_id, dedupe_key) WHERE dedupe_key IS NOT NULL DO NOTHING
         RETURNING id",
    )
    .bind(Uuid::now_v7())
    .bind(user_id)
    .bind(sev)
    .bind(title)
    .bind(body)
    .bind(href)
    .bind(dedupe_key)
    .fetch_optional(&mut **tx)
    .await?;

    if inserted.is_none() {
        return Ok(());
    }

    // The insert trigger enforces site, role and recipient preferences.
    let reminder = ["upcoming:", "failed:", "dunning:"]
        .iter()
        .any(|prefix| dedupe_key.starts_with(prefix))
        .then_some(dedupe_key);
    sqlx::query(
        "INSERT INTO web_push_outbox
            (id, subscription_id, user_id, category, urgency, title, body, url, tag, is_broadcast, reminder_key)
         SELECT uuidv7(), s.id, $1, 'orders_billing', 'high', $2, $3, $4,
                'sub-'||left(encode(sha256(convert_to($6,'UTF8')),'hex'),24), FALSE, $5
         FROM web_push_subscriptions s WHERE s.user_id=$1 AND s.revoked_at IS NULL",
    )
    .bind(user_id)
    .bind(title)
    .bind(body)
    .bind(href)
    .bind(reminder)
    .bind(dedupe_key)
    .execute(&mut **tx)
    .await?;

    Ok(())
}
