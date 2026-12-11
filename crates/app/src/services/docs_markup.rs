use std::collections::HashSet;

use miropencart_templates::DocTocItem;
use pulldown_cmark::{Event, Options, Parser, html};

pub fn markdown(source: &str) -> String {
    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH;
    let events = Parser::new_ext(source, options).filter_map(|event| match event {
        Event::Html(_) | Event::InlineHtml(_) => None,
        other => Some(other),
    });
    let mut rendered = String::new();
    html::push_html(&mut rendered, events);
    rendered
}

pub fn answer(source: &str) -> String {
    ammonia::Builder::default()
        .rm_tags(&["a", "img"])
        .clean(&markdown(source))
        .to_string()
}

pub fn prepare_doc_headings(source: &str) -> (String, Vec<DocTocItem>) {
    prepare_headings(source, "")
}

pub fn prepare_headings(source: &str, prefix: &str) -> (String, Vec<DocTocItem>) {
    let mut used = collect_existing_ids(source);
    let mut toc = Vec::new();
    let mut out = String::with_capacity(source.len() + 256);
    let mut cursor = 0;

    while cursor < source.len() {
        let Some(rel) = source[cursor..].find('<') else {
            out.push_str(&source[cursor..]);
            break;
        };
        let tag_start = cursor + rel;
        out.push_str(&source[cursor..tag_start]);

        let rest = &source[tag_start..];
        let level = if starts_with_heading(rest, "h2") {
            Some(2u8)
        } else if starts_with_heading(rest, "h3") {
            Some(3u8)
        } else {
            None
        };

        let Some(level) = level else {
            out.push('<');
            cursor = tag_start + 1;
            continue;
        };

        let Some(open_end_rel) = find_tag_close(rest) else {
            out.push_str(rest);
            break;
        };
        let open_end = tag_start + open_end_rel;
        let attrs = &source[tag_start + 3..open_end];
        let close_tag = if level == 2 { "</h2>" } else { "</h3>" };

        let Some(close_rel) = find_ascii_ci(&source[open_end + 1..], close_tag) else {
            out.push_str(&source[tag_start..open_end + 1]);
            cursor = open_end + 1;
            continue;
        };
        let close_pos = open_end + 1 + close_rel;
        let inner = &source[open_end + 1..close_pos];
        let title = extract_plain_text(inner);

        let existing_id = extract_id_attr(attrs).filter(|id| !id.is_empty());
        let final_id = if let Some(existing) = &existing_id {
            existing.clone()
        } else {
            let stem = format!("{prefix}{}", slugify_heading(&title));
            let mut candidate = stem.clone();
            let mut suffix = 2usize;
            while used.contains(&candidate) {
                candidate = format!("{stem}-{suffix}");
                suffix += 1;
            }
            used.insert(candidate.clone());
            candidate
        };

        out.push_str(if level == 2 { "<h2" } else { "<h3" });
        if existing_id.is_some() {
            out.push_str(attrs);
        } else {
            out.push_str(attrs);
            out.push_str(" id=\"");
            out.push_str(&escape_attr(&final_id));
            out.push('"');
        }
        out.push('>');
        out.push_str(inner);
        out.push_str(&source[close_pos..close_pos + close_tag.len()]);

        if !title.is_empty() {
            toc.push(DocTocItem {
                id: final_id,
                title,
                level,
            });
        }
        cursor = close_pos + close_tag.len();
    }

    (out, toc)
}

fn starts_with_heading(rest: &str, tag: &str) -> bool {
    let bytes = rest.as_bytes();
    if bytes.len() < 4 || bytes[0] != b'<' {
        return false;
    }
    let tag_bytes = tag.as_bytes();
    bytes[1].eq_ignore_ascii_case(&tag_bytes[0])
        && bytes[2] == tag_bytes[1]
        && (bytes[3] == b'>' || bytes[3].is_ascii_whitespace())
}

fn find_tag_close(rest: &str) -> Option<usize> {
    let mut quote: Option<u8> = None;
    for (idx, byte) in rest.bytes().enumerate() {
        match quote {
            Some(q) if byte == q => quote = None,
            None if byte == b'"' || byte == b'\'' => quote = Some(byte),
            None if byte == b'>' => return Some(idx),
            _ => {}
        }
    }
    None
}

fn find_ascii_ci(haystack: &str, needle: &str) -> Option<usize> {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() || h.len() < n.len() {
        return None;
    }
    h.windows(n.len())
        .position(|w| w.eq_ignore_ascii_case(n))
}

