use super::video_embed::{self, SafeVideoEmbed, VideoProvider, parse_video_embed};
use crate::state::AppState;
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use serde_json::Value;
use sqlx::PgPool;
use std::time::Duration;
use url::Url;

#[derive(Default, Serialize, sqlx::FromRow)]
pub struct Metadata {
    pub aspect_ratio: Option<f64>,
    pub title: String,
    pub thumbnail: String,
    pub published_on: Option<String>,
    pub description: String,
}

fn poster(provider: VideoProvider, raw: &str) -> Option<String> {
    let url = Url::parse(raw).ok()?;
    let domains: &[&str] = match provider {
        VideoProvider::Rutube => &["rutube.ru", "rutubelist.ru", "rtbcdn.ru"],
        VideoProvider::YouTube => &["ytimg.com"],
        VideoProvider::Vimeo => &["vimeocdn.com"],
        VideoProvider::VkVideo => &[
            "userapi.com",
            "vkuserphoto.ru",
            "mycdn.me",
            "okcdn.ru",
            "vkvideo.ru",
            "vk.com",
            "vk.ru",
        ],
        VideoProvider::Dzen => &["dzen.ru", "yandex.net", "yastatic.net"],
    };
    let host = url.host_str()?;
    (url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && domains
            .iter()
            .any(|d| host == *d || host.strip_suffix(d).is_some_and(|s| s.ends_with('.'))))
    .then(|| url.to_string())
}

async fn fetch(state: &AppState, video: &SafeVideoEmbed) -> Result<Metadata> {
    let source = &video.original_url;
    let request = match video.provider {
        VideoProvider::Rutube => {
            let id = source
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .unwrap_or_default();
            state
                .oauth_http
                .get(format!("https://rutube.ru/api/play/options/{id}/"))
                .query(&[("format", "json")])
        }
        VideoProvider::YouTube => state
            .oauth_http
            .get("https://www.youtube.com/oembed")
            .query(&[("url", source.as_str()), ("format", "json")]),
        VideoProvider::Vimeo => state
            .oauth_http
            .get("https://vimeo.com/api/oembed.json")
            .query(&[("url", source.as_str())]),
        _ => state.oauth_http.get(source),
    };
    let mut res = request.timeout(Duration::from_secs(5)).send().await?;
    ensure!(res.status().is_success(), "metadata HTTP {}", res.status());
    let mut bytes = Vec::new();
    while let Some(chunk) = res.chunk().await? {
        ensure!(bytes.len() + chunk.len() <= 2_000_000, "metadata too large");
        bytes.extend_from_slice(&chunk);
    }
    let (title, thumb, width, height) = match video.provider {
        VideoProvider::Dzen | VideoProvider::VkVideo => {
            let doc = dom_query::Document::from(std::str::from_utf8(&bytes)?);
            let meta = |selector| {
                doc.select_single(selector)
                    .attr("content")
                    .map(|v| v.to_string())
                    .unwrap_or_default()
            };
            (
                meta("meta[property='og:title']"),
                meta("meta[property='og:image']"),
                meta("meta[property='og:video:width']").parse::<f64>().ok(),
                meta("meta[property='og:video:height']").parse::<f64>().ok(),
            )
        }
        _ => {
            let data: Value = serde_json::from_slice(&bytes)?;
            let field = |key: &str| data[key].as_str().unwrap_or_default().to_owned();
            (field("title"), field("thumbnail_url"), data["width"].as_f64(), data["height"].as_f64())
        }
    };
    let thumbnail = poster(video.provider, &thumb).unwrap_or_default();
    ensure!(!title.is_empty() || !thumbnail.is_empty(), "no metadata");
    let (published_on, description) = match video.provider {
        VideoProvider::Rutube => {
            let id = source.trim_end_matches('/').rsplit('/').next().unwrap_or_default();
            if let Ok(response) = state.oauth_http.get(format!("https://rutube.ru/api/video/{id}/"))
                .query(&[("format","json")]).timeout(Duration::from_secs(3)).send().await
                && response.status().is_success()
                && response.content_length().is_none_or(|size| size<=256_000)
            {
                let mut response = response;
                let mut content = Vec::new();
                while let Some(bytes) = response.chunk().await? {
                    if content.len()+bytes.len()>256_000 { break; }
                    content.extend_from_slice(&bytes);
                }
                let data: Value = serde_json::from_slice(&content).unwrap_or_default();
                if data["is_hidden"]==false {
                    (public_date(data["publication_ts"].as_str()),plain_description(data["description"].as_str()))
                } else { (None,String::new()) }
            } else { (None,String::new()) }
        }
        VideoProvider::Vimeo => {
            let data: Value = serde_json::from_slice(&bytes)?;
            (public_date(data["upload_date"].as_str()),plain_description(data["description"].as_str()))
        }
        _ => (None,String::new()),
    };
    Ok(Metadata {
        aspect_ratio: width.zip(height).map(|(w,h)| w/h).filter(|r| (0.1..=10.).contains(r)),
        title: title.trim().chars().take(200).collect(),
        thumbnail, published_on, description,
    })
}

