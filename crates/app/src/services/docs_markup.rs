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
}
