use super::{auth, customer, visitor};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    state::AppState,
};
use axum::{Extension, Json, extract::State, http::HeaderMap, response::Response};
use serde_json::{Value, json};
use uuid::Uuid;
pub async fn page(Extension(ActiveLang(lang)): Extension<ActiveLang>) -> Response {
    visitor::no_store(HtmlTemplate(miropencart_templates::Favorites { lang }))
}
#[derive(Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Action {
    account: Option<Uuid>,
    op: String,
    slug: String,
    slugs: Vec<String>,
    dates: Vec<i64>,
    text: String,
    id: Option<Uuid>,
    key: Option<Uuid>,
    days: i32,
    on: bool,
    watches: Vec<String>,
    settings: Option<Value>,
}
fn bad() -> AppError {
    AppError::BadRequest("Проверьте параметры избранного".into())
}
fn reply(data: Value) -> Response {
    visitor::no_store(Json(data))
}
pub async fn api(
    State(s): State<AppState>,
    h: HeaderMap,
    Json(a): Json<Action>,
) -> Result<Response, AppError> {
    auth::require_same_origin(&s, &h)?;
    if a.slugs.len() > 500
        || a.dates.len() > 500
        || a.slugs.iter().any(|k| k.len() > 128)
        || a.slug.len()
            > if matches!(a.op.as_str(), "bookmark" | "marked") {
                512
            } else {
                128
            }
        || a.text.chars().count() > 1000
    {
        return Err(bad());
    }
    let settings: Value = sqlx::query_scalar("SELECT to_jsonb(f) FROM favorite_settings f")
        .fetch_one(&s.db)
        .await?;
    if a.op == "admin" {
        if !auth::admin_session(&s, &h)
            .await?
            .is_some_and(|x| x.user_id == super::admin_access::OWNER)
        {
            return Err(AppError::Forbidden);
        }
        if let Some(v) = a.settings {
            let flag = |k: &str| v[k].as_bool().ok_or_else(bad);
            let pct = v["min_drop"]
                .as_i64()
                .filter(|n| (1..=100).contains(n))
                .ok_or_else(bad)?;
            sqlx::query("UPDATE favorite_settings SET enabled=$1,sharing=$2,collections=$3,alerts=$4,min_drop=$5,cadence=$6,grouped=$7").bind(flag("enabled")?).bind(flag("sharing")?).bind(flag("collections")?).bind(flag("alerts")?).bind(pct as i32).bind(v["cadence"].as_i64().filter(|n|matches!(n,10|1440|10080)).ok_or_else(bad)? as i32).bind(flag("grouped")?).execute(&s.db).await?;
            return Ok(reply(json!(true)));
        }
        let rows:Vec<Value>=sqlx::query_scalar("SELECT jsonb_build_array(m.title,count(*),count(*) FILTER(WHERE EXISTS(SELECT FROM license_grants l WHERE l.module_id=f.module_id AND l.buyer_id=f.user_id AND l.created_at>f.saved_at AND l.status IN ('active','pending_domain','grace')))) FROM customer_favorites f JOIN modules m ON m.id=f.module_id GROUP BY m.id ORDER BY count(*) DESC LIMIT 100").fetch_all(&s.db).await?;
        let history: Vec<Value> = sqlx::query_scalar(include_str!("favorite_history.sql"))
            .bind(None::<Uuid>)
            .fetch_all(&s.db)
            .await?;
        return Ok(reply(
            json!({"settings":settings,"rows":rows,"history":history}),
        ));
    }
    if settings["enabled"] != true {
        return Ok(reply(json!({"disabled":true,"settings":settings})));
    }
    let collections = settings["collections"] == true;
    let sharing = settings["sharing"] == true;
    let mut uid = customer::current(&s, &h).await?.map(|x| x.id);
    if a.op == "state" {
        let keys: Vec<String> = if let Some(u) = uid {
            sqlx::query_scalar("SELECT slug FROM customer_favorites f JOIN modules m ON m.id=f.module_id WHERE f.user_id=$1 ORDER BY saved_at DESC").bind(u).fetch_all(&s.db).await?
        } else {
            vec![]
        };
        return Ok(reply(
            json!({"account":uid,"signed":uid.is_some(),"slugs":keys,"settings":settings}),
        ));
    }
    if a.account != uid {
        return Err(AppError::Forbidden);
    }
    if a.op == "marked" {
        let yes: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM reading_list WHERE user_id=$1 AND path=$2)",
        )
        .bind(uid)
        .bind(a.slug)
        .fetch_one(&s.db)
        .await?;
        return Ok(reply(json!(yes)));
    }
    if a.op == "list" {
        let mut title = None;
        let mut keys = a.slugs;
        let mut groups = vec![];
        if let Some(key) = a.key {
            if !collections || !sharing {
                return Err(AppError::NotFound);
            }
            uid = None;
            let row:(String,Vec<String>)=sqlx::query_as("SELECT c.title,ARRAY(SELECT m.slug FROM favorite_members i JOIN modules m ON m.id=i.module_id WHERE i.collection_id=c.id AND i.user_id=c.user_id AND m.status='published' ORDER BY m.title) FROM favorite_collections c WHERE share_key=$1 AND (expires_at IS NULL OR expires_at>now())").bind(key).fetch_optional(&s.db).await?.ok_or(AppError::NotFound)?;
            title = Some(row.0);
            keys = row.1;
        } else if collections && let Some(u) = uid {
            groups=sqlx::query_scalar::<_,Value>("SELECT jsonb_build_object('id',id,'title',title,'key',CASE WHEN expires_at IS NULL OR expires_at>now() THEN share_key END,'expires',expires_at) FROM favorite_collections WHERE user_id=$1 ORDER BY title").bind(u).fetch_all(&s.db).await?;
        }
        let bookmarks: Vec<(String, String)> = if let Some(u) = uid {
            sqlx::query_as(
                "SELECT path,title FROM reading_list WHERE user_id=$1 ORDER BY saved_at DESC",
            )
            .bind(u)
            .fetch_all(&s.db)
            .await?
        } else {
            vec![]
        };
        let rows: Vec<Value> = sqlx::query_scalar(include_str!("favorite_list.sql"))
            .bind(uid)
            .bind(keys)
            .fetch_all(&s.db)
            .await?;
        return Ok(reply(
            json!({"items":rows,"bookmarks":bookmarks,"groups":groups,"title":title,"settings":settings}),
        ));
    }
    let u = uid.ok_or(AppError::Unauthorized)?;
    if a.op == "seller" {
        let mut rows:Vec<Value>=sqlx::query_scalar("SELECT jsonb_build_array(m.id,m.slug,m.title,count(f.user_id),count(f.user_id) FILTER(WHERE EXISTS(SELECT FROM license_grants l WHERE l.module_id=m.id AND l.buyer_id=f.user_id AND l.created_at>f.saved_at AND l.status IN ('active','pending_domain','grace'))),m.short_summary,m.compatible_builds,module_public_unit_price(m.id,m.price_kopecks),m.cover_url,coalesce(mi.social_preview_ready,false)) FROM modules m LEFT JOIN media_images mi ON m.cover_url='/media/images/'||mi.id::text||'.'||mi.extension LEFT JOIN customer_favorites f ON f.module_id=m.id WHERE m.seller_id=$1 AND m.status='published' AND NOT m.is_demo GROUP BY m.id,mi.social_preview_ready").bind(u).fetch_all(&s.db).await?;
        for row in &mut rows {
            let url = super::catalog::social_cover(row[8].as_str(), row[9] == true);
            row[8] = json!(url);
        }
        let history: Vec<Value> = sqlx::query_scalar(include_str!("favorite_history.sql"))
            .bind(u)
            .fetch_all(&s.db)
            .await?;
        return Ok(reply(json!({"rows":rows,"history":history})));
    }
    let mut tx = s.db.begin().await?;
    sqlx::query("SELECT id FROM users WHERE id=$1 AND NOT is_anonymized FOR UPDATE")
        .bind(u)
        .fetch_one(&mut *tx)
        .await?;
    match a.op.as_str() {
        "campaign" if sharing => {
            let name = a.text.trim();
            if name.is_empty() || name.chars().count() > 64 || name.chars().any(char::is_control) {
                return Err(bad());
            }
            let id:Uuid=sqlx::query_scalar("INSERT INTO favorite_campaign(module_id,seller_id,name)
            SELECT id,seller_id,$3 FROM modules WHERE id=$2 AND seller_id=$1 AND status='published' AND NOT is_demo
            AND ((SELECT count(*) FROM favorite_campaign WHERE module_id=$2 AND seller_id=$1)<50
            OR EXISTS(SELECT FROM favorite_campaign WHERE module_id=$2 AND seller_id=$1 AND name=$3))
            ON CONFLICT(module_id,seller_id,name) DO UPDATE SET name=excluded.name RETURNING id")
            .bind(u).bind(a.id.ok_or_else(bad)?).bind(name).fetch_optional(&mut *tx).await?.ok_or_else(bad)?;
            tx.commit().await?;
            return Ok(reply(json!(id)));
        }
        "bookmark" => {
            let path = a.slug.as_str();
            let rest = path.trim_start_matches('/');
            let mut pieces = rest.split('/');
            let section = pieces.next().unwrap_or_default();
            if !matches!(section, "news" | "blog" | "forum" | "exchange" | "docs")
                || !path.starts_with('/')
                || path.starts_with("//")
                || !rest.contains('/')
                || !path
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"/_-".contains(&c))
                || a.text.is_empty()
                || a.text.chars().count() > 256
            {
                return Err(bad());
            }
            if a.on {
                sqlx::query("INSERT INTO reading_list(user_id,path,title) SELECT $1,$2,$3 WHERE (SELECT count(*) FROM reading_list WHERE user_id=$1)<500 ON CONFLICT DO NOTHING").bind(u).bind(path).bind(a.text).execute(&mut *tx).await?;
            } else {
                sqlx::query("DELETE FROM reading_list WHERE user_id=$1 AND path=$2")
                    .bind(u)
                    .bind(path)
                    .execute(&mut *tx)
                    .await?;
            }
        }

        "add" => {
            let n=sqlx::query("INSERT INTO customer_favorites(user_id,module_id,price,version,saved_at) SELECT $1,id,module_public_unit_price(id,price_kopecks),current_version,coalesce(to_timestamp(CASE WHEN d BETWEEN 1577836800000 AND extract(epoch FROM now())*1000 THEN d/1000.0 END),now()) FROM modules JOIN unnest($2::text[],$3::bigint[]) AS k(sk,d) ON sk=slug WHERE status='published' AND NOT is_demo ON CONFLICT DO NOTHING").bind(u).bind(&a.slugs).bind(&a.dates).execute(&mut *tx).await?.rows_affected();
            let count: i64 =
                sqlx::query_scalar("SELECT count(*) FROM customer_favorites WHERE user_id=$1")
                    .bind(u)
                    .fetch_one(&mut *tx)
                    .await?;
            if count > 500 {
                return Err(AppError::BadRequest(
                    "Лимит избранного — 500 модулей".into(),
                ));
            }
            if n==0&&a.slugs.len()==1&&!sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM customer_favorites f JOIN modules m ON m.id=f.module_id WHERE user_id=$1 AND slug=$2)").bind(u).bind(&a.slugs[0]).fetch_one(&mut *tx).await?{return Err(AppError::NotFound)}
        }
        "remove" => {
            sqlx::query("DELETE FROM customer_favorites WHERE user_id=$1 AND module_id=(SELECT id FROM modules WHERE slug=$2)").bind(u).bind(a.slug).execute(&mut *tx).await?;
        }
        "note" => {
            sqlx::query("UPDATE customer_favorites SET note=$3 WHERE user_id=$1 AND module_id=(SELECT id FROM modules WHERE slug=$2)").bind(u).bind(a.slug).bind(a.text).execute(&mut *tx).await?;
        }
        "watch" if settings["alerts"] == true => {
            if !matches!(a.days, 0 | 10 | 1440 | 10080)
                || a.watches.len() > 6
                || a.watches.iter().any(|w| {
                    !matches!(w.as_str(), "price" | "version" | "available")
                        && !((w.starts_with("oc:") || w.starts_with("php:")) && w.len() < 40)
                })
            {
                return Err(bad());
            }
            sqlx::query("UPDATE customer_favorites f SET watches=$3,watch_id=gen_random_uuid(),seen=favorite_snapshot(m),cadence=$4,check_at=date_bin(make_interval(mins=>$5),now(),timestamptz '2000-01-01')+make_interval(mins=>$5) FROM modules m WHERE f.module_id=m.id AND f.user_id=$1 AND m.slug=$2").bind(u).bind(a.slug).bind(a.watches).bind(a.days.max(10)).bind(a.days.max(settings["cadence"].as_i64().unwrap_or(10) as i32)).execute(&mut *tx).await?;
        }
        "create" if collections && (1..=96).contains(&a.text.trim().chars().count()) => {
            let id:Uuid=sqlx::query_scalar("INSERT INTO favorite_collections(user_id,title) SELECT $1,$2 WHERE (SELECT count(*) FROM favorite_collections WHERE user_id=$1)<50 RETURNING id").bind(u).bind(a.text.trim()).fetch_optional(&mut *tx).await?.ok_or_else(bad)?;
            tx.commit().await?;
            s.chat_hub.publish_user_live(
                u,
                crate::services::chat_hub::UserLiveEvent::FavoritesChanged,
            );
            return Ok(reply(json!(id)));
        }
        "delete" | "share" if collections => {
            let id = a.id.ok_or_else(bad)?;
            if a.op == "delete" {
                sqlx::query("DELETE FROM favorite_collections WHERE user_id=$1 AND id=$2")
                    .bind(u)
                    .bind(id)
                    .execute(&mut *tx)
                    .await?;
            } else {
                if a.on && (!sharing || ![0, 7, 30].contains(&a.days)) {
                    return Err(bad());
                }
                sqlx::query("UPDATE favorite_collections SET share_key=CASE WHEN $3 THEN gen_random_uuid() END,expires_at=now()+make_interval(days=>nullif($4,0)) WHERE user_id=$1 AND id=$2").bind(u).bind(id).bind(a.on).bind(a.days).execute(&mut *tx).await?;
            }
        }
        "member" if collections => {
            let id = a.id.ok_or_else(bad)?;
            let sql = if a.on {
                "INSERT INTO favorite_members SELECT f.user_id,c.id,f.module_id FROM favorite_collections c JOIN customer_favorites f USING(user_id) JOIN modules m ON m.id=f.module_id WHERE c.user_id=$1 AND c.id=$2 AND m.slug=$3 ON CONFLICT DO NOTHING"
            } else {
                "DELETE FROM favorite_members WHERE user_id=$1 AND collection_id=$2 AND module_id=(SELECT id FROM modules WHERE slug=$3)"
            };
            sqlx::query(sql)
                .bind(u)
                .bind(id)
                .bind(a.slug)
                .execute(&mut *tx)
                .await?;
        }
        _ => return Err(bad()),
    }
    tx.commit().await?;
    s.chat_hub.publish_user_live(
        u,
        crate::services::chat_hub::UserLiveEvent::FavoritesChanged,
    );
    Ok(reply(json!(true)))
}

