//! AI Editorial Nominations & Article Draft Generator with Fact-Grounding and MAX Admin Approval.
//!
//! Collects verified sales/rating/release/forum facts in parallel (`tokio::try_join!`) from
//! PostgreSQL 19 materialized views, drafts a structured Markdown article strictly as `draft`,
//! fact-checks every mentioned `/module/<slug>` against DB, and dispatches an interactive MAX card
//! with Approve / Publish+Channels / Schedule / Edit via MAX Reply / Regenerate / Delete buttons.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::postgres::PgListener;
use std::time::Duration;
use uuid::Uuid;

use crate::{
    services::{
        ai_provider::{self, Provider},
        author_notifications::open_token,
        chat_hub::EditorialEvent,
        messenger_buttons::{ButtonMatrix, InlineButton, issue_action_token, send_interactive_message},
    },
    state::AppState,
};

#[derive(Clone, Debug, Serialize, Deserialize, sqlx::FromRow)]
pub struct NominationFactRow {
    pub module_id: Uuid,
    pub slug: String,
    pub title: String,
    pub author_name: String,
    pub price_kopecks: i64,
    pub rating_avg: f64,
    pub reviews_count: i32,
    pub units_30d: i64,
    pub growth_delta: i64,
    pub current_version: String,
}

pub fn nomination_label(kind: &str) -> &'static str {
    match kind {
        "top_sales_weekly" => "Топ-5 самых продаваемых модулей недели",
        "top_sales_monthly" => "Топ-5 бестселлеров месяца",
        "breakthrough_nomination" => "Номинация «Прорыв месяца»",
        "fresh_releases" => "Дайджест свежих релизов и обновлений OpenCart",
        "best_author_month" => "Номинация «Лучший автор месяца»",
        "forum_hot_topic" => "Разбор горячей темы недели с Форума",
        _ => "Подборка редакции Мир OpenCart",
    }
}

/// Validates that every `/module/<slug>` referenced by AI exists in the verified SQL fact snapshot.
pub fn fact_check_draft(content_md: &str, allowed_slugs: &[String]) -> (bool, Vec<String>) {
    let mut warnings = Vec::new();
    let mut cursor = content_md;
    while let Some(pos) = cursor.find("/module/") {
        let rest = &cursor[pos + 8..];
        let slug: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .collect();
        if !slug.is_empty() && !allowed_slugs.iter().any(|s| s == &slug) {
            warnings.push(format!("Ссылка на неподтверждённый модуль: /module/{slug}"));
        }
        cursor = rest;
    }
    (warnings.is_empty(), warnings)
}

