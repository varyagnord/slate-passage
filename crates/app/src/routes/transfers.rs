// Import jobs can only create unpublished drafts. Never accept an owner or publication state.
use super::{
    auth::{AdminSession, require_same_origin},
    media::seller_id,
    seller_products::{ProductForm, persist},
};
use crate::{error::AppError, state::AppState};
use axum::{Extension, Json, extract::State, http::HeaderMap};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Acquire, types::Json as DbJson};
use std::time::Duration;
use uuid::Uuid;

fn bad(msg: &str) -> AppError {
    AppError::BadRequest(msg.into())
}
fn canonical(raw: &str) -> Option<String> {
    let mut url = url::Url::parse(raw.trim()).ok()?;
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.host_str()?.len() > 200
        || url.query().is_some()
        || url.fragment().is_some()
        || url.as_str().len() > 350
    {
        return None;
    }
    let path = url.path().trim_end_matches('/').to_owned();
    if path.contains('%') || path.contains("//") {
        return None;
    }
    url.set_path(&path);
    Some(url.to_string())
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Action {
    Claim {
        address: String,
    },
    Cancel {
        batch: Uuid,
    },
    Revoke {
        id: Uuid,
    },
    Start {
        source: Option<Uuid>,
        rights: bool,
        rows: Vec<Item>,
    },
}
#[derive(Deserialize)]
pub struct Item {
    external_id: Option<String>,
    #[serde(flatten)]
    form: ProductForm,
}
pub async fn submit(
    State(s): State<AppState>,
    h: HeaderMap,
    Json(action): Json<Action>,
) -> Result<Json<Value>, AppError> {
    require_same_origin(&s, &h)?;
    let seller = seller_id(&s, &h).await?;
    let mut tx = s.db.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,153))")
        .bind(seller.to_string())
        .execute(&mut *tx)
        .await?;
    match action {
        Action::Claim { address } => {
            let address = canonical(&address)
                .ok_or_else(|| bad("Укажите открытый HTTPS-адрес без параметров."))?;
            let count: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM import_sources WHERE seller=$1 AND (phase='pending' OR created>now()-interval '1 hour')",
            )
            .bind(seller)
            .fetch_one(&mut *tx)
            .await?;
            if count >= 5 {
                return Err(bad("Дождитесь проверки предыдущих заявок."));
            }
            sqlx::query("INSERT INTO import_sources(seller,address) VALUES($1,$2) ON CONFLICT(seller,address) DO UPDATE SET phase='pending',created=now(),challenge=NULL,expires=NULL,proved_at=NULL WHERE import_sources.phase='revoked' ").bind(seller).bind(address).execute(&mut *tx).await?;
        }
        Action::Revoke { id } => {
            sqlx::query("UPDATE import_sources SET phase='revoked',reviewed=now(),reviewer=$2,reason='Отозван автором' WHERE id=$1 AND seller=$2 AND phase<>'revoked'").bind(id).bind(seller).execute(&mut *tx).await?;
        }
        Action::Cancel { batch } => {
            sqlx::query("UPDATE import_rows SET phase='cancelled',payload=NULL WHERE seller=$1 AND batch=$2 AND phase='queued'").bind(seller).bind(batch).execute(&mut *tx).await?;
        }
        Action::Start {
            source,
            rights,
            rows,
        } => {
            if !rights || rows.is_empty() || rows.len() > 30 {
                return Err(bad("Проверьте права и количество карточек."));
            }
            if let Some(id) = source {
                sqlx::query_scalar::<_,Uuid>("SELECT id FROM import_sources WHERE id=$1 AND seller=$2 AND phase='verified' FOR SHARE").bind(id).bind(seller).fetch_optional(&mut *tx).await?.ok_or(AppError::Forbidden)?;
            }
            let count:i64=sqlx::query_scalar("SELECT count(*) FROM import_rows WHERE seller=$1 AND accepted_at>now()-interval '1 hour'").bind(seller).fetch_one(&mut *tx).await?;
            if count + rows.len() as i64 > 120 {
                return Err(bad("Можно обработать до 120 карточек в час."));
            }
            let batch = Uuid::now_v7();
            for Item {
                external_id,
                mut form,
            } in rows
            {
                form.featured = None;
                let key = external_id.as_deref().unwrap_or(&form.slug).trim();
                if key.is_empty()
                    || key.len() > 180
                    || form.title.len() > 640
                    || key.chars().any(char::is_control)
                {
                    return Err(bad("Проверьте идентификаторы и названия."));
                }
                sqlx::query("INSERT INTO import_rows(batch,seller,source_id,external_id,title,payload) VALUES($1,$2,$3,$4,$5,$6)")
 .bind(batch).bind(seller).bind(source).bind(key).bind(&form.title).bind(DbJson(&form)).execute(&mut *tx).await?;
            }
        }
    }
    tx.commit().await?;
    WAKE.notify_one();
    Ok(Json(json!({"ok":true})))
}
pub async fn history(
    State(s): State<AppState>,
    h: HeaderMap,
) -> Result<axum::response::Response, AppError> {
    let seller = seller_id(&s, &h).await?;
    let sources=sqlx::query_scalar::<_,Value>("SELECT jsonb_build_object('id',id,'address',address,'phase',phase,'proved',proved_at IS NOT NULL,'token',CASE WHEN expires>now() AND phase='pending' THEN challenge END) FROM import_sources WHERE seller=$1 ORDER BY created DESC").bind(seller).fetch_all(&s.db).await?;
    let rows=sqlx::query_scalar::<_,Value>("SELECT jsonb_build_object('batch',r.batch,'title',r.title,'phase',r.phase,'notice',r.notice,'module',m.id) FROM import_rows r LEFT JOIN modules m ON m.id=r.module_id AND m.seller_id=r.seller WHERE r.seller=$1 ORDER BY r.id DESC LIMIT 120").bind(seller).fetch_all(&s.db).await?;
    Ok(super::session::no_store(Json(
        json!({"sources":sources,"rows":rows}),
    )))
}
pub async fn desk(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
) -> Result<Json<Value>, AppError> {
    if a.user_id != super::admin_access::OWNER || !a.fresh {
        return Err(AppError::Forbidden);
    }
    let rows=sqlx::query_scalar::<_,Value>("SELECT jsonb_build_object('id',i.id,'address',address,'seller',u.username,'phase',phase,'name',u.display_name,'proved',i.proved_at IS NOT NULL) FROM import_sources i JOIN users u ON u.id=i.seller WHERE i.phase<>'revoked' ORDER BY (phase='pending') DESC,created LIMIT 200").fetch_all(&s.db).await?;
    let totals=sqlx::query_scalar::<_,Value>("SELECT coalesce(jsonb_object_agg(phase,n),'{}'::jsonb) FROM (SELECT phase,count(*) n FROM import_rows WHERE accepted_at>now()-interval '7 days' GROUP BY phase)t").fetch_one(&s.db).await?;
    Ok(Json(json!({"rows":rows,"totals":totals})))
}
#[derive(Deserialize)]
pub struct Review {
    id: Uuid,
    approve: bool,
    reason: String,
}
pub async fn review(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
    h: HeaderMap,
    Json(r): Json<Review>,
) -> Result<Json<Value>, AppError> {
    require_same_origin(&s, &h)?;
    if a.user_id != super::admin_access::OWNER || !a.fresh {
        return Err(AppError::Forbidden);
    }
    if !(10..=400).contains(&r.reason.trim().chars().count()) {
        return Err(bad("Укажите основание решения."));
    }
    let result=sqlx::query("UPDATE import_sources SET challenge=NULL,expires=NULL,phase=CASE WHEN $2 THEN 'verified' ELSE 'revoked' END,reason=$3,reviewed=now(),reviewer=$4 WHERE id=$1 AND (phase='pending' OR (phase='verified' AND NOT $2))").bind(r.id).bind(r.approve).bind(r.reason.trim()).bind(a.user_id).execute(&s.db).await?;
    if result.rows_affected() != 1 {
        return Err(bad("Обновите список."));
    }
    Ok(Json(json!({"ok":true})))
}