async fn notify(s: &AppState) -> Result<(), sqlx::Error> {
    use crate::services::notifications_hub::{NotifyCategory, dispatch_user};
    type Change = (
        Uuid,
        Uuid,
        String,
        String,
        Value,
        Value,
        Vec<String>,
        Uuid,
        String,
        bool,
        String,
    );
    let changes: Vec<Change> = sqlx::query_as(include_str!("favorite_watch.sql"))
        .fetch_all(&s.db)
        .await?;
    let mut groups = std::collections::BTreeMap::new();
    #[derive(serde::Serialize)]
    struct Ack {
        user_id: Uuid,
        module_id: Uuid,
        snapshot: Value,
        previous: Value,
        watches: Vec<String>,
        watch_id: Uuid,
    }
    let mut delivered = Vec::with_capacity(changes.len());
    for change in changes {
        let single = !change.9 || change.8.is_empty();
        groups
            .entry((change.0, single.then_some(change.1)))
            .or_insert_with(Vec::new)
            .push(change);
    }
    for ((user, _), mut batch) in groups {
        batch.sort_by_key(|x| x.1);
        let first = &batch[0];
        if !first.8.is_empty() {
            let tr =
                |label: &'static str| miropencart_templates::locale::translate(&first.10, label);
            let describe = |text: &str| {
                text.split(" · ")
                    .map(|part| match part.strip_prefix("Версия ") {
                        Some(v) => format!("{} {v}", tr("Версия")),
                        None => {
                            miropencart_templates::locale::translate(&first.10, part).to_owned()
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(" · ")
            };
            let (reason, title, path) = if batch.len() == 1 {
                (
                    describe(&first.8),
                    first.2.clone(),
                    format!("/module/{}", first.3),
                )
            } else {
                (
                    format!("{} · {}", tr("Избранное"), batch.len()),
                    batch
                        .iter()
                        .take(3)
                        .map(|x| format!("{} — {}", x.2, describe(&x.8)))
                        .collect::<Vec<_>>()
                        .join(" · ")
                        .chars()
                        .take(240)
                        .collect(),
                    "/favorites".to_owned(),
                )
            };
            let key = format!("favorite:{}:{}", first.1, first.7);
            dispatch_user(
                s,
                user,
                NotifyCategory::ModuleUpdates,
                "info",
                &reason,
                &title,
                &path,
                Some(&key),
                "normal",
                "favorite",
            )
            .await;
            if !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM user_notifications WHERE user_id=$1 AND dedupe_key=$2)",
            )
            .bind(user)
            .bind(key)
            .fetch_one(&s.db)
            .await?
            {
                continue;
            }
        }
        for (_, module_id, _, _, snapshot, previous, watches, watch_id, _, _, _) in batch {
            delivered.push(Ack { user_id: user, module_id, snapshot, previous, watches, watch_id });
        }
    }
    if !delivered.is_empty() {
        sqlx::query(include_str!("favorite_ack.sql"))
            .bind(sqlx::types::Json(delivered))
            .execute(&s.db)
            .await?;
    }
    Ok(())
}

pub async fn worker(s: AppState) {
    let mut tick = 0;
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        if let Err(e) = notify(&s).await {
            tracing::warn!(error=%e,"favorites notifications")
        }
        if tick == 0
            && let Err(e) = graph(&s).await
        {
            tracing::warn!(error=%e,"favorites graph")
        }
        tick = (tick + 1) % 360;
    }
}
async fn graph(s: &AppState) -> Result<(), sqlx::Error> {
    let mut tx = s.db.begin().await?;
    if !sqlx::query_scalar::<_, bool>("SELECT pg_try_advisory_xact_lock(24000175)")
        .fetch_one(&mut *tx)
        .await?
    {
        return Ok(());
    }
    sqlx::query("SET LOCAL statement_timeout='5s'")
        .execute(&mut *tx)
        .await?;
    sqlx::query(include_str!("favorite_graph.sql"))
        .execute(&mut *tx)
        .await?;
    tx.commit().await
}
