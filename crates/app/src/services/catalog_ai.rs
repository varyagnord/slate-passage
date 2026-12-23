use serde_json::json;
use uuid::Uuid;

use crate::{
    error::AppError,
    services::ai_provider::{self, Provider},
    state::AppState,
};

#[derive(Clone, sqlx::FromRow)]
pub struct Candidate {
    pub slug: String,
    pub title: String,
    pub short_summary: String,
    pub price_kopecks: i64,
    pub is_demo: bool,
    pub has_docs: bool,
    pub doc_excerpt: String,
}

const SELECT: &str = "SELECT m.slug,m.title,m.short_summary,module_public_unit_price(m.id,m.price_kopecks) AS price_kopecks,m.is_demo,
    EXISTS(SELECT 1 FROM module_docs_pages d WHERE d.module_id=m.id AND d.is_published) AS has_docs,
    coalesce((SELECT left(string_agg(x.title || ' ' || left(regexp_replace(x.content_html,'<[^>]*>',' ','g'),800), E'\n' ORDER BY x.sort_order,x.id), 1600)
       FROM (SELECT id,title,content_html,sort_order FROM module_docs_pages d
             WHERE d.module_id=m.id AND d.is_published ORDER BY sort_order,id LIMIT 3) x),'') AS doc_excerpt
    FROM modules m";

pub fn variants(query: &str) -> Vec<String> {
    let source = query.trim().to_lowercase();
    let alias = (source.contains("тинькоф") && !source.contains("тинькофф"))
        .then(|| source.replace("тинькоф", "тинькофф"));
    let mut variants = vec![source.clone()];
    const EN: &str = "`qwertyuiop[]asdfghjkl;'zxcvbnm,.";
    const RU: &str = "ёйцукенгшщзхъфывапролджэячсмитьбю";
    let cyrillic = source
        .chars()
        .any(|character| ('а'..='я').contains(&character) || character == 'ё');
    let (keys, letters) = if cyrillic { (RU, EN) } else { (EN, RU) };
    let corrected: String = source
        .chars()
        .map(|character| {
            keys.chars()
                .zip(letters.chars())
                .find_map(|(key, letter)| (key == character).then_some(letter))
                .unwrap_or(character)
        })
        .collect();
    if corrected != source {
        variants.push(corrected);
    }
    variants.extend(alias);
    variants
}

pub fn terms(query: &str) -> Vec<&str> {
    query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|term| term.chars().count() >= 3)
        .filter(|term| {
            ![
                "для",
                "или",
                "как",
                "мне",
                "есть",
                "нужно",
                "можно",
                "какой",
                "подскажите",
                "найти",
                "который",
                "модуль",
                "магазин",
                "opencart",
                "ocstore",
            ]
            .contains(&term.to_lowercase().as_str())
        })
        .take(14)
        .collect()
}

pub async fn lexical(
    state: &AppState,
    question: &str,
    build: &str,
    php: &str,
) -> Result<Vec<Candidate>, AppError> {
    let sql = format!("{SELECT}
        JOIN catalog_search_matches($1,'ru',$2,$3,false,8) hit ON hit.module_id=m.id
        ORDER BY hit.rank DESC,m.slug");
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(variants(question))
        .bind(build)
        .bind(php)
        .fetch_all(&state.db)
        .await?)
}

pub async fn available(state: &AppState) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT to_regclass('catalog_embeddings') IS NOT NULL AND EXISTS (SELECT 1 FROM pg_extension WHERE extname='vector')")
        .fetch_one(&state.db).await
}

pub async fn prepare(state: &AppState) -> Result<(), AppError> {
    let installed: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pg_available_extensions WHERE name='vector')",
    )
    .fetch_one(&state.db)
    .await?;
    if !installed {
        return Err(AppError::BadRequest(
            "Установите pgvector для PostgreSQL 19. Обычный поиск уже доступен.".into(),
        ));
    }
    let mut tx = state.db.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(726401)")
        .execute(&mut *tx)
        .await?;
    sqlx::query("CREATE EXTENSION IF NOT EXISTS vector")
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS catalog_embeddings (
        module_id UUID REFERENCES modules(id) ON DELETE CASCADE,
        model TEXT NOT NULL, content_hash TEXT NOT NULL, embedding vector NOT NULL,
        PRIMARY KEY (module_id,model))",
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

