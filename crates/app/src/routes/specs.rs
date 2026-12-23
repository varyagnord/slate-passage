use super::auth::{AdminSession, require_same_origin};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    state::AppState,
};
use axum::{
    Extension, Form,
    extract::State,
    http::HeaderMap,
    response::{IntoResponse, Redirect},
};
use miropencart_templates::{SpecDesk, SpecGroup};
use uuid::Uuid;

async fn load_options(db: &sqlx::PgPool, id: Option<Uuid>) -> Result<Vec<SpecGroup>, AppError> {
    let rows = if let Some(module_id) = id {
        sqlx::query_as::<_, (i64, String, String, sqlx::types::Json<Vec<(i64, String, bool)>>)>(
            "SELECT g.id,g.label,g.kind,coalesce(jsonb_agg(jsonb_build_array(o.id,o.label,coalesce(CASE g.kind
 WHEN 'cms' THEN (o.code=ANY(m.compatible_builds) OR o.label=ANY(m.compatible_builds)) WHEN 'php' THEN o.code=ANY(m.compatible_php)
 ELSE a.option_id IS NOT NULL END,false)) ORDER BY o.id) FILTER(WHERE o.id IS NOT NULL),'[]')
 FROM spec_groups g LEFT JOIN spec_options o ON o.group_id=g.id
 LEFT JOIN modules m ON m.id=$1 LEFT JOIN module_specs a ON a.module_id=m.id AND a.option_id=o.id
 GROUP BY g.id ORDER BY g.id",
        )
        .bind(module_id)
        .fetch_all(db)
        .await?
    } else {
        sqlx::query_as::<_, (i64, String, String, sqlx::types::Json<Vec<(i64, String, bool)>>)>(
            "SELECT g.id,g.label,g.kind,coalesce(jsonb_agg(jsonb_build_array(o.id,o.label,false) ORDER BY o.id) FILTER(WHERE o.id IS NOT NULL),'[]')
 FROM spec_groups g LEFT JOIN spec_options o ON o.group_id=g.id
 GROUP BY g.id ORDER BY g.id",
        )
        .fetch_all(db)
        .await?
    };
    Ok(rows
        .into_iter()
        .map(|(id, label, kind, values)| SpecGroup {
            id,
            label,
            kind,
            values: values.0,
        })
        .collect())
}

