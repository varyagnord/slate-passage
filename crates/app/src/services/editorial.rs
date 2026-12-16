use super::ai_provider::{self, Provider};
use crate::state::AppState;
use uuid::Uuid;

pub async fn available(state: &AppState) -> sqlx::Result<bool> {
    Ok(ai_provider::settings(state).await?.vector
        && sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM pg_extension WHERE extname='vector')",
        )
        .fetch_one(&state.db)
        .await?)
}

pub async fn enqueue(tx: &mut sqlx::Transaction<'_, sqlx::Postgres>) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO background_jobs(job_type,payload) VALUES ('editorial_index','{}') ON CONFLICT DO NOTHING")
        .execute(&mut **tx).await?;
    Ok(())
}

// Only published content goes into the persistent corpus. A stale fingerprint is
// never used for ranking, even when an editor changes the article during a run.
pub async fn index(state: &AppState, job: Uuid) -> anyhow::Result<()> {
    if !available(state).await? {
        return Ok(());
    }
    let ai = Provider::load(state).await?;
    let model = &ai.settings.embedding_model;
    let rows: Vec<(Uuid,String,String)>=sqlx::query_as(
        "SELECT s.id,s.body,md5(s.body) FROM editorial_sources s
         LEFT JOIN editorial_vectors v ON v.object_id=s.id AND v.model=$1 AND v.fingerprint=md5(s.body)
         WHERE v.object_id IS NULL ORDER BY s.id LIMIT 32")
        .bind(model).fetch_all(&state.db).await?;
    for chunk in rows.chunks(4) {
        let inputs = chunk.iter().map(|r| r.1.clone()).collect::<Vec<_>>();
        let key = chunk.iter().map(|r| r.2.as_str()).collect::<String>();
        anyhow::ensure!(
            ai_provider::reserve(
                state,
                &ai.settings,
                None,
                inputs.iter().map(|s| s.len() as i64).sum()
            )
            .await?,
            "Editorial budget exhausted"
        );
        let vectors = ai.embeddings(&format!("blog-{job}-{key}"), &inputs).await?;
        let mut tx = state.db.begin().await?;
        for ((id, _, hash), v) in chunk.iter().zip(vectors) {
            sqlx::query("INSERT INTO editorial_vectors(object_id,model,fingerprint,embedding)
                SELECT id,$2,$3,$4 FROM editorial_sources WHERE id=$1 AND md5(body)=$3
                ON CONFLICT(object_id) DO UPDATE SET model=excluded.model,fingerprint=excluded.fingerprint,embedding=excluded.embedding")
                .bind(id).bind(model).bind(hash).bind(v).execute(&mut *tx).await?;
        }
        tx.commit().await?;
    }
    Ok(())
}