fn collect_existing_ids(html: &str) -> HashSet<String> {
    let mut used = HashSet::new();
    let mut idx = 0;
    while let Some(pos) = html[idx..].find("id=") {
        let start = idx + pos + 3;
        if let Some(val) = parse_quoted_or_bare(&html[start..]) {
            if !val.is_empty() {
                used.insert(val);
            }
        }
        idx = start;
    }
    used
}

fn extract_id_attr(attrs: &str) -> Option<String> {
    let bytes = attrs.as_bytes();
    let mut i = 0;
    while i + 3 <= bytes.len() {
        let boundary = i == 0 || bytes[i - 1].is_ascii_whitespace();
        if boundary && bytes[i].eq_ignore_ascii_case(&b'i') && bytes[i + 1].eq_ignore_ascii_case(&b'd') {
            let mut j = i + 2;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'=' {
                return parse_quoted_or_bare(attrs[j + 1..].trim_start());
            }
        }
        i += 1;
    }
    None
}

fn parse_quoted_or_bare(input: &str) -> Option<String> {
    let trimmed = input.trim_start();
    let first = trimmed.as_bytes().first().copied()?;
    if first == b'"' || first == b'\'' {
        let rest = &trimmed[1..];
        let end = rest.find(first as char)?;
        Some(rest[..end].to_owned())
    } else {
        let end = trimmed
            .find(|c: char| c.is_whitespace() || c == '>')
            .unwrap_or(trimmed.len());
        Some(trimmed[..end].to_owned())
    }
}

pub fn snippet(html: &str) -> String {
    let paragraph = html.split("<p>").skip(1).filter_map(|s| s.split_once("</p>"))
        .map(|(body,_)|extract_plain_text(body)).find(|text| !text.is_empty())
        .unwrap_or_else(||extract_plain_text(html));
    if paragraph.chars().count() <= 180 {return paragraph;}
    let prefix: String = paragraph.chars().take(179).collect();
    format!("{}…", prefix.rsplit_once(' ').map_or(prefix.as_str(),|(s,_)|s))
}

fn extract_plain_text(inner: &str) -> String {
    let mut raw = String::with_capacity(inner.len());
    let mut in_tag = false;
    for ch in inner.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => raw.push(ch),
            _ => {}
        }
    }
    let decoded = raw
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&nbsp;", " ");
    decoded.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn slugify_heading(title: &str) -> String {
    let mut slug = String::new();
    let mut prev_dash = true;
    for ch in title.trim().chars().flat_map(char::to_lowercase) {
        if ch.is_alphanumeric() {
            slug.push(ch);
            prev_dash = false;
        } else if !prev_dash {
            slug.push('-');
            prev_dash = true;
        }
    }
    let trimmed = slug.trim_matches('-');
    if trimmed.is_empty() {
        "раздел".into()
    } else {
        trimmed.to_owned()
    }
}

fn escape_attr(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answer_preserves_structure_and_excludes_external_content() {
        let output = answer("1. **Установка**\n   - `archive.zip` [2]\n\n![Pixel](https://example.org/pixel)\n\n<script>bad()</script>");
        for expected in ["<ol>", "<ul>", "<strong>Установка</strong>", "<code>archive.zip</code>", "[2]"] {
            assert!(output.contains(expected), "{output}");
        }
        assert!(!output.contains("example.org") && !output.contains("bad()"));
    }

    #[test]
    fn prepares_ssr_heading_ids_and_toc() {
        let html = "<h2>Установка</h2><p>Текст</p><h3>Шаг <code>1</code></h3><h2>Установка</h2><h2 id=\"custom\">Готово</h2>";
        let (rendered, toc) = prepare_doc_headings(html);
        assert!(rendered.contains("<h2 id=\"установка\">Установка</h2>"), "{rendered}");
        assert!(rendered.contains("<h3 id=\"шаг-1\">Шаг <code>1</code></h3>"), "{rendered}");
        assert!(rendered.contains("<h2 id=\"установка-2\">Установка</h2>"), "{rendered}");
        assert!(rendered.contains("<h2 id=\"custom\">Готово</h2>"), "{rendered}");
        assert_eq!(toc.len(), 4);
        assert_eq!(toc[0].id, "установка");
        assert_eq!(toc[1].level, 3);
        assert_eq!(toc[1].title, "Шаг 1");
        assert_eq!(toc[2].id, "установка-2");
        assert_eq!(toc[3].id, "custom");
    }
}
