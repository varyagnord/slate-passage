//! Formatting shared by initial SSR, HTMX fragments and server-generated socket frames.
//! Never forward raw HTML, active extensions or image requests from private correspondence.
use pulldown_cmark::{Event, Options, Parser, html};

pub fn render(source: &str) -> String {
    let events = Parser::new_ext(source, Options::ENABLE_STRIKETHROUGH).map(|event| match event {
        Event::Html(s) | Event::InlineHtml(s) => Event::Text(s),
        Event::SoftBreak => Event::HardBreak,
        other => other,
    });
    let mut output = String::new();
    html::push_html(&mut output, events);
    ammonia::Builder::empty()
        .tags(
            [
                "p",
                "br",
                "strong",
                "em",
                "del",
                "pre",
                "code",
                "ol",
                "ul",
                "li",
                "blockquote",
                "a",
            ]
            .into(),
        )
        .add_tag_attributes("a", &["href"])
        .url_schemes(["https", "http"].into())
        .url_relative(ammonia::UrlRelative::Deny)
        .link_rel(Some("nofollow noopener noreferrer ugc"))
        .clean(&output)
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restricts_correspondence_markup() {
        let html = render(
            "**Текст**\n`<b>` [сайт](https://example.org)\n\n![x](https://pixel.invalid/a)\n\n<img src=x onerror=alert(1)>\n\n[клик](javascript:alert(1))",
        );
        assert!(html.contains("<strong>Текст</strong>") && html.contains("<code>&lt;b&gt;</code>"));
        assert!(html.contains("href=\"https://example.org"));
        assert!(
            !html.contains("<img")
                && !html.contains("href=\"javascript:")
                && !html.contains("pixel.invalid")
        );
    }
}
