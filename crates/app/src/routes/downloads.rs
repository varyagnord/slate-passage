use std::{io, path::Path as FilePath};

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

const RELEASE_FILES: &str = "
    SELECT f.id,r.module_id,r.version,f.label,f.storage_key,f.filename,
           f.file_size_bytes AS size,f.sha256_hex AS checksum,r.created_at
    FROM module_release_files f JOIN module_releases r ON r.id=f.release_id
    UNION ALL
    SELECT r.id,r.module_id,r.version,'Установщик',r.storage_key,
           regexp_replace(r.storage_key,'^.*/',''),r.file_size_bytes,r.sha256_hex,r.created_at
    FROM module_releases r WHERE NOT EXISTS (SELECT 1 FROM module_release_files f WHERE f.release_id=r.id)
";

pub async fn available(
    state: &AppState,
    module: Uuid,
    free: bool,
    buyer: Option<Uuid>,
) -> Result<Vec<DownloadView>, AppError> {
    if !free && entitled(state, module, buyer).await?.is_none() {
        return Ok(Vec::new());
    }
    Ok(available_for_modules(state, &[module]).await?.remove(&module).unwrap_or_default())
}

/// Callers select only modules the visitor may download. The download route
/// always validates ownership again at the time of the request.
pub(super) async fn available_for_modules(
    state: &AppState, modules: &[Uuid],
) -> Result<std::collections::HashMap<Uuid,Vec<DownloadView>>, AppError> {
    use futures_util::{stream, StreamExt};
    #[derive(sqlx::FromRow)]
    struct LibraryFile {
        module_id:Uuid, slug:String,
        #[sqlx(flatten)]
        file:ReleaseFile,
    }
    let mut links=std::collections::HashMap::new();
    if modules.is_empty(){return Ok(links)}
    let sql = format!("SELECT m.id AS module_id,m.slug,f.* FROM modules m CROSS JOIN LATERAL
        (SELECT id,version,label,storage_key,filename,size,checksum,created_at FROM ({RELEASE_FILES}) files
        WHERE module_id=m.id ORDER BY created_at DESC,version DESC,label,id LIMIT 100) f
        WHERE m.id=ANY($1) ORDER BY m.id,f.created_at DESC,f.version DESC,f.label,f.id");
    let files: Vec<LibraryFile> = sqlx::query_as(sqlx::AssertSqlSafe(sql)).bind(modules).fetch_all(&state.db).await?;
    let mut checked=stream::iter(files).map(|row|async move{
        let file=row.file;
        storage_metadata(state,&file).await?;
        Some((row.module_id,DownloadView{
            href:format!("/module/{}/download/{}",row.slug,file.id),label:file.label,version:file.version,
            filename:file.filename,size_bytes:file.size,size:format!("{:.1} MiB",file.size as f64/1048576.),
        }))
    }).buffered(8);
    while let Some(row)=checked.next().await {
        if let Some((id,file))=row {links.entry(id).or_insert_with(Vec::new).push(file);}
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
    sqlx::query_scalar(
        "SELECT i.id FROM order_items i JOIN orders o ON o.id=i.order_id
         LEFT JOIN cloudpayments_orders p ON p.order_id=o.id
         LEFT JOIN business_orders b ON b.order_id=o.id
         WHERE i.module_id=$1 AND o.buyer_id=$2 AND o.status='paid'
           AND ((o.provider='cloudpayments' AND NOT p.is_test)
                OR (o.provider='bank_invoice' AND NOT b.is_test AND b.reconciliation='verified'))
         ORDER BY o.paid_at DESC LIMIT 1",
    )
    .bind(module)
    .bind(buyer)
    .fetch_optional(&state.db)
    .await
}

async fn storage_metadata(state: &AppState, file: &ReleaseFile) -> Option<std::path::PathBuf> {
    if file.size <= 0
        || !valid_filename(&file.filename)
        || file.checksum.len() != 64
        || !file.checksum.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return None;
    }
    let key = FilePath::new(&file.storage_key);
    if !key
        .components()
        .all(|c| matches!(c, std::path::Component::Normal(_)))
    {
        return None;
    }
    let path = state.config.release_dir.join(key);
    let meta = fs::symlink_metadata(&path).await.ok()?;
    (meta.is_file() && meta.len() == file.size as u64).then_some(path)
}

pub(super) async fn verify_current_release(state:&AppState,id:Uuid)->Result<bool,AppError>{
    let sql=format!("SELECT f.id,f.version,f.label,f.storage_key,f.filename,f.size,f.checksum
        FROM ({RELEASE_FILES}) f JOIN modules m ON m.id=f.module_id AND m.current_version=f.version
        WHERE f.module_id=$1");
    let files:Vec<ReleaseFile>=sqlx::query_as(sqlx::AssertSqlSafe(sql)).bind(id).fetch_all(&state.db).await?;
    if files.is_empty(){return Ok(false);}
    for file in files {
        let Some(path)=storage_metadata(state,&file).await else {return Ok(false)};
        let mut archive=fs::File::open(path).await.map_err(anyhow::Error::from)?;
        let mut hasher=Sha256::new();
        let mut block=vec![0;65536];
        loop {
            let count=archive.read(&mut block).await.map_err(anyhow::Error::from)?;
            if count==0 {break;}
            hasher.update(&block[..count]);
        }
        let checksum: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if !checksum.eq_ignore_ascii_case(&file.checksum){return Ok(false);}
    }
    Ok(true)
}

pub async fn download(
    State(state): State<AppState>,
    Path((slug, id)): Path<(String, Uuid)>,
    method: axum::http::Method,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let buyer = customer::current(&state, &headers).await?.map(|user| user.id);
    let (module, free, seller, commercial): (Uuid, bool, Uuid, bool) = sqlx::query_as(
        "SELECT id,is_free,seller_id,NOT is_demo AND status<>'draft' FROM modules m WHERE slug=$1 AND (status='published' OR (status='archived' AND public_archive AND NOT is_free) OR
         (status='draft' AND NOT is_free AND EXISTS (
            SELECT 1 FROM order_items i JOIN orders o ON o.id=i.order_id
            JOIN cloudpayments_orders p ON p.order_id=o.id
            WHERE i.module_id=m.id AND o.buyer_id=$2 AND o.status='paid' AND p.smoke AND NOT p.is_test
         )))",
    ).bind(slug).bind(buyer).fetch_optional(&state.db).await?.ok_or(AppError::NotFound)?;
    let entitlement = if free {
        None
    } else {
        Some(
            entitled(&state, module, buyer)
                .await?
                .ok_or(AppError::NotFound)?,
        )
    };
    let sql = format!(
        "SELECT id,version,label,storage_key,filename,size,checksum FROM ({RELEASE_FILES}) files
        WHERE module_id=$1 AND id=$2"
    );
    let file: ReleaseFile = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(module)
        .bind(id)
        .fetch_optional(&state.db)
        .await?
        .ok_or(AppError::NotFound)?;
    let missing=||AppError::Classified(StatusCode::NOT_FOUND,"Ресурс не найден","release_missing");
    let path=storage_metadata(&state,&file).await.ok_or_else(missing)?;
    let mut opened = fs::File::open(path).await.map_err(|_|missing())?;
    let body = if method == axum::http::Method::HEAD {
        Body::empty()
    } else {
        let mut first = vec![0;65536];
        let count = opened.read(&mut first).await.map_err(|_|missing())?;
        if count == 0 {return Err(missing());}
        first.truncate(count);
        let mut tx = state.db.begin().await?;
        let mut include = commercial;
        if let Some(item) = entitlement {
            let smoke: Option<bool> = sqlx::query_scalar("UPDATE order_items i SET downloads_count=downloads_count+1,first_downloaded_at=coalesce(first_downloaded_at,now()),last_downloaded_version=$2
                FROM orders o WHERE i.id=$1 AND o.id=i.order_id AND o.status='paid'
                RETURNING coalesce((SELECT smoke FROM cloudpayments_orders WHERE order_id=o.id),false)")
                .bind(item).bind(&file.version).fetch_optional(&mut *tx).await?;
            include &= !smoke.ok_or(AppError::NotFound)?;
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
        if free && include && let Ok(Some(visitor)) = super::promotion::visitor(&state,&headers).await {
            let _ = crate::services::promotion::measurement::free_issue(&state,visitor,module,issue_id).await;
        }
        use futures_util::StreamExt;
        let head = futures_util::stream::once(async {Ok::<_,io::Error>(Bytes::from(first))});
        let tail = futures_util::stream::try_unfold(opened, |mut file| async move {
            let mut bytes=vec![0;65536];
            let n=file.read(&mut bytes).await?;
            bytes.truncate(n);
            Ok::<_,io::Error>((n!=0).then_some((Bytes::from(bytes),file)))
        });
        Body::from_stream(head.chain(tail))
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

fn valid_filename(filename: &str) -> bool {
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
    let (owner, prefix) = seller_products::actor(&state, &headers, admin).await?;
    let owned: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM modules WHERE id=$1 AND seller_id=$2)")
            .bind(module)
            .bind(owner)
            .fetch_one(&state.db)
            .await?;
    if !owned {
        return Err(AppError::NotFound);
    }

    let (archive, _) = read_archive(multipart, false).await?;
    let mut tx = state.db.begin().await?;
    store_archive(&state, &mut tx, module, owner, archive).await?;
    // A commit error may still have committed. Keep the private object for recovery.
    tx.commit().await?;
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
    let Archive {version,label,filename,bytes} = archive;
    let id = Uuid::now_v7();
    let key = format!("{id}.zip");
    let hash: String = Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let size = bytes.len() as i64;
    let owned: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM modules WHERE id=$1 AND seller_id=$2 FOR UPDATE")
            .bind(module)
            .bind(owner)
            .fetch_optional(&mut **tx)
            .await?;
    if owned.is_none() {
        return Err(AppError::NotFound);
    }
    let release: Uuid = sqlx::query_scalar(
        "INSERT INTO module_releases(module_id,version,storage_key,file_size_bytes,sha256_hex)
         VALUES ($1,$2,$3,$4,$5) ON CONFLICT(module_id,version) DO UPDATE SET version=excluded.version RETURNING id"
    ).bind(module).bind(version).bind(&key).bind(size).bind(&hash).fetch_one(&mut **tx).await?;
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
    Ok((release,id))
}
