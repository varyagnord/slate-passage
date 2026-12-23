use std::collections::HashSet;

use serde_json::{Value, json};
use uuid::Uuid;

use super::{
    ai_provider::{self, Provider},
    catalog_ai,
};
use crate::{error::AppError, state::AppState};

#[derive(sqlx::FromRow)]
pub struct Product {
    pub id: Uuid,
    pub slug: String,
    title: String,
    summary: String,
    description: String,
    base: i64,
    price: i64,
    version: String,
    builds: Vec<String>,
    php: Vec<String>,
    volume: Value,
}

impl Product {
    pub fn context(&self) -> Value {
        json!({"title":self.title,"summary":self.summary,"description":self.description,"version":self.version,
            "builds":self.builds,"php":self.php,"base_kopecks":self.base,"current_kopecks":self.price,
            "volume_discounts":self.volume})
    }

    pub fn short_price_answer(&self, question: &str) -> Option<String> {
        let clean = question
            .trim()
            .trim_end_matches(['?', '.', '!'])
            .to_lowercase();
        if !matches!(
            clean.as_str(),
            "сколько стоит"
                | "сколько стоит модуль"
                | "сколько стоит этот модуль"
                | "сколько стоит сейчас"
                | "какая цена"
                | "какая цена сейчас"
                | "какая сейчас цена"
                | "цена"
        ) {
            return None;
        }
        let price = miropencart_templates::Kopecks(self.price);
        Some(if self.price == self.base {
            format!("«{}» — {} за лицензию.", self.title, price)
        } else {
            format!(
                "«{}» сейчас стоит {} за лицензию. Базовая цена — {}.",
                self.title,
                price,
                miropencart_templates::Kopecks(self.base)
            )
        })
    }
}

pub async fn product(state: &AppState, slug: &str) -> Result<Product, AppError> {
    sqlx::query_as(
        "SELECT id,slug,title,short_summary AS summary,
                left(regexp_replace(description_html,'<[^>]*>',' ','g'),2400) AS description,
                price_kopecks AS base,module_public_unit_price(id,price_kopecks) AS price,current_version AS version,
                compatible_builds AS builds,compatible_php AS php,
                coalesce((SELECT jsonb_agg(jsonb_build_object('quantity',min_qty,'percent',discount_percent) ORDER BY min_qty)
                          FROM module_volume_discounts WHERE module_id=modules.id),'[]'::jsonb) AS volume
         FROM modules WHERE slug=$1 AND status='published'"
    ).bind(slug).fetch_optional(&state.db).await?.ok_or(AppError::NotFound)
}

#[derive(sqlx::FromRow)]
pub struct Passage {
    page_id: Uuid,
    position: i32,
    pub slug: String,
    pub title: String,
    pub body: String,
}

pub async fn available(state: &AppState) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT to_regclass('module_doc_embeddings') IS NOT NULL")
        .fetch_one(&state.db)
        .await
}

pub async fn prepare(state: &AppState) -> Result<(), AppError> {
    let mut tx = state.db.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(726403)")
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS module_doc_embeddings (
         page_id UUID NOT NULL REFERENCES module_docs_pages(id) ON DELETE CASCADE,
         position INT NOT NULL, model TEXT NOT NULL, content_hash TEXT NOT NULL, vector_data vector NOT NULL,
         PRIMARY KEY (page_id,position,model))"
    ).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

pub async fn passages(
    state: &AppState,
    provider: &Provider,
    product: &Product,
    question: &str,
    request: Uuid,
) -> Result<Vec<Passage>, AppError> {
    let terms = catalog_ai::terms(question).join(" OR ");
    let mut rows: Vec<Passage> = sqlx::query_as(
        "SELECT p.id AS page_id,c.position,p.slug,p.title,c.body
         FROM module_docs_pages p JOIN module_doc_chunks c ON c.page_id=p.id
         WHERE p.module_id=$1 AND p.is_published
         ORDER BY ts_rank_cd(c.keywords,websearch_to_tsquery('russian',$2)) DESC,p.sort_order,c.position,p.id LIMIT 6"
    ).bind(product.id).bind(&terms).fetch_all(&state.db).await?;
    if provider.settings.vector && available(state).await.unwrap_or(false)
        && let Ok(true) = sqlx::query_scalar::<_,bool>(
            "SELECT EXISTS(SELECT 1 FROM module_doc_embeddings e JOIN module_docs_pages p ON p.id=e.page_id
             WHERE p.module_id=$1 AND p.is_published AND e.model=$2)"
        ).bind(product.id).bind(&provider.settings.embedding_model).fetch_one(&state.db).await
        && let Ok(Ok(vectors)) = tokio::time::timeout(std::time::Duration::from_secs(3),
            provider.embeddings(&format!("{request}:docs-search"),&[question.into()])).await
        && let Some(vector) = vectors.first()
        && let Ok(mut semantic) = sqlx::query_as::<_,Passage>(
            "SELECT p.id AS page_id,c.position,p.slug,p.title,c.body
             FROM module_docs_pages p JOIN module_doc_chunks c ON c.page_id=p.id
             JOIN module_doc_embeddings e ON e.page_id=p.id AND e.position=c.position
             WHERE p.module_id=$1 AND p.is_published AND e.model=$2 AND md5(c.body)=e.content_hash
                 AND CASE WHEN vector_dims(e.vector_data)=vector_dims($3::text::vector)
                          THEN (e.vector_data <=> $3::text::vector)<0.70 ELSE false END
             ORDER BY (e.vector_data <=> $3::text::vector),p.id,c.position LIMIT 3"
        ).bind(product.id).bind(&provider.settings.embedding_model).bind(json!(vector).to_string()).fetch_all(&state.db).await
    {
        let held: Vec<_> = rows.drain(..).collect();
        let mut unique = HashSet::new();
        // Keep the first lexical result ahead of semantic-only candidates.
        if let Some(first) = held.first() { unique.insert((first.page_id,first.position)); }
        let mut mixed = held.into_iter();
        rows.extend(mixed.next());
        rows.extend(semantic.drain(..).filter(|p|unique.insert((p.page_id,p.position))));
        rows.extend(mixed.filter(|p|unique.insert((p.page_id,p.position))));
        rows.truncate(6);
    }
    Ok(rows)
}