/// Generates a new fact-grounded AI editorial draft and notifies all MAX-linked admins with inline buttons.
pub async fn generate_nomination_draft(
    state: &AppState,
    nomination_kind: &str,
    period_key: &str,
) -> anyhow::Result<Uuid> {
    // Refresh materialized view non-blocking if possible, then gather facts in parallel.
    let _ = sqlx::query("REFRESH MATERIALIZED VIEW CONCURRENTLY mv_editorial_module_nominations")
        .execute(&state.db)
        .await;

    let top_fut = sqlx::query_as::<_, NominationFactRow>(
        "SELECT module_id, slug, title, author_name, price_kopecks, rating_avg, reviews_count,
                units_30d, growth_delta, current_version
         FROM mv_editorial_module_nominations
         ORDER BY CASE WHEN $1 = 'breakthrough_nomination' THEN breakthrough_percentile ELSE 0 END DESC,
                  units_30d DESC, rating_avg DESC
         LIMIT 5",
    )
    .bind(nomination_kind)
    .fetch_all(&state.db);

    let tone_fut = sqlx::query_scalar::<_, String>(
        "SELECT tone_instruction FROM editorial_ai_settings WHERE singleton = TRUE",
    )
    .fetch_optional(&state.db);

    let (facts, tone_opt) = tokio::try_join!(top_fut, tone_fut)?;
    let tone = tone_opt.unwrap_or_else(|| "Экспертный, живой, без воды.".to_owned());

    let fact_json = json!({
        "nomination_kind": nomination_kind,
        "period_key": period_key,
        "modules": facts,
    });
    let allowed_slugs: Vec<String> = facts.iter().map(|f| f.slug.clone()).collect();
    let mentioned_ids: Vec<Uuid> = facts.iter().map(|f| f.module_id).collect();

    let (title, excerpt, content_md) = build_draft_with_ai_or_template(
        state,
        nomination_kind,
        period_key,
        &facts,
        &tone,
        "",
    )
    .await;

    let (fact_ok, warnings) = fact_check_draft(&content_md, &allowed_slugs);
    let slug = format!(
        "{}-{}",
        nomination_kind.replace('_', "-"),
        period_key.to_lowercase().replace(|c: char| !c.is_ascii_alphanumeric(), "-")
    );

    let draft_id: Uuid = sqlx::query_scalar(
        "INSERT INTO editorial_ai_drafts
            (nomination_kind, period_key, status, draft_version, title, slug, excerpt, content_md,
             fact_snapshot, fact_check_passed, fact_check_warnings, mentioned_module_ids)
         VALUES ($1, $2, 'draft', 1, $3, $4, $5, $6, $7, $8, $9, $10)
         ON CONFLICT (nomination_kind, period_key) DO UPDATE SET
            status = 'draft',
            draft_version = editorial_ai_drafts.draft_version + 1,
            title = EXCLUDED.title,
            excerpt = EXCLUDED.excerpt,
            content_md = EXCLUDED.content_md,
            fact_snapshot = EXCLUDED.fact_snapshot,
            fact_check_passed = EXCLUDED.fact_check_passed,
            fact_check_warnings = EXCLUDED.fact_check_warnings,
            mentioned_module_ids = EXCLUDED.mentioned_module_ids,
            updated_at = now()
         RETURNING id",
    )
    .bind(nomination_kind)
    .bind(period_key)
    .bind(&title)
    .bind(&slug)
    .bind(&excerpt)
    .bind(&content_md)
    .bind(&fact_json)
    .bind(fact_ok)
    .bind(&warnings)
    .bind(&mentioned_ids)
    .fetch_one(&state.db)
    .await?;

    let _ = sqlx::query(
        "INSERT INTO editorial_draft_revisions (draft_id, version, instruction, title, content_md, origin)
         VALUES ($1, 1, '', $2, $3, 'ai_initial')",
    )
    .bind(draft_id)
    .bind(&title)
    .bind(&content_md)
    .execute(&state.db)
    .await;

    state.cache.bump_editorial();
    state.chat_hub.publish_editorial_admin(EditorialEvent::DraftChanged {
        draft_id: draft_id.to_string(),
        nomination_kind: nomination_kind.to_owned(),
        title: title.clone(),
        status: "draft".into(),
        version: 1,
        decided_via: String::new(),
    });

    let _ = dispatch_max_admin_card(state, draft_id).await;
    Ok(draft_id)
}

