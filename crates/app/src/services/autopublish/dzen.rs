use super::*;
use crate::services::media;
use std::collections::HashSet;

pub const COVERS: [&str; 10] = [
    "/static/editorial/notify.avif",
    "/static/editorial/speed.avif",
    "/static/editorial/cache.avif",
    "/static/editorial/modules.avif",
    "/static/editorial/parcel.avif",
    "/static/editorial/find.avif",
    "/static/editorial/gallery.avif",
    "/static/editorial/pay.avif",
    "/static/editorial/link.avif",
    "/static/editorial/prices.avif",
];

pub fn article_html(origin: &str, html: &str) -> String {
    let origin = origin.to_owned();
    let mut clean = ammonia::Builder::default();
    clean
        .tags(
            [
                "p",
                "a",
                "b",
                "i",
                "s",
                "u",
                "h1",
                "h2",
                "h3",
                "h4",
                "blockquote",
                "ul",
                "ol",
                "li",
                "figure",
                "figcaption",
                "img",
                "strong",
                "em",
                "del",
                "pre",
                "code",
                "br",
                "tr",
                "td",
                "th",
                "table",
                "tbody",
                "thead",
            ]
            .into_iter()
            .collect(),
        )
        .link_rel(None)
        .attribute_filter(move |tag, attr, value| match (tag, attr) {
            ("img", "src")
                if COVERS.contains(&value)
                    || matches!(media::image_location(value),Some((_, "avif")))
                    || (value.starts_with("/static/products/")
                        && value.ends_with(".avif")
                        && !value.contains("..")
                        && !value.contains('\\')) =>
            {
                Some(format!("{origin}{value}").into())
            }
            ("img", "alt") => Some(value.into()),
            ("a", "href")
                if value.starts_with('/') && !value.starts_with("//") && !value.contains('\\') =>
            {
                Some(format!("{origin}{value}").into())
            }
            ("a", "href") if value.starts_with("https://") || value.starts_with('#') => {
                Some(value.into())
            }
            _ => None,
        });
    let mut text = clean.clean(html).to_string();
    for (old, new) in [
        ("strong", "b"),
        ("em", "i"),
        ("del", "s"),
        ("pre", "blockquote"),
        ("tr", "p"),
    ] {
        text = text
            .replace(&format!("<{old}>"), &format!("<{new}>"))
            .replace(&format!("</{old}>"), &format!("</{new}>"));
    }
    for tag in ["table", "thead", "tbody", "code", "th", "td"] {
        text = text.replace(&format!("<{tag}>"), "").replace(
            &format!("</{tag}>"),
            if matches!(tag, "td" | "th") {
                " · "
            } else {
                ""
            },
        );
    }
    text.replace(" · </p>", "</p>").replace("<br>", " ")
}

pub fn with_cover(origin: &str, body: &str, cover: &str, title: &str) -> String {
    let text = article_html(origin, body);
    if cover.is_empty() || text.contains(&format!("src=\"{}\"", xml_escape(cover))) {
        return text;
    }
    format!(
        "<figure><img src=\"{}\" alt=\"{}\"></figure>{text}",
        xml_escape(cover),
        xml_escape(title)
    )
}

// Validate the actual local AVIF objects in one query. No arbitrary URL fetches.
/// Also accept a stale form opened before the versioned URL fix. Never
/// translate arbitrary local paths, even when the version looks valid.
pub(crate) fn canonical_cover(raw: &str) -> String {
    let path = raw.trim();
    if let Some((hash, file)) = path.strip_prefix("/static/v/").and_then(|v| v.split_once('/'))
        && hash.len() == 24 && hash.bytes().all(|b| b.is_ascii_hexdigit())
        && let Some(original) = COVERS.iter().find(|p| p.strip_prefix("/static/") == Some(file))
    {
        return (*original).to_owned();
    }
    path.to_owned()
}

pub async fn check_media(
    state: &AppState,
    cover: &str,
    body: &str,
    strict: bool,
) -> Result<(), AppError> {
    let mut ids = HashSet::new();
    let images = body.split("<img ").skip(1).map(|s| {
        s.split_once('>')
            .map(|v| v.0)
            .unwrap_or_default()
            .split_once("src=\"")
            .and_then(|v| v.1.split_once('"'))
            .map(|v| v.0)
            .unwrap_or_default()
    });
    for path in std::iter::once(cover)
        .filter(|s| !s.is_empty())
        .chain(images.filter(|_| strict))
    {
        if COVERS.contains(&path) {
            continue;
        }
        let Some((id, "avif")) = media::image_location(path) else {
            return Err(AppError::BadRequest(
                "Выберите AVIF из медиатеки. Для Дзена проверьте также изображения в тексте."
                    .into(),
            ));
        };
        ids.insert(id);
    }
    if !ids.is_empty() {
        let ids = ids.into_iter().collect::<Vec<_>>();
        let count:i64=sqlx::query_scalar("SELECT count(*) FROM media_images WHERE id=ANY($1) AND extension='avif' AND width>=$2 AND frame_count=1")
            .bind(&ids).bind(if strict{700_i32}else{1}).fetch_one(&state.db).await?;
        if count != ids.len() as i64 {
            return Err(AppError::BadRequest(
                "Нужны статические изображения из медиатеки. Для Дзена ширина каждого от 700 px."
                    .into(),
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn avif_figure_precedes_an_article_without_an_inline_cover() {
        let origin = "https://example.org";
        for path in [COVERS[0], "/media/images/01900111-7ac0-7da5-a0c9-6033c34c5bb7.avif"] {
            let url=format!("{origin}{path}");
            let body=with_cover(origin, "<p>Body</p>", &url, "A & B");
            assert!(body.starts_with("<figure><img "));
            assert_eq!(body.matches(&url).count(),1);
            assert!(body.contains("A &amp; B") && body.ends_with("<p>Body</p>"));
        }
    }

    #[test]
    fn original_avif_and_absolute_links() {
        let origin = "https://example.org";
        let cover = format!("{origin}{}", COVERS[0]);
        let text = with_cover(
            origin,
            &format!(
                r#"<img src="{}"><strong>text</strong><a href="/blog">news</a><script>alert()</script>"#,
                COVERS[0]
            ),
            &cover,
            "Title",
        );
        assert_eq!(text.matches(".avif").count(), 1);
        assert!(
            text.contains(&cover)
                && text.contains("<b>text</b>")
                && text.contains("https://example.org/blog")
        );
        assert!(!text.contains("script"));
        assert!(!with_cover(origin, "<p>Text</p>", "", "").contains("<img"));
    }
}

#[test]
fn old_editor_urls_are_restricted_to_the_catalog() {
    for cover in COVERS {
        let version = cover.replace("/static/", "/static/v/0123456789abcdef01234567/");
        assert_eq!(canonical_cover(&version), cover);
        assert_eq!(canonical_cover(cover), cover);
        assert!(crate::asset_links::html(format!(r#"<input value="{cover}">"#)).contains(cover));
        for bad in [version.replace("01234","xyzab"), format!("{version}?foo"),
            version.replace("editorial", "../editorial"),version.replace("editorial","other")] {
            assert_eq!(canonical_cover(&bad), bad);
        }
    }
}