pub(crate) const CONTENT: &str = "concat_ws(E'\n', m.title, m.short_summary, array_to_string(m.compatible_builds,' '),
  array_to_string(m.compatible_php,' '), coalesce((
      SELECT string_agg(d.title || ' ' || left(regexp_replace(d.content_html,'<[^>]*>',' ','g'),1200),
                        E'\n' ORDER BY d.sort_order,d.id)
      FROM (SELECT title, content_html, sort_order, id FROM module_docs_pages WHERE module_id=m.id AND is_published ORDER BY sort_order,id LIMIT 4) d
  ),''))";

pub async fn semantic(
    state: &AppState,
    model: &str,
    vector: &[f32],
    build: &str,
    php: &str,
) -> Result<Vec<Candidate>, AppError> {
    let sql = format!("{SELECT} JOIN catalog_embeddings e ON e.module_id=m.id
        WHERE m.status='published' AND $1=ANY(m.compatible_builds) AND $2=ANY(m.compatible_php) AND e.model=$3
          AND e.content_hash=md5({CONTENT})
          AND CASE WHEN vector_dims(e.embedding)=vector_dims($4::text::vector)
            THEN (e.embedding <=> $4::text::vector) < 0.60 ELSE false END
        ORDER BY (e.embedding <=> $4::text::vector),m.slug LIMIT 6");
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(build)
        .bind(php)
        .bind(model)
        .bind(json!(vector).to_string())
        .fetch_all(&state.db)
        .await?)
}

pub fn merge(lexical: &mut Vec<Candidate>, semantic: Vec<Candidate>) {
    for (index, row) in semantic.into_iter().enumerate() {
        if let Some(old) = lexical.iter().position(|item| item.slug == row.slug) {
            if old > index {
                lexical.swap(old, index);
            }
        } else {
            lexical.push(row);
        }
    }
    lexical.truncate(8);
}

pub async fn index(state: &AppState, job_id: Uuid) -> anyhow::Result<()> {
    let provider = Provider::load(state).await?;
    if !provider.settings.vector || !available(state).await? {
        return Ok(());
    }
    index_with(state, job_id, &provider).await
}

async fn index_with(state: &AppState, job_id: Uuid, provider: &Provider) -> anyhow::Result<()> {
    let sql = format!(
        "SELECT m.id, {CONTENT} AS content, md5({CONTENT}) AS hash
        FROM modules m LEFT JOIN catalog_embeddings e ON m.id=e.module_id AND e.model=$1
        WHERE m.status='published' AND (e.content_hash IS NULL OR e.content_hash <> md5({CONTENT}))
        ORDER BY m.id"
    );
    let rows: Vec<(Uuid, String, String)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(&provider.settings.embedding_model)
        .fetch_all(&state.db)
        .await?;
    for (id, content, hash) in rows {
        if !ai_provider::reserve(state, &provider.settings, None, content.len() as i64).await? {
            anyhow::bail!("Каталог частично обновлён. Достигнут дневной лимит ИИ.");
        }
        let vector = provider
            .embeddings(&format!("{job_id}:{id}:{hash}"), &[content])
            .await?
            .pop()
            .ok_or_else(|| anyhow::anyhow!("Пустой эмбеддинг"))?;
        sqlx::query(
            "INSERT INTO catalog_embeddings (module_id,model,content_hash,embedding)
            VALUES ($1,$2,$3,$4::text::vector) ON CONFLICT (module_id,model) DO UPDATE
            SET content_hash=excluded.content_hash,embedding=excluded.embedding",
        )
        .bind(id)
        .bind(&provider.settings.embedding_model)
        .bind(hash)
        .bind(json!(vector).to_string())
        .execute(&state.db)
        .await?;
    }
    Ok(())
}

