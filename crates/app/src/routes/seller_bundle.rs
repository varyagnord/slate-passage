// Single-transaction seller publication. No listing creation or moderation changes.
use super::*;
use crate::{routes::seller, services::media};
use std::collections::HashSet;

#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Bundle {
    slug: String,
    version: String,
    changelog: String,
    pages: Vec<Page>,
}
#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Page {
    slug: String,
    title: String,
    kind: String,
    markdown: String,
    base_sha256: String,
}
fn invalid() -> ApiError {
    ApiError(StatusCode::UNPROCESSABLE_ENTITY, "invalid_bundle")
}
fn conflict() -> ApiError {
    ApiError(StatusCode::CONFLICT, "release_or_docs_changed")
}
fn scope(t: &Token) -> Result<()> {
    if !t.allow_edit || !t.allow_releases {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "edit_and_releases_required",
        ));
    }
    Ok(())
}
fn number(s: &str) -> Result<Vec<u32>> {
    let v = s
        .split('.')
        .map(|x| x.parse::<u32>().map_err(|_| invalid()))
        .collect::<Result<Vec<_>>>()?;
    if !(3..=4).contains(&v.len())
        || v.iter().map(u32::to_string).collect::<Vec<_>>().join(".") != s
    {
        return Err(invalid());
    }
    Ok(v)
}
fn render(p: &Page) -> Result<String> {
    if p.slug.is_empty()
        || p.slug.len() > 72
        || !p
            .slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        || p.title.trim().is_empty()
        || p.title.chars().count() > 160
        || !matches!(
            p.kind.as_str(),
            "feature" | "setup" | "provider" | "troubleshooting" | "update"
        )
        || p.markdown.trim().chars().count() < 80
    {
        return Err(invalid());
    }
    let html = seller::render_doc(&p.markdown, "markdown")?;
    if !html.contains("<h2>")
        || (matches!(p.kind.as_str(), "feature" | "provider" | "setup")
            && !html.contains("src=\"/media/images/"))
        || (p.kind == "provider" && !html.contains("href=\"https://"))
    {
        return Err(invalid());
    }
    Ok(html)
}
async fn pages(tx: &mut DbTx<'_>, module: Uuid, lock: bool) -> Result<Value> {
    let sql = format!(
        "SELECT slug,jsonb_build_object('title',title,'html',content_html,'source',content_json,'published',is_published,'sort',sort_order,'parent',parent_id) FROM module_docs_pages WHERE module_id=$1 ORDER BY slug {}",
        if lock { "FOR UPDATE" } else { "" }
    );
    let rows: Vec<(String, Value)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(module)
        .fetch_all(&mut **tx)
        .await?;
    let mut result = json!({});
    for (slug, mut data) in rows {
        data["sha256"] = json!(
            Sha256::digest(data.to_string())
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        );
        result[slug] = data;
    }
    Ok(result)
}
pub(crate) async fn inspect(
    State(state): State<AppState>,
    Path((module, version)): Path<(Uuid, String)>,
    headers: HeaderMap,
) -> Result<Response> {
    number(&version)?;
    let mut tx = state.db.begin().await?;
    let t = authorize(&mut tx, &headers, module).await?;
    scope(&t)?;
    let c = card(&mut tx, &t, false).await?;
    let docs = pages(&mut tx, module, false).await?;
    let sql = format!(
        "SELECT filename,checksum,size FROM ({}) f WHERE module_id=$1 AND version=$2 ORDER BY filename",
        downloads::RELEASE_FILES
    );
    let files: Vec<(String, String, i64)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(module)
        .bind(&version)
        .fetch_all(&mut *tx)
        .await?;
    let history: String = sqlx::query_scalar("SELECT changelog_md FROM modules WHERE id=$1")
        .bind(module)
        .fetch_one(&mut *tx)
        .await?;
    let mode: String = sqlx::query_scalar("SELECT release_lab_mode($1)")
        .bind(module).fetch_one(&mut *tx).await?;
    let approvals:Vec<String>=sqlx::query_scalar("SELECT encode(request_hash,'hex') FROM release_candidates WHERE module_id=$1 AND seller_id=$2 AND version=$3 AND revision=$4 AND state='approved'
        AND id IN (SELECT id FROM cleared_release_candidates)")
        .bind(module).bind(t.seller_id).bind(&version).bind(c.revision).fetch_all(&mut *tx).await?;
    let published:Option<Uuid>=sqlx::query_scalar("SELECT id FROM release_candidates WHERE module_id=$1 AND seller_id=$2 AND version=$3 AND state='published'")
        .bind(module).bind(t.seller_id).bind(&version).fetch_optional(&mut *tx).await?;
    let verified =
        c.current_version == version && downloads::verify_current_release(&state, module).await?;
    tx.commit().await?;
    Ok(respond(
        StatusCode::OK,
        json!({"revision":c.revision,"card":c,"pages":docs,"files":files,"changelog":history,"integrity":verified,"lab_mode":mode,"approved_bundles":approvals,"published_candidate":published}),
    ))
}
async fn validate(
    tx: &mut DbTx<'_>,
    t: &Token,
    b: &Bundle,
    lock: bool,
) -> Result<Vec<(String, bool)>> {
    let module = t.module_id;
    let version = &b.version;
    if b.pages.is_empty()
        || b.pages.len() > 32
        || !(10..=8000).contains(&b.changelog.trim().chars().count())
    {
        return Err(invalid());
    }
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM module_releases WHERE module_id=$1 AND version=$2)",
    )
    .bind(module)
    .bind(version)
    .fetch_one(&mut **tx)
    .await?;
    if exists {
        return Err(conflict());
    }
    let current = pages(tx, module, lock).await?;
    let mut seen = HashSet::new();
    let mut rendered = Vec::new();
    for p in &b.pages {
        if !seen.insert(p.slug.clone()) {
            return Err(invalid());
        }
        let html = render(p)?;
        let old = &current[&p.slug];
        if old["sha256"].as_str().unwrap_or("new") != p.base_sha256
            || old["published"] == false
            || old["html"] == html
        {
            return Err(conflict());
        }
        for src in html.split("src=\"").skip(1) {
            let (id, ext) =
                media::image_location(src.split('"').next().unwrap_or("")).ok_or_else(invalid)?;
            let ok:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM media_images WHERE id=$1 AND extension=$2 AND uploaded_by=$3)").bind(id).bind(ext).bind(t.seller_id).fetch_one(&mut **tx).await?;
            if !ok {
                return Err(invalid());
            }
        }
        rendered.push((html, old.is_null()));
    }
    Ok(rendered)
}