pub async fn index(state: &AppState, job_id: Uuid, payload: &Value) -> anyhow::Result<()> {
    let provider = Provider::load(state).await?;
    if !provider.settings.docs || !provider.settings.vector {
        return Ok(());
    }
    if !available(state).await? {
        if !catalog_ai::available(state).await? {
            return Ok(());
        }
        prepare(state).await?;
    }
    let module = payload["module"]
        .as_str()
        .map(Uuid::parse_str)
        .transpose()?;
    let count=index_batch(state,job_id,module,&provider).await?;
    if count == 300 {
        sqlx::query("INSERT INTO background_jobs(job_type,payload) VALUES ('index_docs',$1) ON CONFLICT DO NOTHING")
            .bind(payload).execute(&state.db).await?;
    }
    Ok(())
}

pub(super) async fn index_batch(state: &AppState, job_id: Uuid, module: Option<Uuid>, provider: &Provider) -> anyhow::Result<usize> {
    let rows: Vec<(Uuid, i32, String, String)> = sqlx::query_as(
        "SELECT p.id,c.position,c.body,md5(c.body)
         FROM module_doc_chunks c JOIN module_docs_pages p ON p.id=c.page_id
         JOIN modules m ON m.id=p.module_id LEFT JOIN module_doc_embeddings e
           ON e.page_id=c.page_id AND e.position=c.position AND e.model=$1
         WHERE m.status='published' AND p.is_published AND ($2::uuid IS NULL OR m.id=$2)
           AND e.content_hash IS DISTINCT FROM md5(c.body) ORDER BY p.id,c.position LIMIT 300",
    )
    .bind(&provider.settings.embedding_model)
    .bind(module)
    .fetch_all(&state.db)
    .await?;
    for (batch, group) in rows.chunks(8).enumerate() {
        let input: Vec<_> = group.iter().map(|(_, _, body, _)| body.clone()).collect();
        let size = input.iter().map(|s| s.chars().count() as i64).sum();
        if !ai_provider::reserve(state, &provider.settings, None, size).await? {
            anyhow::bail!("Reached daily embedding budget");
        }
        let vectors = provider
            .embeddings(&format!("{job_id}:docs:{batch}:{}", group[0].3), &input)
            .await?;
        let mut pages = Vec::with_capacity(group.len());
        let mut positions = Vec::with_capacity(group.len());
        let mut hashes = Vec::with_capacity(group.len());
        let mut vecs = Vec::with_capacity(group.len());
        for ((page, pos, _, hash), vector) in group.iter().zip(vectors) {
            pages.push(*page);
            positions.push(*pos);
            hashes.push(hash.as_str());
            vecs.push(json!(vector).to_string());
        }
        sqlx::query(
            "INSERT INTO module_doc_embeddings(page_id,position,model,content_hash,vector_data)
             SELECT u.page_id, u.pos, $3, u.hash, u.vec::vector
             FROM UNNEST($1::uuid[], $2::int[], $4::text[], $5::text[]) AS u(page_id, pos, hash, vec)
             JOIN module_doc_chunks c ON c.page_id = u.page_id AND c.position = u.pos AND md5(c.body) = u.hash
             ON CONFLICT(page_id,position,model) DO UPDATE SET content_hash=excluded.content_hash,vector_data=excluded.vector_data",
        )
        .bind(&pages)
        .bind(&positions)
        .bind(&provider.settings.embedding_model)
        .bind(&hashes)
        .bind(&vecs)
        .execute(&state.db)
        .await?;
    }
    Ok(rows.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;

    #[tokio::test]
    async fn docs_search_stays_in_current_product() {
        let Ok(url) = std::env::var("VECTOR_TEST_DATABASE_URL") else {
            return;
        };
        let pool = sqlx::PgPool::connect(&url).await.unwrap();
        sqlx::migrate!("../../migrations").run(&pool).await.unwrap();
        let mut config = AppConfig::from_env().unwrap();
        config.database_url = url;
        let state = AppState::new(pool, config).unwrap();
        let item = product(&state, "tbank-acquiring").await.unwrap();
        let provider =
            Provider::from_key(&state, ai_provider::Settings::default(), "fixture".into());
        let search = passages(
            &state,
            &provider,
            &item,
            "Как настроить Passkeys в соседнем модуле?",
            Uuid::new_v4(),
        )
        .await
        .unwrap();
        assert!(!search.is_empty());
        for passage in search {
            let scope: Uuid =
                sqlx::query_scalar("SELECT module_id FROM module_docs_pages WHERE id=$1")
                    .bind(passage.page_id)
                    .fetch_one(&state.db)
                    .await
                    .unwrap();
            assert_eq!(scope, item.id);
        }
        let answer = item
            .short_price_answer("Сколько стоит этот модуль?")
            .unwrap();
        assert!(answer.contains("490 ₽") && answer.contains("900 ₽"));
    }
}
