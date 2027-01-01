//! One rendering policy for the editor, incoming mail, news and the blog.
use pulldown_cmark::{BlockQuoteKind, Event, Options, Parser, Tag, TagEnd, html};
use std::collections::HashMap;

pub(crate) fn options() -> Options {
    Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_GFM
        | Options::ENABLE_DEFINITION_LIST
        | Options::ENABLE_SUBSCRIPT
        | Options::ENABLE_SUPERSCRIPT
}

fn note_id(tag: &str, id: &str) -> bool {
    let prefix = if tag == "sup" { "ed-ref-" } else { "ed-note-" };
    id.strip_prefix(prefix)
        .is_some_and(|s| (1..=6).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit()))
}

// Reapply this on read too, including translated or older HTML. No arbitrary
// element names, CSS, remote images, author-supplied fragment IDs or controls.
pub(crate) fn clean(input: &str) -> String {
    let mut policy = ammonia::Builder::default();
    for tag in ["td", "th"] {
        policy.add_allowed_classes(tag, ["ed-left", "ed-right", "ed-center"]);
    }
    policy
        .add_allowed_classes(
            "blockquote",
            [
                "markdown-alert-tip",
                "markdown-alert-note",
                "markdown-alert-warning",
                "markdown-alert-important",
                "markdown-alert-caution",
            ],
        )
        .add_allowed_classes("strong", ["ed-label"])
        .add_allowed_classes("span", ["ed-done", "ed-todo"])
        .add_allowed_classes("div", ["ed-note"])
        .add_tag_attributes("div", ["id"])
        .add_tag_attributes("sup", ["id"])
        .add_tags(["mark"])
        .rm_tag_attributes("img", &["srcset"])
        .attribute_filter(|tag, attr, value| {
            let valid = match (tag, attr) {
                ("img", "src") => crate::routes::media::editor_image_allowed(value),
                (_, "id") => note_id(tag, value),
                _ => true,
            };
            valid.then(|| value.into())
        })
        .clean(input)
        .to_string()
}

fn label(kind: BlockQuoteKind) -> &'static str {
    match kind {
        BlockQuoteKind::Note => "ⓘ Примечание",
        BlockQuoteKind::Tip => "💡 Совет",
        BlockQuoteKind::Important => "📌 Важно",
        BlockQuoteKind::Warning => "⚠ Внимание",
        BlockQuoteKind::Caution => "⚠ Осторожно",
    }
}

// CommonMark treats intra-word delimiters literally. Support compact numeric
// indices (H~2~O, м^2^) and highlighted text, only inside plain text runs.
// Use source offsets to keep escapes, entities, links and code untouched.
fn inline<'a>(s: &'a str, out: &mut Vec<Event<'a>>) {
    let mut start = 0;
    for (pos, marker) in s.match_indices(['^', '~', '=']) {
        if pos < start {
            continue;
        }
        let (open, close, text, end) = if marker == "=" {
            let Some(tail) = s[pos..].strip_prefix("==") else {
                continue;
            };
            let Some((text, _)) = tail.split_once("==") else {
                break;
            };
            if text.trim() != text || text.is_empty() || text.starts_with('=') {
                continue;
            }
            ("<mark>", "</mark>", text, pos + text.len() + 4)
        } else {
            if !s[..pos].ends_with(char::is_alphanumeric) {
                continue;
            }
            let tail = &s[pos + 1..];
            let digits = tail.bytes().take(6).take_while(u8::is_ascii_digit).count();
            if digits == 0 || !tail[digits..].starts_with(marker) {
                continue;
            }
            let (open, close) = if marker == "^" {
                ("<sup>", "</sup>")
            } else {
                ("<sub>", "</sub>")
            };
            (open, close, &tail[..digits], pos + digits + 2)
        };
        if start < pos {
            out.push(Event::Text(s[start..pos].into()));
        }
        out.push(Event::InlineHtml(open.into()));
        out.push(Event::Text(text.into()));
        out.push(Event::InlineHtml(close.into()));
        start = end;
    }
    if start < s.len() {
        out.push(Event::Text(s[start..].into()));
    }
}

pub(crate) fn events(content: &str) -> Vec<Event<'_>> {
    let mut out = Vec::new();
    let mut input = Parser::new_ext(content, options())
        .into_offset_iter()
        .peekable();
    let mut literal = false;
    while let Some((event, mut range)) = input.next() {
        match &event {
            Event::Start(Tag::CodeBlock(_) | Tag::Image { .. }) => literal = true,
            Event::End(TagEnd::CodeBlock | TagEnd::Image) => literal = false,
            Event::Text(text)
                if !literal
                    && text.as_ref() == &content[range.clone()]
                    && !content[..range.start].ends_with('\\') =>
            {
                while let Some((Event::Text(next), r)) = input.peek() {
                    if r.start != range.end || next.as_ref() != &content[r.clone()] {
                        break;
                    }
                    range.end = r.end;
                    input.next();
                }
                inline(&content[range], &mut out);
                continue;
            }
            _ => (),
        }
        out.push(event);
    }
    out
}

