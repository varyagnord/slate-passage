use serde::{Deserialize, Serialize};
use url::Url;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VideoProvider {
    Rutube,
    YouTube,
    VkVideo,
    Dzen,
    Vimeo,
}

impl VideoProvider {
    pub fn label(self) -> &'static str {
        match self {
            Self::Rutube => "RUTUBE",
            Self::YouTube => "YouTube",
            Self::VkVideo => "VK Видео",
            Self::Dzen => "Дзен",
            Self::Vimeo => "Vimeo",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SafeVideoEmbed {
    pub provider: VideoProvider,
    pub embed_url: String,
    pub original_url: String,
}

/// Construct both public URLs from an allowlisted provider and its validated video ID.
pub fn parse_video_embed(raw: &str) -> Option<SafeVideoEmbed> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 600 || trimmed.chars().any(char::is_whitespace) {
        return None;
    }
    let decoded = trimmed.replace("&amp;", "&");
    let normalized = if decoded.starts_with("//") {
        format!("https:{decoded}")
    } else {
        decoded
    };
    let url = Url::parse(&normalized).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    let host = host.trim_start_matches("www.");
    let segments: Vec<_> = url.path().trim_matches('/').split('/').collect();
    let param = |name| {
        url.query_pairs()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.into_owned())
    };
    let (provider, embed_url, original_url) = match host {
        "rutube.ru" => {
            let (["video" | "shorts", id] | ["play", "embed", id]) = segments.as_slice() else {
                return None;
            };
            if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            (
                VideoProvider::Rutube,
                format!("https://rutube.ru/play/embed/{id}"),
                format!("https://rutube.ru/video/{id}/"),
            )
        }
        "youtube.com" | "m.youtube.com" | "youtu.be" | "youtube-nocookie.com" => {
            let id = match segments.as_slice() {
                [id] if host == "youtu.be" => id.to_string(),
                ["watch"] => param("v")?,
                ["embed" | "shorts" | "live" | "v", id] => id.to_string(),
                _ => return None,
            };
            if id.len() != 11
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            {
                return None;
            }
            (
                VideoProvider::YouTube,
                format!("https://www.youtube-nocookie.com/embed/{id}"),
                format!("https://www.youtube.com/watch?v={id}"),
            )
        }
        "vk.com" | "m.vk.com" | "vk.ru" | "m.vk.ru" | "vkvideo.ru" | "m.vkvideo.ru" => {
            let (owner, id) = if segments == ["video_ext.php"] {
                (param("oid")?, param("id")?)
            } else if let Some(z) = param("z") {
                let tail = z
                    .strip_prefix("video")
                    .or_else(|| z.strip_prefix("clip"))?;
                let pair = tail.split('/').next()?;
                let (owner, id) = pair.split_once('_')?;
                (owner.to_string(), id.to_string())
            } else {
                let [path] = segments.as_slice() else {
                    return None;
                };
                let tail = path
                    .strip_prefix("video")
                    .or_else(|| path.strip_prefix("clip"))?;
                let (owner, id) = tail.split_once('_')?;
                (owner.to_string(), id.to_string())
            };
            let owner = owner.parse::<i64>().ok()?;
            let id = id.parse::<u64>().ok()?;
            (
                VideoProvider::VkVideo,
                format!("https://vk.com/video_ext.php?oid={owner}&id={id}&hd=2"),
                format!("https://vkvideo.ru/video{owner}_{id}"),
            )
        }
        "dzen.ru" => {
            let (["video", "watch", id] | ["embed" | "shorts", id]) = segments.as_slice() else {
                return None;
            };
            if id.len() < 8 || id.len() > 64 || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
                return None;
            }
            (
                VideoProvider::Dzen,
                format!("https://dzen.ru/embed/{id}"),
                format!("https://dzen.ru/video/watch/{id}"),
            )
        }
        "vimeo.com" | "player.vimeo.com" => {
            let id = *segments.last()?;
            if !(5..=16).contains(&id.len()) || !id.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            (
                VideoProvider::Vimeo,
                format!("https://player.vimeo.com/video/{id}?dnt=1"),
                format!("https://vimeo.com/{id}"),
            )
        }
        _ => return None,
    };
    Some(SafeVideoEmbed {
        provider,
        embed_url,
        original_url,
    })
}

