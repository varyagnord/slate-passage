//! Resolve only local raster URLs before both page caching and ETag generation.
use miropencart_templates::asset_url;
use sha2::{Digest, Sha256};
use std::{collections::HashMap, path::Path, sync::OnceLock};

static DERIVED: OnceLock<HashMap<String, String>> = OnceLock::new();

pub fn index(root: &Path) -> std::io::Result<()> {
    let dir = root.join("images");
    if !dir.is_dir() {
        return Ok(());
    }
    let mut map = HashMap::new();
    for file in std::fs::read_dir(dir)? {
        let file = file?;
        let name = file.file_name();
        let Some(name) = name.to_str() else { continue };
        if !name.ends_with(".avif")
            || !file.file_type()?.is_file()
            || !(name.contains("-card-")
                || name.ends_with("-poster.avif")
                || name.ends_with("-social.avif"))
        {
            continue;
        }
        let hash: String = Sha256::digest(std::fs::read(file.path())?).iter().take(12).map(|b|format!("{b:02x}")).collect();
        map.insert(format!("/media/images/{name}"), hash[..24].to_owned());
    }
    let _ = DERIVED.set(map);
    Ok(())
}

pub fn static_alias(path: &str) -> Option<String> {
    let key = path.strip_prefix("/static/")?;
    let key = if let Some(versioned) = key.strip_prefix("v/") {
        let (hash, name) = versioned.split_once('/')?;
        if hash.len() != 24 || !hash.bytes().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        name
    } else {
        key
    };
    let (stem, ext) = key.rsplit_once('.')?;
    if !matches!(ext, "jpg" | "png" | "webp" | "jpeg" | "gif") {
        return None;
    }
    let name = format!(
        "/static/{}.avif",
        stem.strip_suffix("-social").unwrap_or(stem)
    );
    let url = asset_url(&name);
    (url != name).then(|| url.to_owned())
}

pub fn media_alias(path: &str) -> Option<String> {
    let (stem, ext) = path.strip_prefix("/media/images/")?.rsplit_once('.')?;
    if !matches!(ext, "jpg" | "png" | "webp" | "jpeg" | "gif") {
        return None;
    }
    let id = stem.strip_suffix("-social").unwrap_or(stem);
    if uuid::Uuid::parse_str(id).ok()?.to_string() != id {
        return None;
    }
    Some(format!("/media/images/{stem}.avif"))
}

pub fn html(input: String) -> String {
    let mut output = String::new();
    let mut start = 0;
    for (i, _) in input.match_indices('/') {
        let tail = &input[i..];
        if !(tail.starts_with("/static/") || tail.starts_with("/media/images/")) || i < start {
            continue;
        }
        if !input[..i].ends_with(['"', '\'', ' ', '('])
            && !input[..i].ends_with("://miropencart.ru")
            && !input[..i].ends_with("://docs.miropencart.ru")
        {
            continue;
        }
        // Form values are persisted identifiers, not requests for versioned assets.
        if input[..i].ends_with("value=\"") || input[..i].ends_with("value='") {
            continue;
        }
        let end = tail
            .find(|c: char| !c.is_ascii_alphanumeric() && !"/_.-".contains(c))
            .unwrap_or(tail.len());
        let path = &tail[..end];
        let resolved;
        let new = if path.starts_with("/static/") {
            if path.starts_with("/static/v/") {
                continue;
            }
            if let Some(url) = static_alias(path) {
                resolved = url;
                resolved.as_str()
            } else if path.ends_with(".avif") {
                asset_url(path)
            } else {
                continue;
            }
        } else {
            let alias = media_alias(path);
            let name = alias.as_deref().unwrap_or(path);
            if let Some(hash) = DERIVED.get().and_then(|m| m.get(name))
                && !tail[end..].starts_with('?')
            {
                resolved = format!("{name}?v={hash}");
                resolved.as_str()
            } else if let Some(url) = alias {
                resolved = url;
                resolved.as_str()
            } else {
                continue;
            }
        };
        if new == path {
            continue;
        }
        output.push_str(&input[start..i]);
        output.push_str(new);
        start = i + end;
    }
    if start == 0 {
        return input;
    }
    output.push_str(&input[start..]);
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_local_registered_shapes() {
        let name = "/media/images/a79cbf4c-b7e3-5724-a80e-5be1152f3975.png";
        assert!(html(format!("<img src=\"{name}\">")).contains("3975.avif"));
        let external = format!("https://example.net{name}");
        assert_eq!(html(external.clone()), external);
        assert!(media_alias("/media/images/../a.png").is_none());
    }
}
