use serde::{Deserialize, Serialize};
use url::Url;

/// 5 поддерживаемых видеохостингов: Rutube, YouTube, VK Video, Дзен, Vimeo
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VideoProvider {
    Rutube,
    YouTube,
    VkVideo,
    Dzen,
    Vimeo,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SafeVideoEmbed {
    pub provider: VideoProvider,
    pub embed_url: String,
    pub original_url: String,
}

/// Безопасный серверный парсер URL видео — запрещает произвольные iframe
pub fn parse_video_embed(raw_url: &str) -> Option<SafeVideoEmbed> {
    let url = Url::parse(raw_url.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https") || !url.username().is_empty()
        || url.password().is_some() || url.port().is_some() {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);

    // 1. Rutube
    if host == "rutube.ru" {
        let segments: Vec<&str> = url.path_segments()?.filter(|segment| !segment.is_empty()).collect();
        if let ["video", id] | ["play", "embed", id] = segments.as_slice() {
            if id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return Some(SafeVideoEmbed {
                    provider: VideoProvider::Rutube,
                    embed_url: format!("https://rutube.ru/play/embed/{id}"),
                    original_url: format!("https://rutube.ru/video/{id}/"),
                });
            }
        }
    }

    // 2. YouTube (privacy-enhanced youtube-nocookie)
    if host == "youtube.com" || host == "m.youtube.com" || host == "youtu.be" {
        let video_id = if host == "youtu.be" {
            url.path().trim_matches('/').to_string()
        } else {
            url.query_pairs()
                .find(|(k, _)| k == "v")
                .map(|(_, v)| v.to_string())
                .unwrap_or_default()
        };
        if !video_id.is_empty() && video_id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            return Some(SafeVideoEmbed {
                provider: VideoProvider::YouTube,
                embed_url: format!("https://www.youtube-nocookie.com/embed/{video_id}"),
                original_url: raw_url.to_string(),
            });
        }
    }

    // 3. VK Video (vk.com/video-123_456 | vkvideo.ru/video-123_456)
    if host == "vk.com" || host == "vkvideo.ru" {
        let path = url.path().trim_matches('/');
        if let Some(ids) = path.strip_prefix("video") {
            let mut parts = ids.split('_');
            if let (Some(oid), Some(id)) = (parts.next(), parts.next()) {
                if oid.parse::<i64>().is_ok() && id.parse::<i64>().is_ok() {
                    return Some(SafeVideoEmbed {
                        provider: VideoProvider::VkVideo,
                        embed_url: format!("https://vk.com/video_ext.php?oid={oid}&id={id}&hd=2"),
                        original_url: raw_url.to_string(),
                    });
                }
            }
        }
    }

    // 4. Дзен (dzen.ru/video/watch/<id>)
    if host == "dzen.ru" {
        let segments: Vec<&str> = url.path_segments()?.collect();
        if segments.len() >= 3 && segments[0] == "video" && segments[1] == "watch" {
            let id = segments[2];
            if id.chars().all(|c| c.is_ascii_alphanumeric()) && id.len() >= 8 {
                return Some(SafeVideoEmbed {
                    provider: VideoProvider::Dzen,
                    embed_url: format!("https://dzen.ru/embed/{id}"),
                    original_url: raw_url.to_string(),
                });
            }
        }
    }

    // 5. Vimeo (популярный западный видеохостинг без рекламы)
    if host == "vimeo.com" || host == "player.vimeo.com" {
        let id = url.path_segments()?.last()?;
        if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) {
            return Some(SafeVideoEmbed {
                provider: VideoProvider::Vimeo,
                embed_url: format!("https://player.vimeo.com/video/{id}?dnt=1"),
                original_url: raw_url.to_string(),
            });
        }
    }

    None
}
