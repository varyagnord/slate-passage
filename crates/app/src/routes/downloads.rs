use std::io;

use axum::{
    body::{Body, Bytes},
    extract::{Extension, Multipart, Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use miropencart_templates::DownloadView;
use sha2::{Digest, Sha256};
use tokio::{
    fs,
    io::{AsyncReadExt, AsyncWriteExt},
};
use uuid::Uuid;

use super::{
    auth::{AdminSession, require_same_origin},
    customer, seller_products, visitor,
};
use crate::{error::AppError, state::AppState};

pub const MAX_UPLOAD: usize = 32 * 1024 * 1024;

#[derive(sqlx::FromRow)]
struct ReleaseFile {
    id: Uuid,
    version: String,
    label: String,
    storage_key: String,
    filename: String,
    size: i64,
    checksum: String,
}

pub(super) const RELEASE_FILES: &str = "
    SELECT f.id,r.module_id,r.version,f.label,f.storage_key,f.filename,
           f.file_size_bytes AS size,f.sha256_hex AS checksum,r.created_at
    FROM module_release_files f JOIN module_releases r ON r.id=f.release_id
    UNION ALL
    SELECT r.id,r.module_id,r.version,'Установщик',r.storage_key,
           regexp_replace(r.storage_key,'^.*/',''),r.file_size_bytes,r.sha256_hex,r.created_at
    FROM module_releases r WHERE NOT EXISTS (SELECT 1 FROM module_release_files f WHERE f.release_id=r.id)
";

const APPROVED_RELEASE_FILES: &str = "
    SELECT f.id,r.module_id,r.version,f.label,f.storage_key,f.filename,
           f.file_size_bytes AS size,f.sha256_hex AS checksum,r.available_since AS created_at
    FROM module_release_files f JOIN module_releases r ON r.id=f.release_id
    WHERE r.release_status = 'approved' AND r.security_scan_status<>'blocked'
    UNION ALL
    SELECT r.id,r.module_id,r.version,'Установщик',r.storage_key,
           regexp_replace(r.storage_key,'^.*/',''),r.file_size_bytes,r.sha256_hex,r.available_since AS created_at
    FROM module_releases r
    WHERE r.release_status = 'approved' AND r.security_scan_status<>'blocked'
      AND NOT EXISTS (SELECT 1 FROM module_release_files f WHERE f.release_id=r.id)
";

static ZIP_LIMIT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

fn archive_size(bytes: i64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1048576 {
        format!("{} KiB", (bytes + 1023) / 1024)
    } else {
        format!("{:.1} MiB", bytes as f64 / 1048576.)
    }
}

async fn installers(
    state: &AppState,
    file: &ReleaseFile,
) -> Vec<crate::services::release_scanner::Package> {
    use crate::services::release_scanner::{Package, packages};
    use moka::future::Cache;
    use std::sync::LazyLock;
    static SLOTS: LazyLock<Cache<String, Vec<Package>>> =
        LazyLock::new(|| Cache::builder().max_capacity(1024).build());
    if file.filename.ends_with(".ocmod.zip") || file.size > MAX_UPLOAD as i64 {
        return Vec::new();
    }
    // Only the verified manifest is shared, never customer data, archive bytes or keys.
    SLOTS
        .try_get_with(file.checksum.clone(), async {
            let permit = ZIP_LIMIT.acquire().await.map_err(|_| ())?;
            let bytes = crate::services::storage_hub::read_release_bytes(
                state,
                &file.storage_key,
                file.size,
                &file.checksum,
            )
            .await
            .ok_or(())?;
            tokio::task::spawn_blocking(move || {
                let _guard = permit;
                packages(&bytes)
            })
            .await
            .map_err(|_| ())
        })
        .await
        .unwrap_or_default()
}

pub(super) async fn purchase_window(
    state: &AppState,
    module: Uuid,
    buyer: Option<Uuid>,
    paid: bool,
    original: bool,
) -> Result<
    (
        miropencart_templates::PurchaseTerms,
        miropencart_templates::PurchaseWindow,
    ),
    AppError,
> {
    use miropencart_templates::{PurchaseTerms, PurchaseWindow};
    if !paid {
        return Ok(Default::default());
    }
    let (update_months,support_months,owned,expired,updates,support,legacy,changes):
        (i16,i16,bool,bool,String,String,bool,sqlx::types::Json<Vec<(String,String,String)>>)=
        sqlx::query_as("SELECT coalesce(m.update_months,0::smallint),m.support_months,
            a.item IS NOT NULL, coalesce(a.updates_until<=now(),false),
            coalesce(to_char(a.updates_until AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI'),''),
            coalesce(to_char(a.support_until AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI'),''),
            a.included_support IS NULL,
            CASE WHEN a.updates_until<=now() THEN coalesce((
              SELECT jsonb_agg(jsonb_build_array(r.version,
                 to_char(r.available_since AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY'),
                 CASE WHEN $3 THEN r.changelog_md ELSE '' END) ORDER BY r.available_since DESC,r.id)
              FROM module_releases r WHERE r.module_id=m.id AND r.release_status='approved' AND r.security_scan_status<>'blocked'
                AND r.available_since>=a.updates_until), '[]'::jsonb) ELSE '[]'::jsonb END
          FROM modules m LEFT JOIN LATERAL purchase_access(m.id,$2) a ON true WHERE m.id=$1")
          .bind(module).bind(buyer).bind(original).fetch_one(&state.db).await?;
    let changes = changes
        .0
        .into_iter()
        .map(|(version, date, md)| {
            // Changelogs are authored content. Only render visible text, escaped by Askama.
            let text = pulldown_cmark::Parser::new(&md)
                .filter_map(|e| match e {
                    pulldown_cmark::Event::Text(s) | pulldown_cmark::Event::Code(s) => Some(s),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join(" ");
            (version, date, text)
        })
        .collect();
    Ok((
        PurchaseTerms {
            update_months,
            support_months,
        },
        PurchaseWindow {
            owned,
            expired,
            updates,
            support,
            legacy,
            changes,
        },
    ))
}

pub(super) fn group_versions(
    files: Vec<DownloadView>,
) -> Vec<miropencart_templates::DownloadGroup> {
    use miropencart_templates::DownloadGroup;
    let mut groups = Vec::<DownloadGroup>::new();
    for file in files {
        if let Some(group) = groups.last_mut().filter(|g| g.version == file.version) {
            group.files.push(file);
        } else {
            groups.push(DownloadGroup {
                version: file.version.clone(),
                files: vec![file],
            });
        }
    }
    groups
}

pub async fn available(
    state: &AppState,
    module: Uuid,
    free: bool,
    buyer: Option<Uuid>,
) -> Result<Vec<DownloadView>, AppError> {
    if !free && buyer.is_none() {
        return Ok(Vec::new());
    }
    Ok(available_for_modules(state, &[module], buyer)
        .await?
        .remove(&module)
        .unwrap_or_default())
}

/// Callers select only modules the visitor may download. The download route
/// always validates ownership again at the time of the request.
pub(super) async fn available_for_modules(
    state: &AppState,
    modules: &[Uuid],
    buyer: Option<Uuid>,
) -> Result<std::collections::HashMap<Uuid, Vec<DownloadView>>, AppError> {
    use futures_util::{StreamExt, stream};
    #[derive(sqlx::FromRow)]
    struct LibraryFile {
        module_id: Uuid,
        slug: String,
        #[sqlx(flatten)]
        file: ReleaseFile,
    }
    let mut links = std::collections::HashMap::new();
    if modules.is_empty() {
        return Ok(links);
    }
    let sql = format!("SELECT m.id AS module_id,m.slug,f.* FROM modules m
        LEFT JOIN LATERAL purchase_access(m.id,$2) a ON NOT m.is_free
        CROSS JOIN LATERAL (SELECT id,version,label,storage_key,filename,size,checksum,created_at FROM ({APPROVED_RELEASE_FILES}) files
        WHERE module_id=m.id AND (m.is_free OR created_at<a.updates_until) ORDER BY created_at DESC,version DESC,label,id) f
        WHERE m.id=ANY($1) ORDER BY m.id,f.created_at DESC,f.version DESC,f.label,f.id");
    let files: Vec<LibraryFile> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(modules)
        .bind(buyer)
        .fetch_all(&state.db)
        .await?;
    let mut checked = stream::iter(files)
        .map(|row| async move {
            let file = row.file;
            storage_metadata(state, &file).await?;
            let href = format!("/module/{}/download/{}", row.slug, file.id);
            let mut files = Vec::new();
            for pack in installers(state, &file).await {
                files.push(DownloadView {
                    href: format!("{href}?package={}", pack.code),
                    label: format!("OpenCart {}", pack.build),
                    version: file.version.clone(),
                    filename: pack.filename,
                    size_bytes: pack.size,
                    size: archive_size(pack.size),
                });
            }
            files.push(DownloadView {
                href,
                label: if files.is_empty() {
                    file.label
                } else {
                    "Полный комплект".into()
                },
                version: file.version,
                filename: file.filename,
                size_bytes: file.size,
                size: archive_size(file.size),
            });
            Some((row.module_id, files))
        })
        .buffered(8);
    while let Some(row) = checked.next().await {
        if let Some((id, files)) = row {
            links.entry(id).or_insert_with(Vec::new).extend(files);
        }
    }
    Ok(links)
}

pub(super) async fn entitled(
    state: &AppState,
    module: Uuid,
    buyer: Option<Uuid>,
) -> sqlx::Result<Option<Uuid>> {
    let Some(buyer) = buyer else {
        return Ok(None);
    };
    sqlx::query_scalar("SELECT item FROM purchase_access($1,$2)")
        .bind(module)
        .bind(buyer)
        .fetch_optional(&state.db)
        .await
}

async fn storage_metadata(
    state: &AppState,
    file: &ReleaseFile,
) -> Option<crate::services::storage_hub::ReleaseFetch> {
    if file.size <= 0
        || !valid_filename(&file.filename)
        || file.checksum.len() != 64
        || !file.checksum.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return None;
    }
    crate::services::storage_hub::release_available(state, &file.storage_key, file.size).await
}

pub(super) async fn verify_current_release(state: &AppState, id: Uuid) -> Result<bool, AppError> {
    let sql=format!("SELECT f.id,f.version,f.label,f.storage_key,f.filename,f.size,f.checksum
        FROM ({APPROVED_RELEASE_FILES}) f JOIN modules m ON m.id=f.module_id AND m.current_version=f.version
        WHERE f.module_id=$1");
    let files: Vec<ReleaseFile> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_all(&state.db)
        .await?;
    if files.is_empty() {
        return Ok(false);
    }
    for file in files {
        let Some(fetch) = storage_metadata(state, &file).await else {
            return Ok(false);
        };
        match fetch {
            crate::services::storage_hub::ReleaseFetch::Local(path) => {
                let mut archive = fs::File::open(path).await.map_err(anyhow::Error::from)?;
                let mut hasher = Sha256::new();
                let mut block = vec![0; 65536];
                loop {
                    let count = archive
                        .read(&mut block)
                        .await
                        .map_err(anyhow::Error::from)?;
                    if count == 0 {
                        break;
                    }
                    hasher.update(&block[..count]);
                }
                let checksum: String = hasher
                    .finalize()
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect();
                if !checksum.eq_ignore_ascii_case(&file.checksum) {
                    return Ok(false);
                }
            }
            crate::services::storage_hub::ReleaseFetch::S3Target(_, _) => {
                if crate::services::storage_hub::read_release_bytes(
                    state,
                    &file.storage_key,
                    file.size,
                    &file.checksum,
                )
                .await
                .is_none()
                {
                    return Ok(false);
                }
            }
        }
    }
    Ok(true)
}

// Recheck both the purchase and the release after preparing bytes, in the same
// transaction as the issue log. Closed smoke purchases do not count as sales.
async fn record_paid_issue(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    item: Uuid,
    version: &str,
) -> Result<bool, AppError> {
    let smoke: Option<bool> = sqlx::query_scalar("UPDATE order_items i SET downloads_count=downloads_count+1,first_downloaded_at=coalesce(first_downloaded_at,now()),last_downloaded_version=$2
                FROM orders o WHERE i.id=$1 AND o.id=i.order_id AND i.refunded_by IS NULL AND o.status='paid'
                AND EXISTS (SELECT FROM purchase_access(i.module_id,o.buyer_id) a JOIN module_releases r
                 ON r.module_id=i.module_id AND r.version=$2 AND r.release_status='approved' AND r.security_scan_status<>'blocked'
                 WHERE a.item=i.id AND r.available_since<a.updates_until)
                RETURNING coalesce((SELECT smoke FROM cloudpayments_orders WHERE order_id=o.id),false)")
                .bind(item).bind(version).fetch_optional(&mut **tx).await?;
    Ok(!smoke.ok_or(AppError::NotFound)?)
}

#[derive(serde::Deserialize)]
pub struct DownloadQuery {
    package: Option<String>,
}

pub async fn download(
    axum::extract::Query(params): axum::extract::Query<DownloadQuery>,
    State(state): State<AppState>,
    Path((slug, id)): Path<(String, Uuid)>,
    method: axum::http::Method,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let buyer = customer::current(&state, &headers)
        .await?
        .map(|user| user.id);
    let (module, free, seller, commercial, watermark_enabled): (Uuid, bool, Uuid, bool, bool) = sqlx::query_as(
        "SELECT id,is_free,seller_id,NOT is_demo AND status<>'draft',watermark_enabled FROM modules m WHERE slug=$1 AND (status='published' OR (status='archived' AND public_archive AND NOT is_free) OR
         (status='draft' AND NOT is_free AND EXISTS (
            SELECT 1 FROM order_items i JOIN orders o ON o.id=i.order_id
            JOIN cloudpayments_orders p ON p.order_id=o.id
            WHERE i.module_id=m.id AND o.buyer_id=$2 AND i.refunded_by IS NULL AND o.status='paid' AND p.smoke AND NOT p.is_test
         )))",
    ).bind(slug).bind(buyer).fetch_optional(&state.db).await?.ok_or(AppError::NotFound)?;
    let sql = format!(
        "SELECT f.id,f.version,f.label,f.storage_key,f.filename,f.size,f.checksum,a.item
         FROM ({APPROVED_RELEASE_FILES}) f LEFT JOIN purchase_access($1,$3) a ON NOT $4
         WHERE f.module_id=$1 AND f.id=$2 AND ($4 OR f.created_at<a.updates_until)"
    );
    #[derive(sqlx::FromRow)]
    struct AccessFile {
        #[sqlx(flatten)]
        file: ReleaseFile,
        item: Option<Uuid>,
    }
    let AccessFile {
        mut file,
        item: entitlement,
    } = sqlx::query_as::<_, AccessFile>(sqlx::AssertSqlSafe(sql))
        .bind(module)
        .bind(id)
        .bind(buyer)
        .bind(free)
        .fetch_optional(&state.db)
        .await?
        .ok_or(AppError::NotFound)?;
    let missing =
        || AppError::Classified(StatusCode::NOT_FOUND, "Ресурс не найден", "release_missing");
    let fetch = storage_metadata(&state, &file).await.ok_or_else(missing)?;
    let mut selected = None;
    let mut slot_guard = None;
    if let Some(code) = params.package.as_ref() {
        if file.filename.ends_with(".ocmod.zip") || file.size > MAX_UPLOAD as i64 || code.len() > 6
        {
            return Err(AppError::NotFound);
        }
        let guard = ZIP_LIMIT.acquire().await.map_err(anyhow::Error::from)?;
        let bytes = crate::services::storage_hub::read_release_bytes(
            &state,
            &file.storage_key,
            file.size,
            &file.checksum,
        )
        .await
        .ok_or_else(missing)?;
        let code = code.clone();
        let (pack, data) = tokio::task::spawn_blocking(move || {
            crate::services::release_scanner::package(&bytes, &code)
        })
        .await
        .map_err(anyhow::Error::from)?
        .ok_or(AppError::NotFound)?;
        file.label = format!("OpenCart {}", pack.build);
        file.filename = pack.filename;
        file.size = pack.size;
        selected = Some(data);
        slot_guard = Some(guard);
    }
    let safe_filename = file.filename.as_str(); // storage_metadata / package_slots enforce ASCII ZIP basenames.
    let wm_active_key = if !free && buyer.is_some() {
        let rt = crate::services::archive_watermark::load_runtime_cached(&state).await?;
        if watermark_enabled || rt.enforce_all_paid {
            if rt.active_key.is_none() {
                tracing::error!(module = %module, "required watermark key unavailable");
                return Err(AppError::Classified(
                    axum::http::StatusCode::SERVICE_UNAVAILABLE,
                    "Сейчас не удалось подготовить защищённую копию. Повторите скачивание позже.",
                    "watermark_unavailable",
                ));
            }
            rt.active_key
        } else {
            None
        }
    } else {
        None
    };
    let mut content_len = file.size;
    let body = if method == axum::http::Method::HEAD && wm_active_key.is_none() {
        Body::empty()
    } else if let (Some(buyer_id), Some(active_key)) = (buyer, wm_active_key) {
        let permit = match slot_guard {
            Some(guard) => guard,
            None => ZIP_LIMIT.acquire().await.map_err(anyhow::Error::from)?,
        };
        if file.size > MAX_UPLOAD as i64 {
            return Err(missing());
        }
        let raw_bytes = match selected {
            Some(package) => package,
            None => crate::services::storage_hub::read_release_bytes(
                &state,
                &file.storage_key,
                file.size,
                &file.checksum,
            )
            .await
            .ok_or_else(missing)?,
        };
        let (final_bytes, meta) = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            crate::services::archive_watermark::watermark_zip_bytes_with_key(
                &raw_bytes,
                module,
                &active_key,
            )
        })
        .await
        .map_err(anyhow::Error::from)??;
        if params.package.is_some() && meta.channels_mask != 15 {
            return Err(AppError::Classified(
                StatusCode::SERVICE_UNAVAILABLE,
                "Не удалось защитить установщик.",
                "package_protection",
            ));
        }
        content_len = final_bytes.len() as i64;
        if method == axum::http::Method::HEAD {
            Body::empty()
        } else {
            let mut tx = state.db.begin().await?;
            let mut include = commercial;
            if let Some(item) = entitlement {
                include &= record_paid_issue(&mut tx, item, &file.version).await?;
            }
            let issue_id = Uuid::now_v7();
            if include {
                sqlx::query("INSERT INTO module_file_issues(id,module_id,seller_id,file_id,version,label,free) VALUES($1,$2,$3,$4,$5,$6,$7)")
                .bind(issue_id).bind(module).bind(seller).bind(file.id).bind(&file.version).bind(&file.label).bind(free).execute(&mut *tx).await?;
            }
            {
                let order_id: Option<Uuid> = if let Some(item) = entitlement {
                    sqlx::query_scalar("SELECT order_id FROM order_items WHERE id = $1")
                        .bind(item)
                        .fetch_optional(&mut *tx)
                        .await?
                } else {
                    None
                };
                let _ = sqlx::query(
                "INSERT INTO archive_watermark_issues
                    (issue_token_hex, tardos_codeword_hex, order_item_id, order_id, buyer_id, module_id,
                     seller_id, release_file_id, version, channels_mask, chaff_seed_hex, watermarked_sha256,package_code)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)",
            )
            .bind(&meta.issue_token_hex)
            .bind(&meta.tardos_codeword_hex)
            .bind(entitlement)
            .bind(order_id)
            .bind(buyer_id)
            .bind(module)
            .bind(seller)
            .bind(file.id)
            .bind(&file.version)
            .bind(meta.channels_mask)
            .bind(&meta.chaff_seed_hex)
            .bind(&meta.watermarked_sha256)
            .bind(params.package.as_deref())
            .execute(&mut *tx)
            .await?;
            }
            tx.commit().await?;
            Body::from(final_bytes)
        }
    } else {
        let redirect_url = crate::services::storage_hub::release_redirect_url(
            &state,
            &file.storage_key,
            safe_filename,
        )
        .await;
        enum ReadyStream {
            Redirect(String),
            Local(fs::File, Vec<u8>),
            Remote(Body),
        }
        let prepared = if let Some(bytes) = selected {
            ReadyStream::Remote(Body::from(bytes))
        } else if let Some(url) = redirect_url {
            ReadyStream::Redirect(url)
        } else {
            match fetch {
                crate::services::storage_hub::ReleaseFetch::Local(path) => {
                    let mut opened = fs::File::open(path).await.map_err(|_| missing())?;
                    let mut first = vec![0; 65536];
                    let count = opened.read(&mut first).await.map_err(|_| missing())?;
                    if count == 0 {
                        return Err(missing());
                    }
                    first.truncate(count);
                    ReadyStream::Local(opened, first)
                }
                crate::services::storage_hub::ReleaseFetch::S3Target(target, obj_key) => {
                    let s3_resp = crate::services::storage_hub::s3_get_stream(&target, &obj_key)
                        .await
                        .map_err(|_| missing())?;
                    ReadyStream::Remote(s3_resp.into_body())
                }
            }
        };
        let mut tx = state.db.begin().await?;
        let mut include = commercial;
        if let Some(item) = entitlement {
            include &= record_paid_issue(&mut tx, item, &file.version).await?;
        }
        let issue_id = Uuid::now_v7();
        if include {
            sqlx::query("INSERT INTO module_file_issues(id,module_id,seller_id,file_id,version,label,free) VALUES($1,$2,$3,$4,$5,$6,$7)")
                .bind(issue_id).bind(module).bind(seller).bind(file.id).bind(&file.version).bind(&file.label).bind(free).execute(&mut *tx).await?;
            if free && let Some(buyer) = buyer {
                sqlx::query("INSERT INTO buyer_free_modules(buyer_id,module_id,last_version) VALUES($1,$2,$3)
                    ON CONFLICT(buyer_id,module_id) DO UPDATE SET last_issued=excluded.last_issued,last_version=excluded.last_version")
                    .bind(buyer).bind(module).bind(&file.version).execute(&mut *tx).await?;
            }
        }
        tx.commit().await?;
        if free
            && include
            && let Ok(Some(visitor)) = super::promotion::visitor(&state, &headers).await
        {
            let _ = crate::services::promotion::measurement::free_issue(
                &state, visitor, module, issue_id,
            )
            .await;
        }
        match prepared {
            ReadyStream::Redirect(url) => {
                return Ok(visitor::no_store(axum::response::Redirect::temporary(&url)));
            }
            ReadyStream::Local(opened, first) => {
                use futures_util::StreamExt;
                let head =
                    futures_util::stream::once(
                        async move { Ok::<_, io::Error>(Bytes::from(first)) },
                    );
                let tail = futures_util::stream::try_unfold(opened, |mut file| async move {
                    let mut bytes = vec![0; 65536];
                    let n = file.read(&mut bytes).await?;
                    bytes.truncate(n);
                    Ok::<_, io::Error>((n != 0).then_some((Bytes::from(bytes), file)))
                });
                Body::from_stream(head.chain(tail))
            }
            ReadyStream::Remote(remote_body) => remote_body,
        }
    };
    let response = visitor::no_store((
        [
            (header::CONTENT_TYPE, "application/zip".into()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{safe_filename}\""),
            ),
            (header::CONTENT_LENGTH, content_len.to_string()),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".into()),
        ],
        body,
    ));
    Ok(response)
}

pub async fn admin_download(
    state: &AppState,
    module: Uuid,
    file_id: Uuid,
) -> Result<Response, AppError> {
    let sql = format!(
        "SELECT id,version,label,storage_key,filename,size,checksum FROM ({RELEASE_FILES}) f WHERE module_id=$1 AND id=$2"
    );
    let file: ReleaseFile = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(module)
        .bind(file_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or(AppError::NotFound)?;
    let fetch = storage_metadata(state, &file)
        .await
        .ok_or(AppError::NotFound)?;
    let body = match fetch {
        crate::services::storage_hub::ReleaseFetch::Local(path) => {
            let mut opened = fs::File::open(&path)
                .await
                .map_err(|_| AppError::NotFound)?;
            let mut first = [0u8; 4];
            opened
                .read_exact(&mut first)
                .await
                .map_err(|_| AppError::NotFound)?;
            if &first != b"PK\x03\x04" {
                return Err(AppError::NotFound);
            }
            use futures_util::StreamExt;
            let head = futures_util::stream::once(async move { Ok::<_, io::Error>(Bytes::from(first.to_vec())) });
            let tail = futures_util::stream::try_unfold(opened, |mut file| async move {
                let mut bytes = vec![0; 65536];
                let n = file.read(&mut bytes).await?;
                bytes.truncate(n);
                Ok::<_, io::Error>((n != 0).then_some((Bytes::from(bytes), file)))
            });
            Body::from_stream(head.chain(tail))
        }
        crate::services::storage_hub::ReleaseFetch::S3Target(target, obj_key) => {
            crate::services::storage_hub::s3_get_stream(&target, &obj_key)
                .await
                .map_err(|_| AppError::NotFound)?
                .into_body()
        }
    };
    Ok(visitor::no_store((
        [
            (header::CONTENT_TYPE, "application/zip".into()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{}\"", file.filename),
            ),
            (header::CONTENT_LENGTH, file.size.to_string()),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".into()),
        ],
        body,
    )))
}

pub(super) fn valid_filename(filename: &str) -> bool {
    filename.len() <= 120
        && filename.ends_with(".zip")
        && !filename.starts_with('.')
        && filename
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

pub async fn upload(
    State(state): State<AppState>,
    admin: Option<Extension<AdminSession>>,
    Path(module): Path<Uuid>,
    headers: HeaderMap,
    multipart: Multipart,
) -> Result<impl IntoResponse, AppError> {
    require_same_origin(&state, &headers)?;
    let (actor_id, owner_filter, prefix, is_admin) =
        seller_products::edit_scope(&state, &headers, admin).await?;
    let owned: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM modules WHERE id=$1 AND ($2::uuid IS NULL OR seller_id=$2))",
    )
    .bind(module)
    .bind(owner_filter)
    .fetch_one(&state.db)
    .await?;
    if !owned {
        return Err(AppError::NotFound);
    }

    let (archive, _) = read_archive(multipart, false).await?;
    let audit_version = archive.version.clone();
    let audit_filename = archive.filename.clone();
    let mut tx = state.db.begin().await?;
    let (release_id, _) = store_archive_scoped(&state, &mut tx, module, owner_filter, archive).await?;
    if is_admin {
        super::admin_modules::record_audit(
            &mut tx,
            module,
            actor_id,
            "upload_release",
            "",
            &format!("{audit_version} · {audit_filename}"),
            serde_json::json!({}),
            serde_json::json!({"version": audit_version, "filename": audit_filename}),
            false,
        )
        .await?;
    }
    // A commit error may still have committed. Keep the private object for recovery.
    let release_meta: Option<(String, String, Option<Uuid>, String)> = sqlx::query_as(
        "SELECT m.slug, m.title, m.seller_id, r.release_status
         FROM modules m JOIN module_releases r ON r.module_id = m.id
         WHERE m.id = $1 AND r.id = $2",
    )
    .bind(module)
    .bind(release_id)
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    crate::services::storage_hub::wake_worker();
    state.cache.bump_catalog();
    if let Some((slug, title, Some(seller_id), rel_status)) = release_meta
        && rel_status == "approved"
    {
        let st = state.clone();
        let ver = audit_version.clone();
        tokio::spawn(async move {
            crate::services::notifications_hub::notify_module_release(
                st, module, seller_id, slug, title, release_id, ver,
            )
            .await;
        });
    }
    Ok((
        StatusCode::SEE_OTHER,
        [(header::LOCATION, format!("{prefix}/{module}#releases"))],
    ))
}

pub(super) struct Archive {
    pub version: String,
    pub label: String,
    pub filename: String,
    pub bytes: Bytes,
}

pub(super) async fn read_archive(
    mut multipart: Multipart, allow_changes: bool,
) -> Result<(Archive, Option<String>), AppError> {
    let invalid = || {
        AppError::BadRequest("Укажите версию, вариант и ZIP-архив до 32 МиБ. Имя файла — латиница, цифры, дефис или подчёркивание.".into())
    };
    let mut version = None;
    let mut label = None;
    let mut archive = None;
    let mut changes = None;
    while let Some(field) = multipart.next_field().await.map_err(|_| invalid())? {
        match field.name() {
            Some("version") if version.is_none() => {
                version = Some(field.text().await.map_err(|_| invalid())?)
            }
            Some("label") if label.is_none() => {
                label = Some(field.text().await.map_err(|_| invalid())?)
            }
            Some("changes") if allow_changes && changes.is_none() => {
                let content = field.text().await.map_err(|_| invalid())?;
                if content.len() > 262_144 { return Err(invalid()); }
                changes = Some(content);
            }
            Some("file") if archive.is_none() => {
                let name = field
                    .file_name()
                    .filter(|name| valid_filename(name))
                    .ok_or_else(invalid)?
                    .to_string();
                let bytes = field.bytes().await.map_err(|_| invalid())?;
                if !bytes.starts_with(b"PK\x03\x04") || bytes.len() > MAX_UPLOAD {
                    return Err(invalid());
                }
                archive = Some((name, bytes));
            }
            _ => return Err(invalid()),
        }
    }
    let version = version
        .as_deref()
        .map(str::trim)
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 40
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        })
        .ok_or_else(invalid)?;
    let label = label
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.chars().count() <= 100)
        .ok_or_else(invalid)?;
    let (filename, bytes) = archive.ok_or_else(invalid)?;
    Ok((Archive {version:version.into(),label:label.into(),filename,bytes}, changes))
}

pub(super) async fn store_archive(
    state: &AppState, tx: &mut sqlx::Transaction<'_, sqlx::Postgres>, module: Uuid,
    owner: Uuid, archive: Archive,
) -> Result<(Uuid, Uuid), AppError> {
    store_archive_scoped(state, tx, module, Some(owner), archive).await
}

async fn store_archive_scoped(
    state: &AppState, tx: &mut sqlx::Transaction<'_, sqlx::Postgres>, module: Uuid,
    owner: Option<Uuid>, archive: Archive,
) -> Result<(Uuid, Uuid), AppError> {
    let Archive {version,label,filename,bytes} = archive;
    let id = Uuid::now_v7();
    let key = format!("{id}.zip");
    let hash: String = Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let size = bytes.len() as i64;
    let owned: Option<(Uuid, String, bool)> = sqlx::query_as(
        "SELECT m.id, u.seller_trust_tier, m.slug IN ('strizh','strizh-lite')
            AND m.status='published' AND NULLIF(current_setting('miro.candidate',true),'') IS NULL
         FROM modules m
         JOIN users u ON u.id = m.seller_id
         WHERE m.id=$1 AND ($2::uuid IS NULL OR m.seller_id=$2)
         FOR UPDATE OF m",
    )
    .bind(module)
    .bind(owner)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((_, trust_tier, needs_lab)) = owned else {
        return Err(AppError::NotFound);
    };
    if needs_lab {
        return Err(AppError::BadRequest("Отправьте оба архива и инструкцию на проверку через лабораторию модуля.".into()));
    }
    // Admin uploads (owner = None) bypass auto-quarantine; probation/suspended sellers' uploads go into quarantine.
    let (release_status, quarantine_reason) = if owner.is_some()
        && matches!(trust_tier.as_str(), "probation" | "suspended")
    {
        ("quarantined", "Автокарантин: автор на усиленной проверке")
    } else {
        ("approved", "")
    };
    let release: Uuid = sqlx::query_scalar(
        "INSERT INTO module_releases(module_id,version,storage_key,file_size_bytes,sha256_hex,release_status,quarantine_reason,security_scan_status,security_scanned_at)
         VALUES ($1,$2,$3,$4,$5,$6,$7,'pending',NULL)
         ON CONFLICT(module_id,version) DO UPDATE
           SET release_status = CASE WHEN excluded.release_status = 'quarantined' THEN 'quarantined' ELSE module_releases.release_status END,
               quarantine_reason = CASE WHEN excluded.release_status = 'quarantined' THEN excluded.quarantine_reason ELSE module_releases.quarantine_reason END,
               security_scan_status = 'pending',
               security_scanned_at = NULL
         RETURNING id"
    ).bind(module).bind(version).bind(&key).bind(size).bind(&hash).bind(release_status).bind(quarantine_reason).fetch_one(&mut **tx).await?;
    let inserted = sqlx::query(
        "INSERT INTO module_release_files(id,release_id,label,storage_key,filename,file_size_bytes,sha256_hex)
         VALUES ($1,$2,$3,$4,$5,$6,$7) ON CONFLICT(release_id,filename) DO NOTHING"
    ).bind(id).bind(release).bind(label).bind(&key).bind(filename).bind(size).bind(&hash).execute(&mut **tx).await?;
    if inserted.rows_affected() == 0 {
        return Err(AppError::BadRequest(
            "Для этой версии уже есть архив с таким именем".into(),
        ));
    }
    // Preserve old files when adding the first variant to a previously uploaded release.
    sqlx::query(
        "INSERT INTO module_release_files(release_id,label,storage_key,filename,file_size_bytes,sha256_hex)
         SELECT id,'Установщик',storage_key,regexp_replace(storage_key,'^.*/',''),file_size_bytes,sha256_hex
         FROM module_releases r WHERE id=$1 AND storage_key<>$2
            AND file_size_bytes>0 AND sha256_hex ~ '^[0-9a-f]{64}$'
            AND NOT EXISTS (SELECT 1 FROM module_release_files f WHERE f.release_id=r.id AND f.storage_key=r.storage_key)
         ON CONFLICT DO NOTHING"
    ).bind(release).bind(&key).execute(&mut **tx).await?;
    fs::create_dir_all(&state.config.release_dir)
        .await
        .map_err(anyhow::Error::from)?;
    let path = state.config.release_dir.join(&key);
    let pending = path.with_extension("upload");
    let temp = async {
        let mut file = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&pending)
            .await?;
        file.write_all(&bytes).await?;
        file.sync_all().await?;
        fs::rename(&pending, &path).await
    }
    .await;
    if let Err(err) = temp {
        let _ = fs::remove_file(pending).await;
        return Err(anyhow::Error::from(err).into());
    }
    crate::services::storage_hub::enqueue_release_in_tx(tx, id, &key, size, &hash).await?;
    Ok((release,id))
}
