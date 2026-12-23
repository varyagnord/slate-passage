use std::time::Duration;

use serde::Serialize;

use crate::{error::AppError, state::AppState};

pub async fn key(state: &AppState) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar(
        "SELECT value #>> '{}' FROM site_settings
        WHERE key='indexnow_public_key' AND jsonb_typeof(value)='string'
        AND value #>> '{}' ~ '^[A-Za-z0-9-]{8,128}$'",
    )
    .fetch_optional(&state.db)
    .await
}

/// Мгновенно ставит публичный путь в очередь IndexNow (используется после применения AI Growth предложений).
pub async fn enqueue_path(db: &sqlx::PgPool, on_docs: bool, path: &str) -> sqlx::Result<()> {
    if !path.starts_with('/') || path.len() > 240 {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO public_indexnow_jobs (on_docs, path)
         VALUES ($1, $2)
         ON CONFLICT (on_docs, path) DO UPDATE
         SET revision = uuidv7(), due_at = now(), attempts = 0, last_error = NULL",
    )
    .bind(on_docs)
    .bind(path)
    .execute(db)
    .await?;
    Ok(())
}

#[derive(Serialize, sqlx::FromRow)]
struct PageRevision {
    on_docs: bool,
    path: String,
    revision: String,
}

async fn reconcile(state: &AppState) -> Result<(), AppError> {
    let (_, layout) = crate::routes::presentation::load(state).await?;
    let mut tx = state.db.begin().await?;
    // One observer may compare the current snapshot at a time across replicas.
    sqlx::query("SELECT pg_advisory_xact_lock(152014933,1)")
        .execute(&mut *tx)
        .await?;
    let rows = sqlx::query_as::<_, PageRevision>(
        "WITH pages AS MATERIALIZED (
         SELECT on_docs,path,lang,revision FROM public_search_pages
         WHERE on_docs OR path ~ '^/(module|catalog|integrations|blog|news|authors|forum|exchange)/'
         )
         SELECT on_docs,CASE WHEN lang='ru' THEN path ELSE '/'||lang||path END AS path, revision
         FROM pages
         UNION ALL SELECT false,CASE WHEN lang='ru' THEN '' ELSE '/'||lang END||root,
            md5(coalesce(string_agg(revision,',' ORDER BY path) FILTER (WHERE NOT on_docs AND path LIKE root||'/%'),''))
         FROM unnest($1::text[]) AS locales(lang) CROSS JOIN (VALUES ('/forum'),('/exchange')) AS hubs(root)
         LEFT JOIN pages USING(lang)
         WHERE (root='/forum' OR EXISTS(SELECT FROM exchange_settings WHERE id=1 AND enabled))
         GROUP BY lang,root
         UNION ALL SELECT false,'/module/'||slug||'/reviews/'||anchor,md5(row(v.*)::text) FROM public_video_reviews v",
    ).bind(crate::i18n::SUPPORTED_LANGS.iter().map(|(code,_)| *code).collect::<Vec<_>>()).fetch_all(&mut *tx).await?;
    let rows: Vec<_> = rows
        .into_iter()
        .filter(|row| {
            let path = row.path.trim_start_matches('/');
            let (first, rest) = path.split_once('/').unwrap_or((path, ""));
            let group = if row.on_docs {
                "docs"
            } else if crate::i18n::is_supported(first) {
                rest.split('/').next().unwrap_or("")
            } else {
                first
            };
            layout.page(group)
        })
        .collect();
    sqlx::query(
        "WITH incoming AS MATERIALIZED (
        SELECT on_docs, path, revision FROM jsonb_to_recordset($1) AS i(on_docs boolean,path text,revision text)
      ), changed AS (
        INSERT INTO public_indexnow_pages AS saved(on_docs, path, revision)
        SELECT on_docs, path, revision FROM incoming
        ON CONFLICT (on_docs,path) DO UPDATE SET revision=excluded.revision
        WHERE saved.revision<>excluded.revision RETURNING on_docs,path
      ), removed AS (
        DELETE FROM public_indexnow_pages p WHERE NOT EXISTS (
          SELECT 1 FROM incoming i WHERE (i.on_docs,i.path)=(p.on_docs,p.path))
        RETURNING on_docs,path
      )
      INSERT INTO public_indexnow_jobs AS jobs(on_docs,path)
      SELECT on_docs, path FROM changed UNION ALL SELECT on_docs, path FROM removed
      ON CONFLICT (on_docs,path) DO UPDATE SET revision=uuidv7(),
        due_at=now(),attempts=0,last_error=NULL",
    )
    .bind(sqlx::types::Json(rows))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

