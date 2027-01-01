//! Only this renderer adds markup. Copy and model output are plain text.
use super::*;
use miropencart_templates::AnnouncementStyle;

pub(super) struct Copy {
    pub lead: String,
    pub points: Vec<String>,
    focus: String,
    quote: String,
}

impl Copy {
    pub(super) fn plain(lead: &str) -> Self {
        Self {
            lead: clean(lead, 220),
            points: vec![],
            focus: String::new(),
            quote: String::new(),
        }
    }

    pub(super) fn checked(value: &Value, facts: &str, body: &str) -> Option<Self> {
        let (lead, points) = teaser(value, facts)?;
        // Do not allow the model to invent an emphasis or attribute a new statement.
        let focus = value["focus"]
            .as_str()
            .map(str::trim)
            .filter(|s| {
                (2..=64).contains(&s.chars().count())
                    && lead.contains(s)
                    && facts.contains(&s.to_lowercase())
            })
            .unwrap_or_default()
            .to_owned();
        let quote = value["quote"]
            .as_str()
            .map(str::trim)
            .filter(|s| {
                (12..=145).contains(&s.chars().count())
                    && !s.contains(['<', '>', '@', '[', ']', '*', '#', '\n', '\r'])
                    && safe_text(s,145,facts)
                    && *s != lead
                    && !points.iter().any(|p| p == s)
                    && body.lines().any(|line| {
                        line.trim()
                            .strip_prefix('>')
                            .is_some_and(|q| q.trim() == *s)
                    })
            })
            .unwrap_or_default()
            .to_owned();
        Some(Self {
            lead,
            points,
            focus,
            quote,
        })
    }
}

fn symbol(title: &str) -> &'static str {
    let title = title.to_lowercase();
    for (keys, emoji) in [
        (&["достав", "склад", "заказ", "импорт", "прайс"][..], "📦"),
        (&["оплат", "касс", "чек", "банк"], "💳"),
        (&["безопас", "парол", "вход", "защит"], "🔐"),
        (&["ошиб", "настрой", "исправ"], "🛠️"),
        (&["реклам", "telegram", "соцсет", "маркетинг"], "📣"),
        (&["аналит", "статист", "продаж"], "📊"),
        (&["модул", "расширен"], "🧩"),
    ] {
        if keys.iter().any(|key| title.contains(key)) {
            return emoji;
        }
    }
    "📝"
}

fn lead_html(copy: &Copy, style: &AnnouncementStyle, max: bool) -> String {
    let text = clean(&copy.lead, 220);
    let focus = if !copy.focus.is_empty() {
        Some(copy.focus.as_str())
    } else {
        text.split_whitespace()
            .map(|w| w.trim_matches([',', '.', ')', '(', '!', '?', ':', '«', '»']))
            .find(|w| w.starts_with(|c: char| c.is_ascii_digit()) && w.chars().count() <= 24)
    };
    let mut lead = escape_html(&text);
    if style.highlight
        && let Some(part) = focus
        && let Some((before, after)) = text.split_once(part)
        && !before.ends_with(char::is_alphanumeric)
        && !after.starts_with(char::is_alphanumeric)
    {
        let tag = if max { "mark" } else { "b" };
        lead = format!(
            "{}<{tag}>{}</{tag}>{}",
            escape_html(before),
            escape_html(part),
            escape_html(after)
        );
    }
    if style.italic {
        format!("<i>{lead}</i>")
    } else {
        lead
    }
}

pub(super) fn render(
    provider: &str,
    title: &str,
    copy: &Copy,
    url: &str,
    button: bool,
    d: &DispatchOptions,
) -> String {
    let max = provider == "max";
    let rich = provider == "telegram" || max;
    let style = if max { &d.max_style } else { &d.telegram_style };
    let mut text = String::new();
    let headline = clean(title, 150);
    if rich && style.emoji && headline.starts_with(char::is_alphanumeric) {
        text.push_str(symbol(&headline));
        text.push(' ');
    }
    if rich && style.bold {
        text.push_str(&format!("<b>{}</b>", escape_html(&headline)));
    } else if rich {
        text.push_str(&escape_html(&headline));
    } else {
        text.push_str(&headline);
    }
    if !copy.lead.is_empty() && copy.lead != title {
        text.push_str("\n\n");
        if rich {
            text.push_str(&lead_html(copy, style, max));
        } else {
            text.push_str(&clean(&copy.lead, 220));
        }
    }
    for (i, p) in copy
        .points
        .iter()
        .take(if rich {
            style.points.min(3) as usize
        } else {
            3
        })
        .enumerate()
    {
        let marker = match (rich, style.marker.as_str()) {
            (false, _) => "•".to_string(),
            (true, "1.") => format!("{}.", i + 1),
            (true, s) => s.to_owned(),
        };
        text.push_str(if i == 0 { "\n\n" } else { "\n" });
        let point = clean(p, 105);
        text.push_str(&format!(
            "{} {}",
            escape_html(&marker),
            if rich { escape_html(&point) } else { point }
        ));
    }
    if rich && style.quotes && !copy.quote.is_empty() {
        text.push_str(&format!(
            "\n\n<blockquote>{}</blockquote>",
            escape_html(&copy.quote)
        ));
    }
    if !button || !rich {
        if rich {
            text.push_str(&format!(
                "\n\n<a href=\"{}\">{}</a>",
                escape_html(url).replace('"', "&quot;"),
                escape_html(&style.link)
            ));
        } else {
            text.push_str(&format!("\n\nЧитать на сайте → {url}"));
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_highlights_quotes_and_controlled_fallback() {
        let source = "Проверка 12 заказов\n> Сначала проверьте цены в копии магазина.";
        let mut v = json!({"lead":"Проверка 12 заказов","focus":"12 заказов","points":["Проверка цен"],"quote":"Сначала проверьте цены в копии магазина."});
        let c = Copy::checked(&v, &source.to_lowercase(), source).unwrap();
        let mut d = DispatchOptions::default();
        for (p, tag) in [("telegram", "b"), ("max", "mark")] {
            let msg = render(p, "Импорт & цены", &c, "https://a.ru", false, &d);
            assert!(msg.contains(&format!("<{tag}>12 заказов</{tag}>")));
            assert!(
                msg.contains("<blockquote>Сначала") && msg.starts_with("📦 <b>Импорт &amp; цены")
            );
        }
        v["quote"] = json!("Этой цитаты нет в тексте.");
        let other = Copy::checked(&v, &source.to_lowercase(), source).unwrap();
        assert!(other.quote.is_empty());
        d.max_style.italic = true;
        d.max_style.points = 0;
        d.max_style.highlight = false;
        d.max_style.emoji = false;
        d.max_style.bold = false;
        let msg = render("max", "Фото", &other, "https://a.ru", true, &d);
        assert_eq!(msg, "Фото\n\n<i>Проверка 12 заказов</i>");
    }
}