static WAKE: tokio::sync::Notify = tokio::sync::Notify::const_new();
pub async fn run(s: AppState) {
    loop {
        let delay = match next(&s.db).await {
            Ok(true) => {
                tokio::time::sleep(Duration::from_millis(150)).await;
                continue;
            }
            Ok(false) => 30,
            Err(_) => {
                tracing::warn!("module import queue unavailable");
                60
            }
        };
        tokio::select! {_=WAKE.notified()=>(),_=tokio::time::sleep(Duration::from_secs(delay))=>()}
    }
}
async fn next(pool: &sqlx::PgPool) -> Result<bool, AppError> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL lock_timeout='2s'")
        .execute(&mut *tx)
        .await?;
    let Some((id,seller,source,key,DbJson(form)))=sqlx::query_as::<_,(Uuid,Uuid,Option<Uuid>,String,DbJson<ProductForm>)>("SELECT id,seller,source_id,external_id,payload FROM import_rows WHERE phase='queued' ORDER BY id LIMIT 1 FOR UPDATE SKIP LOCKED").fetch_optional(&mut *tx).await? else{return Ok(false)};
    // Serialise identity matching across worker replicas, even for different slugs.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,154))")
        .bind(seller.to_string())
        .execute(&mut *tx)
        .await?;
    let approved=sqlx::query_scalar::<_,Uuid>("SELECT id FROM users WHERE id=$1 AND is_seller AND seller_status='approved' AND NOT is_anonymized FOR SHARE").bind(seller).fetch_optional(&mut *tx).await?.is_some();
    let allowed = if let Some(source) = source {
        sqlx::query_scalar::<_,Uuid>("SELECT id FROM import_sources WHERE id=$1 AND seller=$2 AND phase='verified' AND reviewed <= (SELECT accepted_at FROM import_rows WHERE id=$3) FOR SHARE").bind(source).bind(seller).bind(id).fetch_optional(&mut *tx).await?.is_some()
    } else {
        true
    };
    let mut module = None;
    let mut notice = String::new();
    if !approved || !allowed {
        notice = "Проверьте разрешение на перенос.".into()
    } else {
        let matches=sqlx::query_as::<_,(Uuid,Value,Option<Value>)>(
            "SELECT m.id,jsonb_build_object('title',m.title,'summary',m.short_summary,'price',m.price_kopecks,'category',m.category_id,
             'body',encode(sha256(convert_to(m.description_html,'UTF8')),'hex')),r.baseline
             FROM modules m LEFT JOIN import_rows r ON r.module_id=m.id AND r.seller=m.seller_id
               AND r.phase='saved' AND r.source_id IS NOT DISTINCT FROM $4 AND r.external_id=$5
             WHERE m.seller_id=$1 AND (m.slug=$2 OR lower(trim(m.title))=lower(trim($3)) OR r.id IS NOT NULL)
             LIMIT 2").bind(seller).bind(form.slug.trim()).bind(form.title.trim()).bind(source).bind(&key).fetch_all(&mut *tx).await?;
        if matches.len() > 1 {
            notice = "Есть несколько совпадений. Сверьте адрес и идентификатор товара.".into();
        } else if let Some((mid, current, base)) = matches.first() {
            module = Some(*mid);
            notice = match (base, super::seller_products::import_snapshot(&form)) {
                (Some(old), Ok(new)) => differences(old, current, &new),
                _ => "Есть совпадение. Проверьте карточку, данные сохранены без изменений.".into(),
            };
        } else if key.starts_with("live:")
            && (super::live_catalog::is_trial(&form.title)
                || super::seller_products::amount(&form.price) == Some(0))
        {
            notice = "Для пробной версии проверьте условия доступа в основной карточке.".into();
        } else if key.starts_with("live:")
            && sqlx::query_scalar::<_, String>("SELECT title FROM modules WHERE seller_id=$1")
                .bind(seller)
                .fetch_all(&mut *tx)
                .await?
                .iter()
                .any(|title| super::live_catalog::similarity(&form.title, title) > 0)
        {
            notice = "Найдена похожая разработка. Проверьте каталог перед переносом.".into();
        } else {
            let mut sp = tx.begin().await?;
            match persist(
                &mut sp,
                seller,
                Some(seller),
                "/seller/modules",
                false,
                None,
                form,
            )
            .await
            {
                Ok(mid) => {
                    sp.commit().await?;
                    module = Some(mid)
                }
                Err(err) => {
                    sp.rollback().await?;
                    notice = match err {
                        AppError::BadRequest(m) => m,
                        _ => "Не удалось создать черновик. Проверьте данные и повторите.".into(),
                    }
                }
            }
        }
    }
    sqlx::query("UPDATE import_rows SET phase=$2,module_id=$3,notice=$4,payload=NULL,
      baseline=CASE WHEN $2='saved' THEN (SELECT jsonb_build_object('title',title,'summary',short_summary,'price',price_kopecks,'category',category_id,
        'body',encode(sha256(convert_to(description_html,'UTF8')),'hex')) FROM modules WHERE id=$3) END WHERE id=$1")
        .bind(id)
        .bind(if notice.is_empty() { "saved" } else { "review" })
        .bind(module)
        .bind(notice)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sources() {
        assert_eq!(
            canonical("https://LIVEOPENCART.ru/varyagnord/").as_deref(),
            Some("https://liveopencart.ru/varyagnord")
        );
        for bad in [
            "http://example.org",
            "https://user@example.org",
            "https://example.org/?secret=x",
            "https://example.org/#password",
        ] {
            assert!(canonical(bad).is_none())
        }
    }
}

