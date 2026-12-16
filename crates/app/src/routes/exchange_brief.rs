use crate::{error::AppError, state::AppState};
use axum::{
    extract::{Path, State},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use std::{io::Cursor, time::Duration};
use tokio::sync::Semaphore;

static SLOTS: Semaphore = Semaphore::const_new(2);

fn invalid() -> AppError {
    AppError::BadRequest(
        "Проверьте иллюстрации ТЗ. До 8 страниц по 1600 пикселей, суммарно до 3 МиБ.".into(),
    )
}
fn render(src: String, path: &std::path::Path) -> Result<(), AppError> {
    let bytes = URL_SAFE_NO_PAD.decode(src).map_err(|_| invalid())?;
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), image::ImageFormat::Jpeg);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(1600);
    limits.max_image_height = Some(1600);
    limits.max_alloc = Some(32 << 20);
    reader.limits(limits);
    reader
        .decode()
        .map_err(|_| invalid())?
        .save(path)
        .map_err(anyhow::Error::from)?;
    Ok(())
}
pub(super) async fn prepare(data: &str) -> Result<Vec<Vec<u8>>, AppError> {
    if data.is_empty() {
        return Ok(vec![]);
    }
    if data.len() > (4 << 20) + 32 {
        return Err(invalid());
    }
    let sources: Vec<String> = serde_json::from_str(data).map_err(|_| invalid())?;
    if sources.len() > 8 || sources.iter().map(String::len).sum::<usize>() > 4 << 20 {
        return Err(invalid());
    }
    let _slot = SLOTS.try_acquire().map_err(|_| {
        AppError::Classified(
            axum::http::StatusCode::TOO_MANY_REQUESTS,
            "Обрабатываем другие задания. Повторите через минуту.",
            "busy",
        )
    })?;
    let mut pages = Vec::new();
    for src in sources {
        let dir = tempfile::tempdir().map_err(anyhow::Error::from)?;
        let png = dir.path().join("page.png");
        let out = dir.path().join("page.avif");
        let input = png.clone();
        tokio::task::spawn_blocking(move || render(src, &input))
            .await
            .map_err(anyhow::Error::from)??;
        let mut cmd = tokio::process::Command::new("/usr/local/bin/avifenc");
        cmd.env_clear()
            .kill_on_drop(true)
            .args(["-j", "2", "-s", "8", "-q", "72", "-y", "444"])
            .arg(png)
            .arg(&out)
            .stdout(std::process::Stdio::null());
        let status = tokio::time::timeout(Duration::from_secs(8), cmd.status())
            .await
            .map_err(anyhow::Error::from)?
            .map_err(anyhow::Error::from)?;
        if !status.success() {
            return Err(invalid());
        }
        let image = tokio::fs::read(out).await.map_err(anyhow::Error::from)?;
        if image.len() > 2 << 20 {
            return Err(invalid());
        }
        pages.push(image)
    }
    Ok(pages)
}
pub(super) async fn preview(
    State(state): State<AppState>,
    Path((slug, n)): Path<(String, i16)>,
    headers: axum::http::HeaderMap,
) -> Result<Response, AppError> {
    let viewer = super::customer::current(&state, &headers)
        .await?
        .map(|v| v.id);
    let image = sqlx::query_scalar::<_, Vec<u8>>(
        "SELECT p.image FROM exchange_brief_pages p JOIN exchange_tasks t ON t.id=p.task_id
     WHERE t.slug=$1 AND p.position=$2 AND NOT t.is_private_nda AND (t.status='open' OR t.buyer_id=$3 OR
      (t.status IN ('in_deal','completed') AND EXISTS (SELECT FROM exchange_deals d WHERE d.task_id=t.id AND d.executor_id=$3)))
     AND EXISTS (SELECT FROM exchange_settings WHERE id=1 AND enabled)",
    )
    .bind(slug)
    .bind(n).bind(viewer)
    .fetch_optional(&state.db)
    .await?
    .ok_or(AppError::NotFound)?;
    Ok((
        [
            ("content-type", "image/avif"),
            ("x-content-type-options", "nosniff"),
            ("cache-control", "private, no-store"),
            ("cross-origin-resource-policy", "same-origin"),
            ("x-robots-tag", "noindex"),
        ],
        image,
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn rejects_invalid_pages() {
        for value in ["{}", r#"["JVBERg"]"#, r#"["","","","","","","","",""]"#] {
            assert!(super::prepare(value).await.is_err());
        }
        assert!(super::prepare("").await.unwrap().is_empty());
    }
}