async fn build_draft_with_ai_or_template(
    state: &AppState,
    nomination_kind: &str,
    period_key: &str,
    facts: &[NominationFactRow],
    tone: &str,
    edit_instruction: &str,
) -> (String, String, String) {
    let default_title = format!("{} ({})", nomination_label(nomination_kind), period_key);
    let mut fallback_md = format!("## {default_title}\n\nРедакция Мир OpenCart собрала рейтинг по реальным продажам и отзывам площадки.\n\n");
    for (idx, m) in facts.iter().enumerate() {
        let rub = m.price_kopecks / 100;
        fallback_md.push_str(&format!(
            "{}. **[{}](/module/{})** (автор: {}, v{}) — {} ₽, рейтинг ★ {:.2} ({} отз.), продаж за 30д: {}.\n",
            idx + 1,
            m.title,
            m.slug,
            m.author_name,
            m.current_version,
            rub,
            m.rating_avg,
            m.reviews_count,
            m.units_30d
        ));
    }
    let fallback_excerpt = format!(
        "Свежий выпуск «{}»: {} проверенных модулей OpenCart с реальными метриками продаж и рейтинга.",
        nomination_label(nomination_kind),
        facts.len()
    );

    if let Ok(Some(_)) = ai_provider::stored(state).await
        && let Ok(provider) = Provider::load(state).await
        && let Ok(settings) = ai_provider::settings(state).await
        && ai_provider::reserve(state, &settings, None, 2400).await.unwrap_or(false)
    {
        let system = format!(
            "Ты — редактор маркетплейса Мир OpenCart. Стиль: {tone} \
             Используй ТОЛЬКО переданные JSON-факты. Не выдумывай цены, версии и slug. \
             Верни JSON с полями title, excerpt, content_md."
        );
        let user_prompt = json!({
            "nomination": nomination_label(nomination_kind),
            "period": period_key,
            "edit_instruction": edit_instruction,
            "facts": facts,
        })
        .to_string();
        if let Ok(raw) = provider.complete(&format!("editorial:{nomination_kind}:{period_key}:{}",crate::services::signature_crypto::sha256(user_prompt.as_bytes())), &system, &user_prompt).await
            && let Ok(parsed) = serde_json::from_str::<Value>(&raw)
            && let (Some(t), Some(e), Some(c)) = (
                parsed["title"].as_str(),
                parsed["excerpt"].as_str(),
                parsed["content_md"].as_str(),
            )
        {
            return (t.trim().to_owned(), e.trim().to_owned(), c.trim().to_owned());
        }
    }

    (default_title, fallback_excerpt, fallback_md)
}