/// Turn intentional embeds into ordinary working links before Ammonia strips iframes.
/// The marker survives sanitizing and re-editing; prose links and code samples stay intact.
pub fn description(input: &str) -> (String, Vec<String>) {
    if !input.contains("://") && !input.contains("//") {
        return (input.into(), vec![]);
    }
    let doc = dom_query::Document::fragment(input);
    let mut urls = Vec::new();
    let mut found = false;
    for node in doc.root().descendants() {
        let name = node.node_name().unwrap_or_default();
        if node.ancestors_it(None).any(|p| {
            matches!(
                p.node_name().as_deref(),
                Some(
                    "code" | "pre" | "script" | "style" | "textarea" | "iframe" | "a" | "template"
                )
            )
        }) {
            continue;
        }
        let parent = node.parent();
        let block_parent = parent.as_ref().is_some_and(|p| {
            matches!(
                p.node_name().as_deref(),
                Some("p" | "html" | "div" | "li" | "section" | "article" | "blockquote")
            )
        });
        let alone = || {
            block_parent && {
                parent.as_ref().is_some_and(|p| {
                    p.children()
                        .iter()
                        .all(|s| s.id == node.id || (s.is_text() && s.text().trim().is_empty()))
                })
            }
        };
        let raw = match name.as_ref() {
            "iframe" => node
                .attr("src")
                .or_else(|| node.attr("data-src"))
                .map(|v| v.to_string()),
            "a" if node.attr("title").as_deref() == Some("module-video") || alone() => {
                node.attr("href").map(|v| v.to_string())
            }
            _ if node.is_text() && block_parent => {
                let text = node.text();
                let mut lines = Vec::new();
                let mut changed = false;
                for line in text.split('\n') {
                    if let Some(video) = parse_video_embed(line.trim()) {
                        lines.push(mark_video(&video, &mut urls));
                        changed = true;
                    } else {
                        lines.push(ammonia::clean_text(line));
                    }
                }
                if changed {
                    node.replace_with_html(lines.join("\n"));
                    found = true;
                }
                None
            }
            _ => None,
        };
        if let Some(video) = raw.as_deref().and_then(parse_video_embed) {
            node.replace_with_html(mark_video(&video, &mut urls));
            found = true;
        }
    }
    if found {
        (doc.select_single("html").inner_html().to_string(), urls)
    } else {
        (input.into(), urls)
    }
}

fn mark_video(video: &SafeVideoEmbed, urls: &mut Vec<String>) -> String {
    if !urls.contains(&video.original_url) {
        urls.push(video.original_url.clone());
    }
    let url = ammonia::clean_text(&video.original_url);
    format!("<a title=\"module-video\" href=\"{url}\">{url}</a>")
}

#[cfg(test)]
mod tests {
    use super::*;
    const URL: &str = "https://rutube.ru/video/0c4eedeadebaf64bc65afc19aeb83431/";
    #[test]
    fn intentional_video_blocks_survive_sanitizing_and_reediting() {
        let input = format!(
            "<p>Intro</p><iframe src='{URL}' onload='x()'></iframe><p>{URL}</p><p><a href='{URL}'>Review</a></p>"
        );
        let (body, urls) = description(&input);
        assert_eq!(urls, [URL]);
        let clean = ammonia::clean(&body);
        assert!(!clean.contains("iframe") && !clean.contains("onload"));
        assert_eq!(clean.matches("title=\"module-video\"").count(), 3);
        assert_eq!(description(&clean).1, [URL]);
        assert!(clean.contains("<p>Intro</p>"));
    }
    #[test]
    fn prose_and_code_samples_stay_in_place() {
        let input = format!(
            "<p>See <a href='{URL}'>the manual</a> and <b><a href='{URL}'>this</a></b> or <em>{URL}</em>.</p><pre>{URL}</pre>"
        );
        assert_eq!(description(&input), (input, vec![]));
        let input = format!("Before\n{URL}\nAfter");
        let (body, urls) = description(&input);
        assert_eq!(urls, [URL]);
        assert!(body.contains("Before") && body.contains("After"));
    }
    #[test]
    fn supported_player_and_share_urls_canonicalize_together() {
        for (src, embed) in [
            (
                "https://vkvideo.ru/video-23_45",
                "https://vk.com/video_ext.php?oid=-23&id=45",
            ),
            (
                "https://m.vkvideo.ru/clip-23_45",
                "https://vk.com/video_ext.php?oid=-23&amp;id=45",
            ),
            (
                "https://youtu.be/abcdefghijk",
                "https://www.youtube-nocookie.com/embed/abcdefghijk",
            ),
            (
                "https://www.youtube.com/v/abcdefghijk",
                "//www.youtube.com/embed/abcdefghijk",
            ),
            (
                "https://vimeo.com/998294847",
                "//player.vimeo.com/video/998294847",
            ),
            (
                "https://dzen.ru/video/watch/abcdefgh",
                "https://dzen.ru/embed/abcdefgh",
            ),
            (
                URL,
                "https://rutube.ru/play/embed/0c4eedeadebaf64bc65afc19aeb83431",
            ),
            (
                URL,
                "https://rutube.ru/shorts/0c4eedeadebaf64bc65afc19aeb83431/",
            ),
        ] {
            assert_eq!(
                parse_video_embed(src).unwrap(),
                parse_video_embed(embed).unwrap()
            );
        }
        assert!(parse_video_embed("https://www.youtube.com/@somechannel").is_none());
        let (body, urls) = description(
            "<p><iframe src='//player.vimeo.com/video/998294847'></iframe><iframe data-src='https://vk.com/video_ext.php?oid=-145212982&amp;id=456239097'></iframe></p>",
        );
        assert_eq!(
            urls,
            vec![
                "https://vimeo.com/998294847",
                "https://vkvideo.ru/video-145212982_456239097"
            ]
        );
        assert_eq!(body.matches("title=\"module-video\"").count(), 2);
    }
}
