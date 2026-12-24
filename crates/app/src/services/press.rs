use super::autopublish;
use crate::{error::AppError, state::AppState};
use sqlx::{Postgres, Transaction};
use std::time::Duration;
use uuid::Uuid;

pub async fn announce(
    state: &AppState,
    tx: &mut Transaction<'_, Postgres>,
    kind: &'static str,
    id: Uuid,
    slug: &str,
    title: &str,
    excerpt: &str,
    cover: &str,
) -> Result<(), AppError> {
    let graph = autopublish::load_graph_cached(state).await?;
    let section = if kind == "blog" { "blog" } else { "news" };
    autopublish::enqueue_event(
        state,
        tx,
        &graph,
        autopublish::EnqueueInput {
            source_kind: kind,
            source_id: id,
            title: title.into(),
            excerpt: excerpt.into(),
            category_slug: String::new(),
            canonical_url: format!(
                "{}/{section}/{slug}",
                state.config.primary_origin.as_str().trim_end_matches('/')
            ),
            cover_url: cover.into(),
            tags: vec![],
            allow_telegram: true,
            allow_max: true,
            allow_vk: true,
            dedupe_suffix: String::new(),
        },
    )
    .await?;
    Ok(())
}

async fn event(state: &AppState) -> Result<(), AppError> {
    let mut tx = state.db.begin().await?;
    let row=sqlx::query_as::<_,(Uuid,String,String,String,String,String,String,Uuid,String)>(
 "SELECT e.id,e.kind,e.version,m.slug,m.title,m.short_summary,
 CASE WHEN m.status<>'published' OR m.is_demo OR e.version<>coalesce(m.current_version,'') THEN 'off'
 WHEN e.kind='module_new' THEN s.launches ELSE s.releases END,coalesce(n.owner_id,(SELECT id FROM users WHERE username='alfa_it')),coalesce(m.cover_url,'')
 FROM press_events e JOIN modules m ON m.id=e.module_id CROSS JOIN press_settings s CROSS JOIN newsroom n
 JOIN users u ON coalesce(n.owner_id,(SELECT id FROM users WHERE username='alfa_it'))=u.id AND u.role_code='superadmin' AND NOT u.is_anonymized
 WHERE NOT e.handled ORDER BY e.created_at LIMIT 1 FOR UPDATE OF e SKIP LOCKED").fetch_optional(&mut *tx).await?;
    let Some((id, k, v, product, name, summary, mode, owner, cover)) = row else {
        return Ok(());
    };
    let mut news: Option<Uuid> = None;
    if mode != "off" {
        let live = mode == "publish"
            && !name.contains(['@', '/', '[', ']'])
            && !summary.contains(['@', '/', '[', ']']);
        let kind = if k == "module_new" {
            "module_new"
        } else {
            "module_release"
        };
        let title = if kind == "module_new" {
            format!("В каталоге появился модуль «{name}»")
        } else {
            format!("Обновление «{name}» до версии {v}")
        }
        .chars()
        .take(160)
        .collect::<String>();
        let excerpt = if summary.trim().is_empty() {
            title.clone()
        } else {
            summary.chars().take(350).collect()
        };
        let slug = format!("module-{}", id.simple());
        let clean = |raw: &str| {
            raw.chars()
                .map(|c| {
                    if c.is_control() || "<>[]()*_#\\`!|".contains(c) {
                        ' '
                    } else {
                        c
                    }
                })
                .collect::<String>()
        };
        let text = format!(
            "{}. {}\n\n[Описание и совместимость](/module/{product})",
            clean(&title),
            clean(&excerpt)
        );
        let html = crate::routes::media::clean_editor_html(&crate::routes::news::markdown(&text));
        let nid=sqlx::query_scalar("INSERT INTO site_news(author_id,slug,title,excerpt,content_md,content_html,published_at,publish_vk,publish_tg,publish_max,publish_dzen_rss)
 VALUES($1,$2,$3,$4,$5,$6,CASE WHEN $7 THEN now() END,$7,$7,$7,false) RETURNING id")
 .bind(owner).bind(&slug).bind(&title).bind(&excerpt).bind(&text).bind(html).bind(live).fetch_one(&mut *tx).await?;
        news = Some(nid);
        if live {
            announce(state, &mut tx, kind, nid, &slug, &title, &excerpt, &cover).await?;
        }
    }
    sqlx::query("UPDATE press_events SET handled=true,news_id=$2 WHERE id=$1")
        .bind(id)
        .bind(news)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    state.cache.bump_content();
    Ok(())
}
async fn refresh(state: &AppState) -> anyhow::Result<()> {
    let mut tx = state.db.begin().await?;
    if !sqlx::query_scalar::<_, bool>("SELECT pg_try_advisory_xact_lock(190014910)")
        .fetch_one(&mut *tx)
        .await?
    {
        return Ok(());
    }
    sqlx::query("SET LOCAL statement_timeout='5s'")
        .execute(&mut *tx)
        .await?;
    let (links, inspect, plans, refresh) = sqlx::query_as::<_, (bool, bool, bool, bool)>(
        "SELECT links,inspections,plans,refresh FROM press_settings",
    )
    .fetch_one(&mut *tx)
    .await?;
    if inspect {
        sqlx::query("INSERT INTO promotion_jobs(provider,action,target,params)
 SELECT 'google','inspect',url,jsonb_build_object('generation',c.generation)
 FROM blog_posts p CROSS JOIN promotion_connections c CROSS JOIN LATERAL (SELECT $1::text||'/blog/'||p.slug url) u
 LEFT JOIN promotion_snapshots s ON s.provider='google' AND s.report='inspection' AND s.resource=url
 WHERE c.provider='google' AND c.status='Подключено' AND p.is_published AND p.published_at<=now()-interval '2 hours'
 AND (s.fetched_at IS NULL OR s.fetched_at<p.updated_at OR s.fetched_at<now()-CASE WHEN s.data#>>'{inspectionResult,indexStatusResult,verdict}'='PASS' THEN interval '30 days' ELSE interval '3 days' END)
 AND NOT EXISTS(SELECT FROM promotion_jobs j WHERE j.provider='google' AND j.action='inspect' AND j.target=url AND j.enqueued_at>now()-interval '24 hours')
 ORDER BY s.fetched_at NULLS FIRST,p.published_at DESC LIMIT 5 ON CONFLICT DO NOTHING").bind(state.config.primary_origin.as_str().trim_end_matches('/')).execute(&mut *tx).await?;
    }
    sqlx::query("DELETE FROM press_visits WHERE clicked_at<now()-interval '38 days'")
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "CREATE TEMP TABLE candidate_edges(LIKE press_links INCLUDING INDEXES) ON COMMIT DROP",
    )
    .execute(&mut *tx)
    .await?;
    if links {
        sqlx::query(concat!(
            "INSERT INTO candidate_edges ",
            include_str!("press_links.sql")
        ))
        .execute(&mut *tx)
        .await?;
        if sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM pg_extension WHERE extname='vector')",
        )
        .fetch_one(&mut *tx)
        .await?
        {
            sqlx::query("WITH docs AS MATERIALIZED(SELECT s.id,v.model,v.embedding FROM editorial_sources s JOIN editorial_vectors v ON v.object_id=s.id AND v.fingerprint=md5(s.body))
 INSERT INTO candidate_edges SELECT a.id,'article',q.id,q.sim*10 FROM docs a CROSS JOIN LATERAL(
 SELECT b.id,1-(a.embedding::vector <=> b.embedding::vector) sim FROM docs b WHERE a.model=b.model AND a.id<>b.id AND cardinality(a.embedding)=cardinality(b.embedding)
 ORDER BY sim DESC,b.id LIMIT 3) q WHERE q.sim>=0.55 ON CONFLICT(post_id,kind,target) DO UPDATE SET score=excluded.score").execute(&mut *tx).await?;
        }
    }
    let deleted=sqlx::query("DELETE FROM press_links x WHERE NOT EXISTS(SELECT FROM candidate_edges y WHERE (x.post_id,x.kind,x.target)=(y.post_id,y.kind,y.target))").execute(&mut *tx).await?;
    let added=sqlx::query("INSERT INTO press_links(post_id,kind,target,score) SELECT post_id,kind,target,score FROM candidate_edges ON CONFLICT(post_id,kind,target) DO UPDATE SET score=excluded.score WHERE press_links.score<>excluded.score").execute(&mut *tx).await?;
    tx.commit().await?;
    if deleted.rows_affected() + added.rows_affected() > 0 {
        state.cache.bump_content();
    }
    if (plans || refresh) && super::ai_provider::settings(state).await?.drafts {
        sqlx::query(include_str!("press_plan.sql"))
            .execute(&state.db)
            .await?;
    }
    Ok(())
}
pub async fn worker(state: AppState) {
    let mut cycle = 0;
    loop {
        let slot = state.priority.admit().await;
        if let Err(e) = event(&state).await {
            tracing::warn!(?e, "press event");
        }
        if cycle == 0
            && let Err(e) = refresh(&state).await
        {
            tracing::warn!(%e,"press maintenance");
        }
        cycle = (cycle + 1) % 30;
        drop(slot);
        tokio::time::sleep(Duration::from_secs(20)).await;
    }
}