#[tokio::test]
#[ignore = "Run on an isolated seeded PostgreSQL fixture only"]
async fn import_fixture() {
    let pool = sqlx::PgPool::connect(&std::env::var("GR04_TEST_DATABASE").unwrap())
        .await
        .unwrap();
    let seller:Uuid=sqlx::query_scalar("SELECT id FROM users WHERE is_seller AND seller_status='approved' AND NOT is_anonymized LIMIT 1").fetch_one(&pool).await.unwrap();
    let cat: Uuid = sqlx::query_scalar("SELECT id FROM categories WHERE published LIMIT 1")
        .fetch_one(&pool)
        .await
        .unwrap();
    let batch = Uuid::now_v7();
    for (i, key, price, specs) in [
        (0, "a", "490.50", "[]"),
        (1, "a", "500", "[]"),
        (2, "b", "bad", "[]"),
        (3, "c", "0", "[99999999]"),
        (4, "d", "0", "[]"),
    ] {
        let slug = format!("demo-{batch}-{i}");
        let form = json!({"slug":slug,"title":slug,"content":"Описание","summary":"Кратко","price":price,"category_id":cat,"specs":specs});
        sqlx::query("INSERT INTO import_rows(batch,seller,external_id,title,payload) VALUES ($1,$2,$3,$4,$5)").bind(batch).bind(seller).bind(format!("{batch}-{key}")).bind(slug).bind(form).execute(&pool).await.unwrap();
    }
    for _ in 0..5 {
        assert!(next(&pool).await.unwrap())
    }
    let result = sqlx::query_as::<_, (String, String)>(
        "SELECT phase,notice FROM import_rows WHERE batch=$1 ORDER BY id",
    )
    .bind(batch)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        result.iter().map(|x| x.0.as_str()).collect::<Vec<_>>(),
        ["saved", "review", "review", "review", "saved"],
        "{result:?}"
    );
    assert!(
        result[1].1.contains("название — изменено в источнике"),
        "{result:?}"
    );
    let actual=sqlx::query_as::<_,(String,i64)>("SELECT status::text,price_kopecks FROM modules WHERE seller_id=$1 AND slug LIKE $2 ORDER BY slug").bind(seller).bind(format!("demo-{batch}-%")).fetch_all(&pool).await.unwrap();
    assert_eq!(actual, vec![("draft".into(), 49050), ("draft".into(), 0)]);
    let source=sqlx::query_scalar::<_,Uuid>("INSERT INTO import_sources(seller,address,phase,reviewed) VALUES ($1,$2,'verified',now()) RETURNING id")
        .bind(seller).bind(format!("https://example.org/{batch}")).fetch_one(&pool).await.unwrap();
    let queue=sqlx::query_scalar::<_,Uuid>("INSERT INTO import_rows(batch,seller,source_id,external_id,title,payload) VALUES ($1,$2,$3,'unique','sample',$4) RETURNING id")
        .bind(batch).bind(seller).bind(source).bind(json!({"slug":format!("revoked-{batch}"),"title":"sample","category_id":cat,"summary":"test","price":"10","content":"sample"})).fetch_one(&pool).await.unwrap();
    sqlx::query("UPDATE import_sources SET phase='revoked' WHERE id=$1")
        .bind(source)
        .execute(&pool)
        .await
        .unwrap();
    assert!(next(&pool).await.unwrap());
    let rejected:bool=sqlx::query_scalar("SELECT phase='review' AND payload IS NULL AND module_id IS NULL FROM import_rows WHERE id=$1").bind(queue).fetch_one(&pool).await.unwrap();
    assert!(rejected);
}

fn differences(old: &Value, local: &Value, new: &Value) -> String {
    let mut details = Vec::new();
    for (key, label) in [
        ("title", "название"),
        ("summary", "анонс"),
        ("price", "цена"),
        ("category", "раздел"),
        ("body", "описание"),
    ] {
        if local[key] == new[key] {
            continue;
        }
        let origin = if old[key] == local[key] {
            "изменено в источнике"
        } else if old[key] == new[key] {
            "изменено у нас"
        } else {
            "конфликт"
        };
        details.push(format!("{label} — {origin}"));
    }
    if details.is_empty() {
        return "Карточка уже есть. Цена, раздел и тексты совпадают.".into();
    }
    format!("Без перезаписи. {}", details.join(", "))
}

#[test]
fn detects_conflicts() {
    let msg = differences(
        &json!({"price":42,"title":"a","body":"a"}),
        &json!({"price":44,"title":"b","body":"a"}),
        &json!({"price":43,"title":"a","body":"b"}),
    );
    assert!(
        msg.contains("цена — конфликт")
            && msg.contains("название — изменено у нас")
            && msg.contains("описание — изменено в источнике")
    );
}