/// Sends an interactive MAX review card to every linked admin with buttons to Publish,
/// Publish+Autopost, Schedule, Edit via MAX Reply, Regenerate, Open in Admin, or Delete (2-step).
pub async fn dispatch_max_admin_card(state: &AppState, draft_id: Uuid) -> anyhow::Result<usize> {
    let channel: Option<(bool, Option<Vec<u8>>)> = sqlx::query_as(
        "SELECT enabled, token_cipher FROM author_notify_channels WHERE provider = 'max'",
    )
    .fetch_optional(&state.db)
    .await?;
    let Some((true, Some(sealed))) = channel else {
        return Ok(0);
    };
    let token = open_token("max", &sealed)?;

    let draft: (String, String, i32, String, String, bool, Vec<String>) = sqlx::query_as(
        "SELECT nomination_kind, period_key, draft_version, title, excerpt, fact_check_passed, fact_check_warnings
         FROM editorial_ai_drafts WHERE id = $1",
    )
    .bind(draft_id)
    .fetch_one(&state.db)
    .await?;

    let admins: Vec<(Option<Uuid>, i64)> = sqlx::query_as(
        "SELECT admin_id, chat_id FROM user_messenger_bindings
         WHERE provider = 'max' AND role_scope = 'admin' AND enabled = TRUE",
    )
    .fetch_all(&state.db)
    .await?;

    let (kind, period, version, title, excerpt, fact_ok, warnings) = draft;
    let fact_badge = if fact_ok {
        "✅ Факт-чек БД пройден"
    } else {
        "⚠️ Есть замечания факт-чека"
    };
    let warn_text = if warnings.is_empty() {
        String::new()
    } else {
        format!("\n{}", warnings.join("\n"))
    };
    let card_text = format!(
        "📰 ИИ-черновик статьи на согласование (v{version})\nНоминация: {} ({period})\n\n«{title}»\n\n{excerpt}\n\n{fact_badge}{warn_text}",
        nomination_label(&kind)
    );
    let admin_edit_url = state
        .config
        .primary_origin
        .join(&format!("/admin/editorial?draft={draft_id}"))
        .map(|u| u.to_string())
        .unwrap_or_else(|_| format!("/admin/editorial?draft={draft_id}"));

    let mut sent = 0usize;
    for (admin_id, chat_id) in admins {
        let tok_pub = issue_action_token(
            state, "max", "admin", None, admin_id, chat_id,
            "editorial_publish", draft_id, version, false, json!({}),
        )
        .await?;
        let tok_pub_all = issue_action_token(
            state, "max", "admin", None, admin_id, chat_id,
            "editorial_publish_autopost", draft_id, version, false, json!({}),
        )
        .await?;
        let tok_sched = issue_action_token(
            state, "max", "admin", None, admin_id, chat_id,
            "editorial_schedule", draft_id, version, false, json!({}),
        )
        .await?;
        let tok_edit_reply = issue_action_token(
            state, "max", "admin", None, admin_id, chat_id,
            "editorial_edit_prompt", draft_id, version, false, json!({}),
        )
        .await?;
        let tok_regen = issue_action_token(
            state, "max", "admin", None, admin_id, chat_id,
            "editorial_regenerate", draft_id, version, false, json!({}),
        )
        .await?;
        let tok_del = issue_action_token(
            state, "max", "admin", None, admin_id, chat_id,
            "editorial_delete", draft_id, version, true, json!({}),
        )
        .await?;

        let buttons: ButtonMatrix = vec![
            vec![
                InlineButton::Callback {
                    text: "✅ Опубликовать".into(),
                    payload: tok_pub,
                    intent: "positive",
                },
                InlineButton::Callback {
                    text: "🚀 В сайт + каналы".into(),
                    payload: tok_pub_all,
                    intent: "positive",
                },
            ],
            vec![
                InlineButton::Callback {
                    text: "⏰ Запланировать".into(),
                    payload: tok_sched,
                    intent: "default",
                },
                InlineButton::Callback {
                    text: "💬 Правка в MAX".into(),
                    payload: tok_edit_reply,
                    intent: "default",
                },
            ],
            vec![
                InlineButton::Link {
                    text: "✏️ Редактор в админке".into(),
                    url: admin_edit_url.clone(),
                },
                InlineButton::Callback {
                    text: "🔄 Перегенерировать".into(),
                    payload: tok_regen,
                    intent: "default",
                },
                InlineButton::Callback {
                    text: "🗑 Удалить".into(),
                    payload: tok_del,
                    intent: "negative",
                },
            ],
        ];

        if let Ok(crate::services::author_notifications::DeliveryOutcome::Sent { external_message_id }) =
            send_interactive_message(state, "max", &token, chat_id, &card_text, &buttons).await
        {
            let _ = sqlx::query(
                "UPDATE editorial_ai_drafts SET max_chat_id = $2, max_message_id = $3 WHERE id = $1",
            )
            .bind(draft_id)
            .bind(chat_id)
            .bind(external_message_id)
            .execute(&state.db)
            .await;
            sent += 1;
        }
    }
    Ok(sent)
}