pub(crate) fn render(content: &str) -> String {
    // Only numeric ordinals reach HTML attributes. Number in reading order
    // even when a definition precedes its first reference.
    let mut notes = HashMap::new();
    let events = events(content);
    for event in &events {
        if let Event::FootnoteReference(name) = event {
            let next = notes.len() + 1;
            notes.entry(name.clone()).or_insert((next, false));
        }
    }
    let mut out = String::new();
    let stream = events.into_iter().flat_map(|event| {
        let mut after = None;
        let item = match event {
            Event::TaskListMarker(true) => Event::Html(r#"<span class="ed-done" title="Выполнено">☑</span> "#.into()),
            Event::TaskListMarker(false) => Event::Html(r#"<span class="ed-todo" title="Предстоит">☐</span> "#.into()),
            Event::Start(Tag::BlockQuote(Some(kind))) => {
                after = Some(Event::Html(format!(r#"<strong class="ed-label">{}</strong>"#,label(kind)).into()));
                event
            }
            Event::FootnoteReference(name) => {
                let next = notes.len() + 1;
                let (n,seen) = notes.entry(name).or_insert((next, false));
                let id = if *seen { String::new() } else {format!(r#" id="ed-ref-{n}""#)};
                *seen = true;
                Event::Html(format!(r##"<sup{id}><a href="#ed-note-{n}" title="К сноске {n}">[{n}]</a></sup>"##).into())
            }
            Event::Start(Tag::FootnoteDefinition(name)) => {
                let prefix = if let Some((n,_)) = notes.get(&name) {
                    format!(r##"<div class="ed-note" id="ed-note-{n}"><a href="#ed-ref-{n}" title="Вернуться к тексту">↩ {n}</a> "##)
                } else {
                    r#"<div class="ed-note">"#.to_owned()
                };
                Event::Html(prefix.into())
            }
            Event::End(TagEnd::FootnoteDefinition) => Event::Html("</div>\n".into()),
            event => event,
        };
        std::iter::once(item).chain(after)
    });
    html::push_html(&mut out, stream);
    // pulldown emits inline table styles. Convert only those three values
    // to fixed CSS classes before stripping all style attributes.
    if out.contains("<table>") {
        for align in ["left", "right", "center"] {
            for tag in ["td", "th"] {
                out = out.replace(
                    &format!(r#"<{tag} style="text-align: {align}">"#),
                    &format!(r#"<{tag} class="ed-{align}">"#),
                );
            }
        }
    }
    clean(&out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn article_markup_mixed_and_safe_on_read() {
        let source = "## Разбор\n\n**Важное** и _курсив_ со сноской[^word]. Ещё[^word].\n\n> [!TIP]\n> **Совет** на двух\n> строках.\n\n- [x] Сделано\n- [ ] Проверить\n\n| Параметр | Цена |\n|:---:|---:|\n| А | ~~20~~ 10 |\n\nH~2~O, м^2^. ==Итог==.\n\nТермин\n: Определение\n\n[^word]: Пример `кода`.\n\n```html\n<b>Код</b>\n```";
        let result = clean(&render(source));
        for part in [
            "<h2>Разбор</h2>",
            "<strong>Важное</strong>",
            "<em>курсив</em>",
            r#"class="markdown-alert-tip""#,
            "💡 Совет",
            "☑",
            "☐",
            r#"class="ed-right""#,
            r#"class="ed-center""#,
            "<del>20</del>",
            "<sub>2</sub>",
            "<sup>2</sup>",
            "<mark>Итог</mark>",
            "<dt>Термин</dt>",
            "<dd>",
            "<code>кода</code>",
            "&lt;b&gt;Код&lt;/b&gt;",
            r##"href="#ed-ref-1""##,
        ] {
            assert!(result.contains(part), "{part} missing in {result}");
        }
        assert_eq!(result.matches("id=\"ed-ref-1\"").count(), 1);
        assert_eq!(result.matches("href=\"#ed-note-1\"").count(), 2);
        assert_eq!(result.matches("id=\"ed-note-1\"").count(), 1);
        assert!(!result.contains("<input"));
    }

    #[test]
    fn article_markup_code_escapes_and_alerts() {
        let literals = render("`==a==` и \\==b==\n\n```\nx^2^ ==c==\n```");
        assert!(
            !literals.contains("<mark>") && !literals.contains("<sup>"),
            "{literals}"
        );
        for (marker, title) in [
            ("TIP", "Совет"),
            ("IMPORTANT", "Важно"),
            ("NOTE", "Примечание"),
            ("WARNING", "Внимание"),
            ("CAUTION", "Осторожно"),
        ] {
            let html = render(&format!("> [!{marker}]\n> Текст."));
            assert!(html.contains(title) && html.contains("Текст."), "{html}");
        }
    }

    #[test]
    fn article_markup_restricts_attributes_and_links() {
        let html = render(
            "Один[^a] и два[^b]\n\n[^b]: Второй.\n[^a]: Первый.\n\n[ссылка](javascript:bad)\n\n<div class=\"hidden\" id=\"admin\">Текст<script>stop</script><img src=\"https://example.org/i\" onerror=\"bad\"><sup id=\"ed-ref-x\">A</sup><table tabindex=\"7\" style=\"display:none\"></table></div>",
        );
        for part in [
            "javascript:",
            "hidden",
            "admin",
            "script",
            "example.org",
            "onerror",
            "ed-ref-x",
            "tabindex",
            "style=",
        ] {
            assert!(!html.contains(part), "{html}");
        }
        assert!(html.contains("ed-note-2"));
        assert!(html.contains("ed-note-1"));
    }
}