fn public_date(date: Option<&str>) -> Option<String> {
    let date = date?.get(..10)?;
    let format = time::macros::format_description!("[year]-[month]-[day]");
    time::Date::parse(date,format).ok().filter(|day| *day<=time::OffsetDateTime::now_utc().date())?;
    Some(date.to_owned())
}

fn plain_description(raw: Option<&str>) -> String {
    raw.map(crate::services::docs_markup::snippet).unwrap_or_default()
}

async fn refresh(state: &AppState, raw: &str) -> Result<Metadata> {
    let video = parse_video_embed(raw).context("unsupported provider")?;
    let data = fetch(state, &video).await?;
    sqlx::query("UPDATE module_video_metadata SET embed_url=$2,title=coalesce(nullif($3,''),title),
        thumbnail=coalesce(nullif($4,''),thumbnail),aspect_ratio=coalesce($5,aspect_ratio),
        published_on=$6::text::date,description=$7,refresh_at=now()+ interval '1 day' WHERE source_url=$1")
        .bind(raw).bind(video.embed_url).bind(&data.title).bind(&data.thumbnail).bind(data.aspect_ratio)
        .bind(&data.published_on).bind(&data.description).execute(&state.db).await?;
    Ok(data)
}

pub async fn editor(state: &AppState, video: &SafeVideoEmbed) -> Result<Metadata> {
    let claim = sqlx::query_scalar::<_,String>("INSERT INTO module_video_metadata(source_url,refresh_at) VALUES($1,now()+interval '10 minutes')
        ON CONFLICT(source_url) DO UPDATE SET refresh_at=excluded.refresh_at WHERE module_video_metadata.refresh_at<=now() RETURNING source_url")
        .bind(&video.original_url).fetch_optional(&state.db).await?;
    if claim.is_some()
        && let Ok(data) = refresh(state, &video.original_url).await
    {
        return Ok(data);
    }
    Ok(sqlx::query_as("SELECT aspect_ratio,coalesce(title,'') as title,coalesce(thumbnail,'') as thumbnail,published_on::text AS published_on,description FROM module_video_metadata WHERE source_url=$1")
        .bind(&video.original_url).fetch_one(&state.db).await?)
}

async fn backfill(db: &PgPool) -> Result<bool> {
    let mut tx = db.begin().await?;
    let rows = sqlx::query_as::<_,(uuid::Uuid,String)>("SELECT id,description_html FROM modules WHERE description_videos IS NULL LIMIT 32 FOR UPDATE SKIP LOCKED")
        .fetch_all(&mut *tx).await?;
    for (id, html) in &rows {
        let (_, urls) = video_embed::description(html);
        sqlx::query("UPDATE modules SET description_videos=$2 WHERE id=$1")
            .bind(id)
            .bind(urls)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(!rows.is_empty())
}

async fn work(state: &AppState) -> Result<bool> {
    let filled = backfill(&state.db).await?;
    let row: Option<String> = sqlx::query_scalar("UPDATE module_video_metadata SET refresh_at=now()+interval '10 minutes'
        WHERE source_url=(SELECT source_url FROM module_video_metadata WHERE refresh_at<=now() ORDER BY refresh_at LIMIT 1 FOR UPDATE SKIP LOCKED)
        RETURNING source_url").fetch_optional(&state.db).await?;
    if let Some(raw) = row {
        if let Err(error) = refresh(state, &raw).await {
            tracing::debug!(%error,"video metadata unavailable");
        }
        return Ok(true);
    }
    Ok(filled)
}

pub async fn run(state: AppState) {
    loop {
        let slot = state.priority.admit().await;
        match work(&state).await {
            Ok(true) => continue,
            Err(error) => tracing::warn!(%error,"video metadata worker"),
            Ok(false) => {}
        }
        drop(slot);
        tokio::time::sleep(Duration::from_secs(10)).await;
    }
}