/// Approves a draft with optimistic version check, inserts into `news_posts`, and optionally queues Autopublish.
pub async fn approve_and_publish(
    state: &AppState,
    draft_id: Uuid,
    expected_version: i32,
    admin_id: Option<Uuid>,
    trigger_autopublish: bool,
    via: &str,
) -> anyhow::Result<String> {
    let graph = if trigger_autopublish {
        Some(crate::services::autopublish::load_graph_cached(state).await?)
    } else { None };
    let mut tx = state.db.begin().await?;
    let row: Option<(String, String, String, String, String, i32)> = sqlx::query_as(
        "SELECT nomination_kind, title, slug, excerpt, content_md, draft_version
         FROM editorial_ai_drafts
         WHERE id = $1 AND status IN ('draft', 'scheduled')
         FOR UPDATE",
    )
    .bind(draft_id)
    .fetch_optional(&mut *tx)
    .await?;

    let Some((kind, title, slug, excerpt, content_md, version)) = row else {
        anyhow::bail!("Черновик уже опубликован или удалён");
    };
    if expected_version > 0 && version != expected_version {
        anyhow::bail!("Черновик обновился до версии v{version}, используйте свежую карточку");
    }

    let html = crate::routes::media::clean_editor_html(&crate::routes::news::markdown(&content_md));
    let news_id: Uuid = sqlx::query_scalar(
        "INSERT INTO site_news (slug, title, excerpt, content_md, published_at, publish_tg, publish_max, publish_dzen_rss,content_html,author_id)
         SELECT $1,$2,$3,$4,now(),$5,$5,$5,$6,coalesce($7,decided_by_admin_id)
         FROM editorial_ai_drafts WHERE id=$8 AND fact_check_passed
         RETURNING id",
    )
    .bind(&slug).bind(&title).bind(&excerpt).bind(&content_md)
    .bind(trigger_autopublish).bind(html).bind(admin_id).bind(draft_id)
    .fetch_one(&mut *tx)
    .await?;

    sqlx::query(
        "UPDATE editorial_ai_drafts
         SET status = 'published',
             news_post_id = $2,
             autopublish_requested = $3,
             decided_by_admin_id = $4,
             decided_via = $5,
             decided_at = now(),
             updated_at = now()
         WHERE id = $1",
    )
    .bind(draft_id)
    .bind(news_id)
    .bind(trigger_autopublish)
    .bind(admin_id)
    .bind(via)
    .execute(&mut *tx)
    .await?;

    let events = if let Some(graph) = graph {
        crate::services::autopublish::enqueue_event(state, &mut tx, &graph, crate::services::autopublish::EnqueueInput {
            source_kind:"news",source_id:news_id,category_slug:String::new(),title:title.clone(),excerpt,
            canonical_url:format!("{}/news/{slug}", state.config.primary_origin.as_str().trim_end_matches('/')),
            cover_url:Default::default(),tags:Vec::new(),allow_telegram:true,allow_max:true,allow_vk:false,dedupe_suffix:String::new()
        }).await?
    } else { Vec::new() };
    tx.commit().await?;
    state.cache.bump_content();
    for event in events {
        state.chat_hub.publish_autopublish(event);
    }
    state.cache.bump_editorial();
    state.chat_hub.publish_editorial_admin(EditorialEvent::DraftChanged {
        draft_id: draft_id.to_string(),
        nomination_kind: kind,
        title: title.clone(),
        status: "published".into(),
        version,
        decided_via: via.to_owned(),
    });
    Ok(title)
}