pub async fn options(state: &AppState, id: Option<Uuid>) -> Result<Vec<SpecGroup>, AppError> {
    if id.is_none() {
        let key = format!("specs:base:v{}", state.cache.catalog_epoch());
        let db = state.db.clone();
        let cached = state
            .cache
            .get_or_load(
                key,
                |groups: &Vec<SpecGroup>| {
                    let bytes: usize = groups
                        .iter()
                        .map(|g| 64 + g.label.len() + g.values.len() * 48)
                        .sum();
                    bytes.min(u32::MAX as usize) as u32
                },
                move || async move { load_options(&db, None).await },
            )
            .await?;
        return Ok((*cached).clone());
    }
    load_options(&state.db, id).await
}
pub async fn desk(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Extension(_): Extension<AdminSession>,
) -> Result<impl IntoResponse, AppError> {
    Ok(HtmlTemplate(SpecDesk {
        lang,
        groups: options(&state, None).await?,
    }))
}
#[derive(serde::Deserialize)]
pub struct Change {
    group: Option<i64>,
    label: String,
    family: Option<String>,
    code: Option<String>,
}
fn bad() -> AppError {
    AppError::BadRequest("Проверьте название, код и версию. Повторять значения нельзя.".into())
}
pub async fn add(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    headers: HeaderMap,
    Form(f): Form<Change>,
) -> Result<Redirect, AppError> {
    require_same_origin(&state, &headers)?;
    if !admin.fresh
        || (admin.user_id != super::admin_access::OWNER
            && !super::admin_modules::has_permission(&state, &admin, "modules.edit_any").await?)
    {
        return Err(AppError::Forbidden);
    }
    let label = f.label.trim();
    if label.is_empty() || label.chars().count() > 70 || label.chars().any(char::is_control) {
        return Err(bad());
    }
    let mut tx = state.db.begin().await?;
    let gid = if let Some(g) = f.group {
        let kind = sqlx::query_scalar::<_, String>("SELECT kind FROM spec_groups WHERE id=$1")
            .bind(g)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(bad)?;
        let code = if kind == "cms" {
            let code = f.code.as_deref().unwrap_or("").trim();
            let family = f.family.as_deref().unwrap_or("");
            if !(2..=28).contains(&code.len())
                || !code
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
                || !matches!(family, "opencart" | "ocstore" | "opencart_pro" | "brocart")
            {
                return Err(bad());
            }
            sqlx::query("INSERT INTO cms_builds(code,label,family,sort_order) SELECT $1,$2,$3,coalesce(max(sort_order),0)+1 FROM cms_builds ON CONFLICT DO NOTHING RETURNING code").bind(code).bind(label).bind(family).fetch_optional(&mut *tx).await?.ok_or_else(bad)?;
            code
        } else {
            if kind == "php"
                && !(label.split('.').count() == 2
                    && label.split('.').all(|x| {
                        !x.is_empty() && x.len() <= 2 && x.bytes().all(|v| v.is_ascii_digit())
                    }))
            {
                return Err(bad());
            }
            label
        };
        sqlx::query("INSERT INTO spec_options(group_id,label,code) VALUES($1,$2,$3) ON CONFLICT DO NOTHING RETURNING id").bind(g).bind(label).bind(code).fetch_optional(&mut *tx).await?.ok_or_else(bad)?;
        g
    } else {
        sqlx::query_scalar(
            "INSERT INTO spec_groups(label) VALUES($1) ON CONFLICT DO NOTHING RETURNING id",
        )
        .bind(label)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(bad)?
    };
    tx.commit().await?;
    state.cache.bump_catalog();
    tracing::info!(actor=%admin.user_id,group=gid,"spec dictionary updated");
    Ok(Redirect::to(&format!("/admin/specs#g{gid}")))
}
fn parse_spec_ids(json: &str) -> Result<Vec<i64>, AppError> {
    let mut ids: Vec<i64> = serde_json::from_str(json).map_err(|_| bad())?;
    if ids.len() > 512 {
        return Err(bad());
    }
    ids.sort_unstable();
    ids.dedup();
    Ok(ids)
}
pub async fn save(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: Uuid,
    json: &str,
) -> Result<(), AppError> {
    let ids = parse_spec_ids(json)?;
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM spec_options WHERE id=ANY($1)")
        .bind(&ids)
        .fetch_one(&mut **tx)
        .await?;
    if n as usize != ids.len() {
        return Err(bad());
    }
    sqlx::query("WITH chosen AS (SELECT o.id,o.code,g.kind FROM spec_options o JOIN spec_groups g ON g.id=o.group_id WHERE o.id=ANY($2)),
 vals AS (SELECT ARRAY(SELECT code FROM chosen WHERE kind='cms' ORDER BY id) cms,ARRAY(SELECT code FROM chosen WHERE kind='php' ORDER BY id) php)
 UPDATE modules SET compatible_builds=cms,compatible_php=php,updated_at=now() FROM vals WHERE id=$1 AND (compatible_builds,compatible_php) IS DISTINCT FROM (cms,php)").bind(id).bind(&ids).execute(&mut **tx).await?;
    sqlx::query("DELETE FROM module_specs WHERE module_id=$1 AND NOT(option_id=ANY($2))")
        .bind(id)
        .bind(&ids)
        .execute(&mut **tx)
        .await?;
    sqlx::query("INSERT INTO module_specs SELECT $1,o.id FROM spec_options o JOIN spec_groups g ON g.id=o.group_id WHERE g.kind='custom' AND o.id=ANY($2) ON CONFLICT DO NOTHING").bind(id).bind(&ids).execute(&mut **tx).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deduplicates_spec_ids_and_enforces_limit() {
        assert_eq!(parse_spec_ids("[5, 2, 5, 1, 2]").unwrap(), vec![1, 2, 5]);
        assert!(parse_spec_ids("[]").unwrap().is_empty());
        let over_limit = format!(
            "[{}]",
            (0..513).map(|n| n.to_string()).collect::<Vec<_>>().join(",")
        );
        assert!(parse_spec_ids(&over_limit).is_err());
    }
}