// Screens must be reviewed before upload. Media URLs are public immediately.
// The media service deduplicates by seller and source SHA-256.
pub(crate) async fn screenshot(
    State(state): State<AppState>,
    Path((module, version)): Path<(Uuid, String)>,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<Response> {
    let mut tx = state.db.begin().await?;
    let t = authorize(&mut tx, &headers, module).await?;
    scope(&t)?;
    let c = card(&mut tx, &t, false).await?;
    revision(&headers, c.revision)?;
    if c.status != "published" || number(&version)? <= number(&c.current_version)? {
        return Err(conflict());
    }
    if headers
        .get("x-reviewed-sha256")
        .and_then(|v| v.to_str().ok())
        != Some(
            Sha256::digest(&bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
                .as_str(),
        )
        || !bytes.starts_with(b"\x89PNG\r\n\x1a\n")
    {
        return Err(invalid());
    }
    if !auth::permit(
        &mut *tx,
        "seller-doc-images",
        &t.seller_id.to_string(),
        40,
        300,
    )
    .await?
    {
        return Err(ApiError(StatusCode::TOO_MANY_REQUESTS, "rate_limit"));
    }
    tx.commit().await?;
    let image = media::import(&state, Some(t.seller_id), &bytes, false)
        .await
        .map_err(|_| invalid())?;
    Ok(respond(StatusCode::CREATED, json!(image)))
}

pub(crate) async fn preview(
    State(state): State<AppState>,
    Path((module, version)): Path<(Uuid, String)>,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<Response> {
    let mut tx = state.db.begin().await?;
    let t = authorize(&mut tx, &headers, module).await?;
    scope(&t)?;
    let c = card(&mut tx, &t, false).await?;
    revision(&headers, c.revision)?;
    let b = decode::<Bundle>(&bytes)?;
    if c.slug != b.slug
        || c.status != "published"
        || b.version != version
        || number(&version)? <= number(&c.current_version)?
    {
        return Err(conflict());
    }
    let rendered = validate(&mut tx, &t, &b, false).await?;
    tx.commit().await?;
    Ok(respond(
        StatusCode::OK,
        json!({"revision":c.revision,"version":version,"rendered":rendered}),
    ))
}

pub(crate) async fn publish(
    State(state): State<AppState>,
    Path((module, version)): Path<(Uuid, String)>,
    headers: HeaderMap,
    multipart: Multipart,
) -> Result<Response> {
    submit(state, module, version, headers, multipart, false).await
}
pub(crate) async fn candidate(
    State(state): State<AppState>,
    Path((module, version)): Path<(Uuid, String)>,
    headers: HeaderMap,
    multipart: Multipart,
) -> Result<Response> {
    submit(state, module, version, headers, multipart, true).await
}
async fn submit(
    state: AppState,
    module: Uuid,
    version: String,
    headers: HeaderMap,
    mut multipart: Multipart,
    prepare: bool,
) -> Result<Response> {
    let next = number(&version)?;
    let key = request_key(&headers)?;
    let mut tx = state.db.begin().await?;
    let t = authorize(&mut tx, &headers, module).await?;
    scope(&t)?;
    tx.commit().await?;
    let mut bundle = None;
    let mut archives = Vec::new();
    let mut digest = Sha256::new();
    let mut seen = HashSet::new();
    while let Some(field) = multipart.next_field().await.map_err(|_| invalid())? {
        let name = field.name().ok_or_else(invalid)?.to_string();
        if !seen.insert(name.clone()) {
            return Err(invalid());
        }
        let filename = field.file_name().unwrap_or("").to_string();
        let data = field.bytes().await.map_err(|_| invalid())?;
        digest.update(json!([name, filename, version]).to_string());
        digest.update(Sha256::digest(&data));
        if name == "manifest" && data.len() <= 524288 {
            bundle = Some(decode::<Bundle>(&data)?);
            continue;
        }
        let label = match name.as_str() {
            "legacy" => "OpenCart 2.3–3.x",
            "oc4" => "OpenCart 4.x",
            _ => return Err(invalid()),
        };
        if !downloads::valid_filename(&filename)
            || !data.starts_with(b"PK\x03\x04")
            || data.len() > downloads::MAX_UPLOAD
        {
            return Err(invalid());
        }
        archives.push(downloads::Archive {
            version: version.clone(),
            filename,
            bytes: data,
            label: label.into(),
        });
    }
    let b = bundle.ok_or_else(invalid)?;
    if archives.len() != 2 || archives[0].filename == archives[1].filename || b.version != version {
        return Err(invalid());
    }
    let (archives, exceptions) = tokio::task::spawn_blocking(move || {
        let mut exceptions = Vec::new();
        for archive in &archives {
            let report = crate::services::release_scanner::scan_zip_bytes(&archive.bytes);
            if !matches!(report.status.as_str(), "warning" | "clean") || report.critical_count > 0 {
                if let Some(key) = report.review_key() {
                    exceptions.push(key);
                } else {
                    return Err(ApiError(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "archive_blocked",
                    ));
                }
            }
        }
        Ok::<_, ApiError>((archives, exceptions))
    })
    .await
    .map_err(|_| invalid())??;
    let mut tx = state.db.begin().await?;
    let t = authorize(&mut tx, &headers, module).await?;
    scope(&t)?;
    let c = card(&mut tx, &t, true).await?;
    let hash = digest.finalize();
    if let Some(old) = replay(&mut tx, &t, "bundle", key, &hash).await? {
        if c.current_version != version || c.status != "published" {
            return Err(conflict());
        }
        tx.commit().await?;
        return Ok(respond(StatusCode::CREATED, old));
    }
    revision(&headers, c.revision)?;
    if c.slug != b.slug || c.status != "published" || next <= number(&c.current_version)? {
        return Err(conflict());
    }
    let mut permissions = Vec::new();
    let mut required_reviews = Vec::new();
    let mut denied = false;
    for (fingerprint, files) in exceptions {
        match crate::services::release_scanner::review_permission(
            &mut tx,
            module,
            t.seller_id,
            &version,
            &fingerprint,
            &files,
        )
        .await?
        {
            Some(pair) => {
                permissions.push(pair);
                required_reviews.push(fingerprint);
            }
            None => denied = true,
        }
    }
    if denied {
        tx.commit().await?;
        return Err(ApiError(
            StatusCode::UNPROCESSABLE_ENTITY,
            "archive_review_required",
        ));
    }
    let rendered = validate(&mut tx, &t, &b, true).await?;
    let protected = matches!(c.slug.as_str(), "strizh" | "strizh-lite");
    let lab_profile = match c.slug.as_str() {
        "strizh" => "strizh",
        "strizh-lite" => "strizh_lite",
        _ => "generic_ocmod",
    };
    let evidence_tier = if protected { "verified_deep" } else { "generic_smoke" };
    let mode: String = sqlx::query_scalar("SELECT release_lab_mode($1)")
        .bind(module).fetch_one(&mut *tx).await?;
    let mut queued_candidate_id: Option<Uuid> = None;
    if prepare || mode != "off" {
        // Per-author fairness quota: max 3 new lab candidates per hour for non-protected third-party modules
        if !protected {
            let recent_count: i64 = sqlx::query_scalar(
                "SELECT count(*)::bigint FROM release_candidates WHERE seller_id=$1 AND created_at >= now() - interval '1 hour'",
            )
            .bind(t.seller_id)
            .fetch_one(&mut *tx)
            .await?;
            if recent_count >= 3 {
                return Err(ApiError(StatusCode::TOO_MANY_REQUESTS, "lab_rate_limited"));
            }
        }
        let priority: i16 = sqlx::query_scalar(
            "SELECT CASE WHEN status='published' THEN 10::smallint ELSE 0::smallint END FROM modules WHERE id=$1",
        )
        .bind(module)
        .fetch_one(&mut *tx)
        .await?;
        let (id,phase):(Uuid,String)=sqlx::query_as(
        "INSERT INTO release_candidates(module_id,seller_id,version,previous_version,revision,request_hash,manifest,required_reviews,lab_profile,evidence_tier,priority)
         VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11) ON CONFLICT(module_id,version,request_hash,revision)
         DO UPDATE SET required_reviews=EXCLUDED.required_reviews,lab_profile=EXCLUDED.lab_profile,evidence_tier=EXCLUDED.evidence_tier,priority=GREATEST(release_candidates.priority,EXCLUDED.priority)
         RETURNING id,state")
          .bind(module).bind(t.seller_id).bind(&version).bind(&c.current_version).bind(c.revision)
          .bind(hash.as_slice()).bind(json!(&b)).bind(&required_reviews).bind(lab_profile).bind(evidence_tier).bind(priority)
          .fetch_one(&mut *tx).await?;
        // Auto-supersede older queued candidates of the same module so RED runs only the freshest build
        sqlx::query(
            "UPDATE release_candidates SET superseded_by=$2, state='reverted'
             WHERE module_id=$1 AND seller_id=$3 AND id<>$2 AND state='queued' AND background IS NULL AND superseded_by IS NULL",
        )
        .bind(module)
        .bind(id)
        .bind(t.seller_id)
        .execute(&mut *tx)
        .await?;
        for archive in &archives {
            let variant = if archive.label == "OpenCart 4.x" {
                "oc4"
            } else {
                "legacy"
            };
            sqlx::query("INSERT INTO release_inputs(candidate_id,variant,filename,sha,content) VALUES ($1,$2,$3,encode(sha256($4),'hex'),$4) ON CONFLICT DO NOTHING")
            .bind(id).bind(variant).bind(&archive.filename).bind(archive.bytes.as_ref()).execute(&mut *tx).await?;
        }
        queued_candidate_id = Some(id);
        if prepare {
            tx.commit().await?;
            return Ok(respond(
                StatusCode::ACCEPTED,
                json!({"id":id,"state":phase,"lab_mode":mode,"lab_profile":lab_profile,"evidence_tier":evidence_tier}),
            ));
        }
    }
    let require_gate = protected || matches!(mode.as_str(), "review" | "auto" | "pause");
    let candidate: Option<Uuid> = if require_gate {
        let id:Uuid=sqlx::query_scalar("SELECT id FROM release_candidates WHERE module_id=$1 AND seller_id=$2 AND version=$3 AND revision=$4 AND request_hash=$5 AND previous_version=$6
        AND id IN (SELECT id FROM publishable_release_candidates) FOR UPDATE")
            .bind(module).bind(t.seller_id).bind(&version).bind(c.revision).bind(hash.as_slice()).bind(&c.current_version)
            .fetch_optional(&mut *tx).await?.ok_or(ApiError(StatusCode::CONFLICT,"lab_approval_required"))?;
        sqlx::query("SELECT set_config('miro.candidate',$1,true)")
            .bind(id.to_string())
            .execute(&mut *tx)
            .await?;
        let old = pages(&mut tx, module, true).await?;
        sqlx::query("UPDATE release_candidates SET before_docs=$2,before_changelog=(SELECT changelog_md FROM modules WHERE id=$3) WHERE id=$1")
            .bind(id).bind(old).bind(module).execute(&mut *tx).await?;
        Some(id)
    } else if let Some(id) = queued_candidate_id {
        // Advisory background run for third-party OCMOD modules: publish immediately, RED verifies asynchronously
        sqlx::query("UPDATE release_candidates SET background='queued' WHERE id=$1 AND background IS NULL")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        Some(id)
    } else {
        None
    };
    for (p, (html, new)) in b.pages.iter().zip(rendered) {
        let source = json!({"markdown":p.markdown,"kind":p.kind,"release":version});
        let sql = if new {
            "INSERT INTO module_docs_pages(module_id,slug,title,content_html,content_json,sort_order) VALUES ($1,$2,$3,$4,$5,1000) ON CONFLICT DO NOTHING"
        } else {
            "UPDATE module_docs_pages SET title=$3,content_html=$4,content_json=content_json || $5::jsonb,updated_at=now() WHERE module_id=$1 AND slug=$2"
        };
        if sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(module)
            .bind(&p.slug)
            .bind(&p.title)
            .bind(html)
            .bind(source)
            .execute(&mut *tx)
            .await?
            .rows_affected()
            != 1
        {
            return Err(conflict());
        }
    }
    let mut ids = Vec::new();
    for a in archives {
        let (release, file) =
            downloads::store_archive(&state, &mut tx, module, t.seller_id, a).await?;
        let ok: bool = sqlx::query_scalar(
            "SELECT release_status='approved' FROM module_releases WHERE id=$1 FOR UPDATE",
        )
        .bind(release)
        .fetch_one(&mut *tx)
        .await?;
        if !ok {
            return Err(ApiError(StatusCode::CONFLICT, "moderation_required"));
        }
        for &(rule, review) in &permissions {
            crate::services::release_scanner::record_use(&mut tx, release, rule, review).await?;
        }
        ids.push(file);
    }
    sqlx::query("UPDATE modules SET current_version=$2,changelog_md=$3 || changelog_md,updated_at=now() WHERE id=$1").bind(module).bind(&version).bind(format!("## {version}\n\n{}\n\n",b.changelog.trim())).execute(&mut *tx).await?;
    let out =
        json!({"version":version,"files":ids,"revision":card(&mut tx,&t,false).await?.revision});
    if let Some(id) = candidate {
        sqlx::query(
            "UPDATE release_candidates SET state='published',published_at=now() WHERE id=$1",
        )
        .bind(id)
        .execute(&mut *tx)
        .await?;
        sqlx::query("UPDATE release_inputs SET content=NULL WHERE candidate_id=$1 AND NOT EXISTS
             (SELECT FROM release_candidates WHERE id=$1 AND background IN ('queued','running','failed'))")
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    save_result(&mut tx, &t, "bundle", key, &hash, &out).await?;
    tx.commit().await?;
    crate::services::storage_hub::wake_worker();
    state.cache.bump_catalog();
    state.cache.bump_content();
    Ok(respond(StatusCode::CREATED, out))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn version_and_docs() {
        assert!(number("4.2.12").unwrap() > number("4.2.9").unwrap());
        assert!(number("4.02.1").is_err());
        let mut p=Page{slug:"setup".into(),kind:"provider".into(),title:"Настройка".into(),base_sha256:"new".into(),markdown:"## Что включить\n\n[Кабинет](https://example.org/) Откройте настройки модуля и проверьте способ подтверждения номера.".into()};
        assert!(render(&p).is_err());
        p.markdown
            .push_str("\n\n![Настройки](/media/images/019af200-0000-7000-8000-000000000001.png)");
        assert!(render(&p).is_ok());
        p.slug = "../settings".into();
        assert!(render(&p).is_err());
    }
}

pub(crate) async fn status(
    State(state): State<AppState>,
    Path((module, version, id)): Path<(Uuid, String, Uuid)>,
    headers: HeaderMap,
) -> Result<Response> {
    let mut tx = state.db.begin().await?;
    let t = authorize(&mut tx, &headers, module).await?;
    scope(&t)?;
    let result:Value=sqlx::query_scalar("SELECT jsonb_build_object('id',id,'state',state,'background',background,'report',report,'attempts',attempts,'revision',revision) FROM release_candidates WHERE module_id=$1 AND version=$2 AND id=$3 AND seller_id=$4")
 .bind(module).bind(version).bind(id).bind(t.seller_id).fetch_optional(&mut *tx).await?.ok_or_else(conflict)?;
    tx.commit().await?;
    Ok(respond(StatusCode::OK, result))
}
pub(crate) async fn action(
    State(state): State<AppState>,
    Path((module, version, id, action)): Path<(Uuid, String, Uuid, String)>,
    headers: HeaderMap,
) -> Result<Response> {
    let mut tx = state.db.begin().await?;
    let t = authorize(&mut tx, &headers, module).await?;
    scope(&t)?;
    let c = card(&mut tx, &t, true).await?;
    revision(&headers, c.revision)?;
    if matches!(action.as_str(), "confirm" | "rollback") {
        if c.current_version != version || c.status != "published" {
            return Err(conflict());
        }
        let (previous, manifest, old, history):(String,Value,Value,String)=sqlx::query_as(
          "SELECT previous_version,manifest,before_docs,before_changelog FROM release_candidates WHERE id=$1 AND module_id=$2 AND version=$3 AND seller_id=$4 AND state='published' FOR UPDATE")
          .bind(id).bind(module).bind(&version).bind(t.seller_id).fetch_optional(&mut *tx).await?.ok_or_else(conflict)?;
        let b: Bundle = serde_json::from_value(manifest).map_err(|_| invalid())?;
        let current = pages(&mut tx, module, true).await?;
        for p in &b.pages {
            let chapter = &current[&p.slug];
            if chapter["title"] != p.title
                || chapter["source"]["markdown"] != p.markdown
                || chapter["source"]["release"] != version
                || chapter["source"]["kind"] != p.kind
                || chapter["published"] != true
                || chapter["html"] != render(p)?
            {
                return Err(conflict());
            }
        }
        if action == "confirm" {
            if !downloads::verify_current_release(&state, module).await? {
                return Err(conflict());
            }
            sqlx::query("INSERT INTO lab_delivery_checks(candidate_id,checked_by,checked_revision) VALUES($1,$2,$3) ON CONFLICT(candidate_id) DO UPDATE SET checked_at=now(),checked_by=excluded.checked_by,checked_revision=excluded.checked_revision")
             .bind(id).bind(t.id).bind(c.revision).execute(&mut *tx).await?;
        } else {
            let unchanged:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM modules m JOIN module_releases r ON m.id=r.module_id WHERE m.id=$1 AND m.changelog_md=$2 AND r.version=$3 AND r.release_status='approved' AND r.security_scan_status IN ('clean','warning'))")
              .bind(module).bind(format!("## {version}\n\n{}\n\n{history}",b.changelog.trim())).bind(&previous).fetch_one(&mut *tx).await?;
            if !unchanged {
                return Err(conflict());
            }
            for p in &b.pages {
                let prior = &old[&p.slug];
                if prior.is_null() {
                    let hidden=sqlx::query("UPDATE module_docs_pages d SET is_published=false,updated_at=now() WHERE module_id=$1 AND slug=$2 AND NOT EXISTS(SELECT FROM module_docs_pages ch WHERE ch.parent_id=d.id)")
                     .bind(module).bind(&p.slug).execute(&mut *tx).await?;
                    if hidden.rows_affected() != 1 {
                        return Err(conflict());
                    }
                } else {
                    sqlx::query("UPDATE module_docs_pages SET title=$3,content_json=$4,content_html=$5,updated_at=now() WHERE module_id=$1 AND slug=$2")
                     .bind(module).bind(&p.slug).bind(prior["title"].as_str().ok_or_else(conflict)?).bind(&prior["source"]).bind(prior["html"].as_str().ok_or_else(conflict)?).execute(&mut *tx).await?;
                }
            }
            sqlx::query("UPDATE modules SET current_version=$2,changelog_md=$3,updated_at=now() WHERE id=$1").bind(module).bind(&previous).bind(history).execute(&mut *tx).await?;
            sqlx::query("UPDATE module_releases SET release_status='revoked' WHERE module_id=$1 AND version=$2").bind(module).bind(&version).execute(&mut *tx).await?;
            sqlx::query("UPDATE release_candidates SET state='reverted' WHERE id=$1")
                .bind(id)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        state.cache.bump_catalog();
        state.cache.bump_content();
        return Ok(respond(StatusCode::OK, json!({"id":id,"action":action})));
    }
    let (before, after) = match action.as_str() {
        "retry" => ("failed", "queued"),
        "approve" => ("review", "approved"),
        _ => return Err(invalid()),
    };
    if action == "retry" {
        let n = sqlx::query("UPDATE release_candidates SET background='queued'
            WHERE module_id=$1 AND version=$2 AND id=$3 AND seller_id=$4 AND background='failed'
              AND state='published' AND attempts<5 AND version=$5 AND release_lab_mode(module_id)<>'off'")
            .bind(module).bind(&version).bind(id).bind(t.seller_id).bind(&c.current_version).execute(&mut *tx).await?;
        if n.rows_affected()==1 {
            tx.commit().await?;
            return Ok(respond(StatusCode::OK,json!({"id":id,"state":"published","background":"queued"})));
        }
    }
    let updated=sqlx::query("UPDATE release_candidates SET state=$6,approved_at=CASE WHEN $6='approved' THEN now() END WHERE module_id=$1 AND version=$2 AND id=$3 AND seller_id=$4 AND state=$5 AND revision=$7 AND ($6='approved' OR attempts<5)")
 .bind(module).bind(version).bind(id).bind(t.seller_id).bind(before).bind(after).bind(c.revision).execute(&mut *tx).await?;
    if updated.rows_affected() != 1 {
        return Err(conflict());
    }
    tx.commit().await?;
    Ok(respond(StatusCode::OK, json!({"id":id,"state":after})))
}