pub async fn schedule_next_window(
    state: &AppState,
    draft_id: Uuid,
    expected_version: i32,
    admin_id: Option<Uuid>,
) -> anyhow::Result<String> {
    let label: Option<String> = sqlx::query_scalar(
        "UPDATE editorial_ai_drafts
         SET status = 'scheduled',
             scheduled_publish_at = (date_trunc('day', now() AT TIME ZONE 'Europe/Moscow' + interval '1 day')
                                    + interval '10 hours') AT TIME ZONE 'Europe/Moscow',
             autopublish_requested = TRUE,
             decided_by_admin_id = $3,
             decided_via = 'max_button',
             updated_at = now()
         WHERE id = $1 AND status = 'draft' AND ($2 = 0 OR draft_version = $2)
         RETURNING to_char(scheduled_publish_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI')",
    )
    .bind(draft_id)
    .bind(expected_version)
    .bind(admin_id)
    .fetch_optional(&state.db)
    .await?;

    let Some(when) = label else {
        anyhow::bail!("Черновик уже изменён или опубликован");
    };
    state.cache.bump_editorial();
    Ok(when)
}

pub async fn regenerate_draft(
    state: &AppState,
    draft_id: Uuid,
    instruction: &str,
    origin: &str,
) -> anyhow::Result<String> {
    let row: Option<(String, String, Value, i32)> = sqlx::query_as(
        "SELECT nomination_kind, period_key, fact_snapshot, draft_version
         FROM editorial_ai_drafts WHERE id = $1 AND status IN ('draft', 'scheduled')",
    )
    .bind(draft_id)
    .fetch_optional(&state.db)
    .await?;
    let Some((kind, period, fact_snapshot, old_version)) = row else {
        anyhow::bail!("Черновик не найден");
    };
    let facts: Vec<NominationFactRow> = fact_snapshot
        .get("modules")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();
    let allowed_slugs: Vec<String> = facts.iter().map(|f| f.slug.clone()).collect();
    let (title, excerpt, content_md) = build_draft_with_ai_or_template(
        state,
        &kind,
        &period,
        &facts,
        "Экспертный, живой, без воды.",
        instruction,
    )
    .await;
    let (fact_ok, warnings) = fact_check_draft(&content_md, &allowed_slugs);
    let next_version = old_version + 1;

    sqlx::query(
        "UPDATE editorial_ai_drafts
         SET draft_version = $2, title = $3, excerpt = $4, content_md = $5,
             fact_check_passed = $6, fact_check_warnings = $7, updated_at = now()
         WHERE id = $1",
    )
    .bind(draft_id)
    .bind(next_version)
    .bind(&title)
    .bind(&excerpt)
    .bind(&content_md)
    .bind(fact_ok)
    .bind(&warnings)
    .execute(&state.db)
    .await?;

    let _ = sqlx::query(
        "INSERT INTO editorial_draft_revisions (draft_id, version, instruction, title, content_md, origin)
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(draft_id)
    .bind(next_version)
    .bind(instruction)
    .bind(&title)
    .bind(&content_md)
    .bind(origin)
    .execute(&state.db)
    .await;

    state.cache.bump_editorial();
    let _ = dispatch_max_admin_card(state, draft_id).await;
    Ok(title)
}

pub async fn delete_draft(
    state: &AppState,
    draft_id: Uuid,
    admin_id: Option<Uuid>,
    via: &str,
) -> anyhow::Result<()> {
    sqlx::query(
        "UPDATE editorial_ai_drafts
         SET status = 'deleted', decided_by_admin_id = $2, decided_via = $3, decided_at = now(), updated_at = now()
         WHERE id = $1",
    )
    .bind(draft_id)
    .bind(admin_id)
    .bind(via)
    .execute(&state.db)
    .await?;
    state.cache.bump_editorial();
    state.chat_hub.publish_editorial_admin(EditorialEvent::DraftChanged {
        draft_id: draft_id.to_string(),
        nomination_kind: String::new(),
        title: String::new(),
        status: "deleted".into(),
        version: 0,
        decided_via: via.to_owned(),
    });
    Ok(())
}

/// Background worker using PG 19 `LISTEN editorial_drafts` + scheduled publication flush.
pub async fn worker(state: AppState) {
    let mut listener = PgListener::connect(&state.config.database_url).await.ok();
    if let Some(ref mut l) = listener {
        let _ = l.listen("editorial_drafts").await;
    }

    loop {
        let slot = state.priority.admit().await;
        // Publish any scheduled drafts whose window has arrived
        let due: Vec<(Uuid, i32, bool)> = sqlx::query_as(
            "SELECT id, draft_version, autopublish_requested
             FROM editorial_ai_drafts
             WHERE status = 'scheduled' AND scheduled_publish_at <= now()
             ORDER BY scheduled_publish_at ASC LIMIT 5",
        )
        .fetch_all(&state.db)
        .await
        .unwrap_or_default();

        for (id, ver, autopost) in due {
            let _ = approve_and_publish(&state, id, ver, None, autopost, "max_button").await;
        }

        drop(slot);
        if let Some(ref mut l) = listener {
            let _ = tokio::time::timeout(Duration::from_secs(30), l.recv()).await;
        } else {
            tokio::time::sleep(Duration::from_secs(30)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fact_check_flags_unverified_module_links() {
        let allowed = vec!["turbo-cache".to_owned(), "strizh-pay".to_owned()];
        let (ok, warns) = fact_check_draft("Топ: [A](/module/turbo-cache) и [B](/module/strizh-pay).", &allowed);
        assert!(ok && warns.is_empty());

        let (ok2, warns2) = fact_check_draft("Фейк: [X](/module/hallucinated-mod).", &allowed);
        assert!(!ok2);
        assert_eq!(warns2.len(), 1);
    }
}