/// Build the candidate model alongside the active one. Switch only on complete coverage.
pub async fn activate_embeddings(state: &AppState, model: &str) -> anyhow::Result<()> {
    let mut provider = Provider::load(state).await?;
    provider.settings.embedding_model = model.to_owned();
    let job = Uuid::now_v7();
    let probe = provider.embeddings(&format!("{job}:probe"), &["Проверка размерности".into()]).await?;
    let dims = i32::try_from(probe[0].len())?;
    prepare(state).await?;
    super::docs_ai::prepare(state).await?;
    index_with(state, job, &provider).await?;
    loop {
        let processed = super::docs_ai::index_batch(state, Uuid::now_v7(), None, &provider).await?;
        if processed < 300 { break; }
    }
    let sql = format!("UPDATE ai_settings SET settings=settings || jsonb_build_object('vector',true,'embedding_model',$1::text)
        WHERE singleton AND EXISTS(SELECT FROM modules WHERE status='published')
        AND NOT EXISTS(SELECT FROM modules m LEFT JOIN catalog_embeddings e ON e.module_id=m.id AND e.model=$1
           WHERE m.status='published' AND (e.content_hash IS DISTINCT FROM md5({CONTENT}) OR vector_dims(e.embedding)<>$2))
        AND NOT EXISTS(SELECT FROM module_doc_chunks c JOIN module_docs_pages p ON p.id=c.page_id
           JOIN modules m ON m.id=p.module_id LEFT JOIN module_doc_embeddings e ON e.page_id=c.page_id AND e.position=c.position AND e.model=$1
           WHERE p.is_published AND m.status='published' AND (e.content_hash IS DISTINCT FROM md5(c.body) OR vector_dims(e.vector_data)<>$2))");
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(model).bind(dims).execute(&state.db).await?;
    anyhow::ensure!(rows.rows_affected()==1,"Индекс не полностью покрывает актуальные материалы");
    println!("Модель {model} готова, размерность {dims}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;

    #[tokio::test]
    async fn vector_index_filters_compatibility_and_stale_content() {
        let Ok(url) = std::env::var("VECTOR_TEST_DATABASE_URL") else {
            return;
        };
        dotenvy::dotenv().ok();
        let db = sqlx::PgPool::connect(&url).await.unwrap();
        sqlx::migrate!("../../migrations").run(&db).await.unwrap();
        let state = AppState::new(db, AppConfig::from_env().unwrap()).unwrap();
        prepare(&state).await.unwrap();
        let sql = format!(
            "INSERT INTO catalog_embeddings (module_id,model,content_hash,embedding)
           SELECT m.id,'test-embed',md5({CONTENT}),'[1,0,0]'::vector FROM modules m
           WHERE m.slug='turbocache-avif-pro'"
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(&state.db)
            .await
            .unwrap();
        let (build,php): (String,String) = sqlx::query_as(
            "SELECT compatible_builds[1],compatible_php[1] FROM modules WHERE slug='turbocache-avif-pro'")
            .fetch_one(&state.db).await.unwrap();
        let results = semantic(&state, "test-embed", &[1.0, 0.0, 0.0], &build, &php)
            .await
            .unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].slug, "turbocache-avif-pro");
        assert!(
            semantic(
                &state,
                "test-embed",
                &[1.0, 0.0, 0.0],
                &build,
                "invented-version"
            )
            .await
            .unwrap()
            .is_empty()
        );
        sqlx::query("UPDATE modules SET short_summary=short_summary || ' Updated' WHERE slug='turbocache-avif-pro'").execute(&state.db).await.unwrap();
        assert!(
            semantic(&state, "test-embed", &[1.0, 0.0, 0.0], &build, &php)
                .await
                .unwrap()
                .is_empty()
        );
    }
}