#[derive(sqlx::FromRow)]
struct Job {
    path: String,
    revision: uuid::Uuid,
}

async fn deliver(state: &AppState, on_docs: bool, key: &str) -> anyhow::Result<()> {
    let origin = if on_docs {
        &state.config.docs_origin
    } else {
        &state.config.primary_origin
    };
    let Some(host) = origin.host_str().filter(|_| origin.scheme() == "https") else {
        return Ok(());
    };
    let groups: Option<serde_json::Value> = sqlx::query_scalar("SELECT value FROM site_settings WHERE key='promotion_indexnow_groups'")
        .fetch_optional(&state.db).await?;
    let groups: Vec<String> = groups.and_then(|data|serde_json::from_value(data).ok())
        .unwrap_or_else(|| ["docs","module","catalog","blog","news","authors","integrations","forum","exchange"].map(str::to_owned).into());
    let jobs = sqlx::query_as::<_, Job>(
        "WITH ready AS (
            SELECT on_docs,path FROM public_indexnow_jobs WHERE on_docs=$1 AND due_at<=now()
            AND (CASE WHEN on_docs THEN 'docs'
                 WHEN split_part(path,'/',2) IN ('module','catalog','blog','news','authors','integrations','forum','exchange') THEN split_part(path,'/',2)
                 ELSE split_part(path,'/',3) END)=ANY($2)
            ORDER BY due_at,path LIMIT 100 FOR UPDATE SKIP LOCKED
         ) UPDATE public_indexnow_jobs j SET due_at=now()+interval '2 minutes'
         FROM ready WHERE (j.on_docs,j.path)=(ready.on_docs,ready.path) RETURNING j.path,j.revision",
    ).bind(on_docs).bind(groups).fetch_all(&state.db).await?;
    if jobs.is_empty() {
        return Ok(());
    }
    let urls: Vec<_> = jobs
        .iter()
        .map(|j| format!("{}{}", origin.as_str().trim_end_matches('/'), j.path))
        .collect();
    let response = state
        .oauth_http
        .post("https://yandex.com/indexnow")
        .timeout(Duration::from_secs(8))
        .json(&serde_json::json!({
            "host":host,"key":key,"keyLocation":origin.join("/indexnow-key.txt")?,"urlList":urls
        }))
        .send()
        .await;
    let revisions: Vec<_> = jobs.into_iter().map(|j| j.revision).collect();
    match response {
        Ok(response) if matches!(response.status().as_u16(), 200 | 202) => {
            sqlx::query(
                "WITH sent AS (DELETE FROM public_indexnow_jobs WHERE revision=ANY($1) RETURNING 1)
                INSERT INTO public_indexnow_status(on_docs,last_accepted_at)
                SELECT $2,now() FROM sent LIMIT 1
                ON CONFLICT(on_docs) DO UPDATE SET last_accepted_at=excluded.last_accepted_at",
            )
            .bind(&revisions)
            .bind(on_docs)
            .execute(&state.db)
            .await?;
        }
        other => {
            let cause = match other {
                Ok(response) => format!("HTTP {}", response.status().as_u16()),
                Err(error) if error.is_timeout() => "timeout".to_owned(),
                Err(_) => "network".to_owned(),
            };
            sqlx::query(
                "UPDATE public_indexnow_jobs SET attempts=attempts+1,last_error=$2,
                due_at=now()+make_interval(secs=>least(21600,60*(1<<least(attempts,9))))
                WHERE revision=ANY($1)",
            )
            .bind(&revisions)
            .bind(&cause)
            .execute(&state.db)
            .await?;
            tracing::warn!(%host, %cause, "IndexNow delivery postponed");
        }
    }
    Ok(())
}

static UPDATED:tokio::sync::Notify=tokio::sync::Notify::const_new();
pub fn wake(){UPDATED.notify_one()}

pub async fn run(state: AppState) {
    loop {
        let slot = state.priority.admit().await;
        if let Err(error) = tick(&state).await {
            tracing::warn!(error = %error, "IndexNow worker");
        }
        drop(slot);
        tokio::select! {
            _=UPDATED.notified()=>tokio::time::sleep(Duration::from_secs(5)).await,
            _=tokio::time::sleep(Duration::from_secs(60))=>{}
        }
    }
}

async fn tick(state: &AppState) -> anyhow::Result<()> {
    let Some(key) = key(state).await? else {
        return Ok(());
    };
    if super::site_flags::enabled(&state.db, "indexnow_paused").await? {
        return Ok(());
    }
    reconcile(state).await?;
    deliver(state, false, &key).await?;
    if state.config.docs_origin.host_str() != state.config.primary_origin.host_str() {
        deliver(state, true, &key).await?;
    }
    Ok(())
}
