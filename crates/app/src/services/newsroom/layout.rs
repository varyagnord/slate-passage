use super::*;
use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};

pub(super) const GUIDE: &str = r#"Сначала реши, что читатель сможет сделать после статьи. Заголовок конкретный, без рубрик и обещаний роста. В анонсе дай новую деталь. Начни с узнаваемого затруднения. Дай один явно условный пример с развязкой. Укажи, где заканчивается действие правила или эксперимента. Назови наблюдаемый результат и что делать, если он другой. Убери повторные пересказы шагов, общие выводы, кальки, канцелярит, лишние цитаты и выдуманные цифры. Не ссылайся на номера фрагментов. В каждом абзаце одна новая мысль. Не копируй фразы из источников.

Пиши для телефона. Абзацы до 450 символов, короткие **выделения** для ключевых решений. В таблице сопоставь варианты или ошибки. Вынеси в совет один полезный нюанс, выбери по смыслу знак из 💡, 🔎, ⚠️, ✅, 📌, 🧭, 🛠️. Не пиши названия полей структуры в статье, включая «Проверяемый результат», «Граница применения», «Условный пример». Без «Знакомо?», вставок английских слов и жаргона. Названия полей интерфейса пиши в обратных кавычках и поясняй по-русски. Не приписывай ошибке одну причину без диагностики. Избегай декоративных эмодзи в заголовках."#;

fn words(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

pub(super) fn inspect(d: &DraftContent, sources: &[Value]) -> Result<()> {
    let mut tables = 0;
    let mut rows = 0;
    let mut list = false;
    let mut strong = false;
    let mut callout = false;
    let mut headings = 0;
    let mut inside_quote = false;
    let mut icons = 0;
    let mut visible = String::new();
    let mut cell = None;
    for event in Parser::new_ext(
        &d.content,
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH,
    ) {
        match event {
            Event::Start(Tag::Table(cols)) => {
                tables += 1;
                ensure!(
                    (2..=3).contains(&cols.len()),
                    "Сократи таблицу до двух или трёх колонок."
                );
            }
            Event::Start(Tag::TableRow) => rows += 1,
            Event::Start(Tag::TableCell) => cell = Some(0),
            Event::End(TagEnd::TableCell) => cell = None,
            Event::Start(Tag::Strong) => strong = true,
            Event::Start(Tag::List(_)) => list = true,
            Event::Start(Tag::Heading {
                level: HeadingLevel::H2,
                ..
            }) => headings += 1,
            Event::Start(Tag::BlockQuote(_)) => inside_quote = true,
            Event::End(TagEnd::BlockQuote(_)) => inside_quote = false,
            Event::Text(s) | Event::Code(s) => {
                if let Some(n) = cell.as_mut() {
                    *n += s.chars().count();
                    ensure!(*n <= 150, "Сократи каждую ячейку до 150 знаков.");
                }
                let count = s.chars().filter(|c| "💡🔎⚠✅📌🧭🛠".contains(*c)).count();
                icons += count;
                callout |= inside_quote && count > 0;
                visible.push_str(&s);
                visible.push(' ');
            }
            Event::Start(Tag::Link { .. } | Tag::Image { .. } | Tag::CodeBlock(_))
            | Event::Html(_)
            | Event::InlineHtml(_) => anyhow::bail!("Удали ссылки, HTML и блоки кода."),
            _ => (),
        }
    }
    ensure!(
        (3..=5).contains(&headings) && strong && list,
        "Нужны 3–5 заголовков ##, выделение и список с пустыми строками вокруг."
    );
    ensure!(
        tables == 1 && (2..=5).contains(&rows),
        "Нужна одна таблица с заголовком и 2–5 строками данных. Отдели её пустыми строками."
    );
    ensure!(
        callout && icons <= 3,
        "Нужен отдельный совет в виде > 💡 **Проверка.** Текст. Не больше трёх значков в статье."
    );
    let lower = format!("{} {} {}", d.title, d.excerpt, visible).to_lowercase();
    for bad in [
        "проверяемый результат:",
        "граница применения",
        "границы применения",
        "знакомо?",
        " comes ",
        " should ",
        " must ",
        " which ",
        " when ",
        " with ",
        "развязка:",
        "что говорят две справки",
        "условный пример:",
        "завершённым заказу",
    ] {
        ensure!(
            !lower.contains(bad),
            "Убери оборот «{bad}», изложи мысль естественно по-русски."
        );
    }
    let tokens = words(&lower);
    for pair in tokens.windows(2) {
        if matches!(
            pair[0].as_str(),
            "виден" | "видна" | "показан" | "показана" | "остался" | "осталась"
        ) && matches!(
            pair[1].as_str(),
            "два"
                | "две"
                | "три"
                | "четыре"
                | "пять"
                | "несколько"
                | "2"
                | "3"
                | "4"
                | "5"
        ) {
            anyhow::bail!(
                "Согласуй число в выражении «{} {}». Проверь и заголовок.",
                pair[0],
                pair[1]
            );
        }
    }
    let mpn_source = sources.iter().any(|s| {
        words(s["excerpt"].as_str().unwrap_or_default())
            .iter()
            .any(|w| w == "mpn")
    });
    for sentence in lower.split(['.', '!', '?', '|', '\n']) {
        if mpn_source
            && sentence.contains("бренд")
            && sentence.contains("модел")
            && !sentence.contains("mpn")
        {
            anyhow::bail!(
                "Не подменяй MPN названием модели. Сохрани точное название атрибута и условия или опусти частный случай."
            );
        }
        if sentence.contains("совпа")
            && (sentence.contains("не подтвержден") || sentence.contains("не подтверждён"))
            && (sentence.contains("код") || sentence.contains("номер"))
        {
            anyhow::bail!(
                "Равенство кодов не позволяет судить об их достоверности. Сверь с производителем независимо от совпадения."
            );
        }
        if sentence.contains("групп")
            && sentence.contains("вариант")
            && sentence.contains("идентификатор")
        {
            ensure!(
                !["должны совпада", "совпадают", "должны быть одинаков"]
                    .iter()
                    .any(|v| sentence.contains(v))
                    || sentence.contains("не должны")
                    || sentence.contains("не совпадают"),
                "Раздели общий идентификатор группы и собственные коды вариантов. Не требуй равенства разных ключей."
            );
        }
        if ["артикул", "sku", "идентификатор"]
            .iter()
            .any(|term| sentence.contains(term))
        {
            ensure!(
                ![
                    "очист",
                    "очищ",
                    "обнул",
                    "стира",
                    "сотрите",
                    "удал",
                    "перезапи"
                ]
                .iter()
                .any(|verb| sentence.contains(verb)),
                "Не предлагай стирать или заменять идентификаторы. Опиши только проверку копии выгрузки."
            );
        }
    }
    let tokens = words(&visible);
    let mut seen = std::collections::HashSet::new();
    ensure!(
        !tokens.windows(16).any(|w| !seen.insert(w)),
        "Удали повторяющиеся предложения и дублирующие шаги."
    );
    for s in sources {
        let source = words(s["excerpt"].as_str().unwrap_or_default());
        ensure!(
            !source.windows(16).any(|w| seen.contains(w)),
            "Перескажи длинные заимствования своими словами на русском."
        );
    }
    Ok(())
}

pub(super) fn render(mut md: String, refs: &[&Value]) -> Result<(String, String)> {
    ensure!(refs.len() == 2, "pair");
    md.push_str("\n\n## Источники");
    for (n, a) in refs.iter().enumerate() {
        let address = a["url"].as_str().ok_or_else(|| anyhow::anyhow!("url"))?;
        let url = url::Url::parse(address)?;
        ensure!(
            url.scheme() == "https"
                && url.host_str().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && !address.contains(['(', ')', '<', '>', '[', ']', '\\'])
                && !address.contains(char::is_whitespace),
            "format"
        );
        md.push_str(&format!(
            "\n\n{}. [{}]({address})",
            n + 1,
            url.host_str()
                .unwrap_or_default()
                .trim_start_matches("www.")
        ));
    }
    let html = crate::routes::media::clean_editor_html(&crate::routes::news::markdown(&md));
    ensure!(
        html.matches("href=").count() == 2
            && html.contains("<table>")
            && html.contains("<blockquote>"),
        "format"
    );
    Ok((md, html))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> DraftContent {
        DraftContent {
            content: "## Варианты\n\nПроверьте **цвет** [1].\n\n## Остатки\n\n|Цвет|Остаток|\n|---|---|\n|Белый|0|\n|Синий|3|\n\n## Проверка\n\n1. Откройте карточку [2].\n2. Сравните данные.\n\n> 💡 **Совет.** Сверьте `SKU`.".into(),
            ..Default::default()
        }
    }

    #[test]
    fn rendered_news_retains_format_and_only_source_links() {
        let d = sample();
        inspect(&d, &[]).unwrap();
        let a = json!({"url":"https://docs.opencart.com/en/"});
        let b = json!({"url":"https://support.google.com/example"});
        let (_, html) = render(d.content.clone(), &[&a, &b]).unwrap();
        for tag in [
            "<table>",
            "<blockquote>",
            "<strong>",
            "<ol>",
            "<code>",
            "<h2>",
            "💡",
        ] {
            assert!(html.contains(tag), "{html}");
        }
        for bad in [
            "https://user@example.com",
            "http://example.com",
            "https://example.com/)",
        ] {
            assert!(render(d.content.clone(), &[&a, &json!({"url":bad})]).is_err());
        }
    }

    #[test]
    fn product_attribute_names_are_not_interchangeable() {
        let mut d = sample();
        let source = json!({"excerpt":"Submit brand and MPN."});
        d.content.push_str("\n\nПередайте бренд и модель.");
        assert!(inspect(&d, std::slice::from_ref(&source)).is_err());
        d.content = d.content.replace("модель", "номер производителя MPN");
        inspect(&d, &[source]).unwrap();
    }

    #[test]
    fn malformed_layout_copies_and_external_elements_fail() {
        let mut bad_title = sample();
        bad_title.title = "Три цвета, а виден два".into();
        assert!(inspect(&bad_title, &[]).is_err());
        bad_title.title = "Три цвета, а видны два".into();
        inspect(&bad_title, &[]).unwrap();
        for bad in [
            "Артикул очищают.",
            "Сравните идентификатор группы с идентификаторами вариантов: они должны совпадать.",
            "Удалите SKU.",
            "[магазин](https://example.com)",
            "![снимок](x)",
            "<iframe>",
            "> <script>",
        ] {
            let mut d = sample();
            d.content.push_str(&format!("\n\n{bad}"));
            assert!(inspect(&d, &[]).is_err());
        }
        for key in ["💡", "|---|---|", "## Остатки", "|Белый|0|"] {
            let mut d = sample();
            d.content = d.content.replace(key, "");
            assert!(inspect(&d, &[]).is_err());
        }
        let passage = "один два три четыре пять шесть семь восемь девять десять одиннадцать двенадцать тринадцать четырнадцать пятнадцать шестнадцать";
        let mut d = sample();
        d.content.push_str(&format!("\n\n{passage}"));
        assert!(inspect(&d, &[json!({"excerpt":passage})]).is_err());
        d.content.push_str(&format!("\n\n{passage}"));
        assert!(inspect(&d, &[]).is_err());
    }
}

pub(super) const STRUCTURE: &str = r#"Сервер сам ставит ##, номера шагов, знак цитаты >, разметку таблицы и маркеры источников. Не вставляй их в поля. Напиши цельную статью объёмом ориентировочно 3000–4500 знаков с пробелами. Если тема раскрыта короче, не добавляй текст для объёма. Строго такой JSON:
{"title":"до 95 знаков","excerpt":"до 180 знаков","lead":"конкретная ситуация","background":"заголовок","first":"единственный короткий абзац с фактами только первого источника","second":"единственный короткий абзац с фактами только второго","example":"заголовок","case":"явно условный пример, разделяй абзацы двойным переносом","header":["Ситуация","Что проверить"],"rows":[["...","..."],["...","..."]],"outcome":"чем закончился пример","practice":"заголовок","steps":["конкретное действие","действие","действие"],"icon":"💡","tip":"как обнаружить ошибку и что делать в этом случае"}.
В примере возьми один товар или одну пару для сравнения, без выдуманных сводок и статистики. Запрещено советовать менять или очищать действующие идентификаторы, артикулы, ключи и учётные данные. Проверяй на копии. При обсуждении аналитики не делай вывод об источнике заказа из отсутствия метки или слов покупателя. Нужна отдельная группа «источник неизвестен». В rows 2–5 пар по 1–90 знаков на ячейку. В steps 3–5 шагов. В полях допустимы **акценты** и обратные кавычки. Не используй квадратные скобки даже для атрибутов товара, вертикальные черты, угловые скобки, URL и HTML. Ограничься двумя проверяемыми опорными фактами. Вне first и second только применение этих фактов, условный пример и советы. Не добавляй новые утверждения о функциях систем или санкциях. Если переданы замечания feedback, исправь их все в первую очередь, убери спорный факт из всех полей."#;

pub(super) fn compose(v: &Value) -> Result<String> {
    let field = |key: &str| {
        v[key]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow::anyhow!("Заполни поле {key}."))
    };
    let mut blocks = Vec::new();
    let heading = |key| -> Result<String> { Ok(format!("## {}", field(key)?)) };
    blocks.push(field("lead")?.to_owned());
    blocks.push(heading("background")?);
    for (i, key) in ["first", "second"].iter().enumerate() {
        blocks.push(format!("{} [{}]", field(key)?, i + 1));
    }
    blocks.push(heading("example")?);
    let example = field("case")?;
    let lower = example.to_lowercase().replace('ё', "е");
    // A closed partition cannot acquire another group without a new population.
    if let Some((_, tail)) = lower.split_once("остальн") {
        ensure!(
            ![
                "еще у части",
                "еще часть",
                "еще у нескольких",
                "еще несколько",
                "еще одна группа"
            ]
            .iter()
            .any(|phrase| tail.contains(phrase)),
            "Выборка уже полностью распределена. Удали лишнюю группу или покажи один товар без расчёта долей."
        );
    }
    blocks.push(example.to_owned());
    fn row(value: &Value) -> Result<String> {
        let cells = value
            .as_array()
            .filter(|r| r.len() == 2)
            .ok_or_else(|| anyhow::anyhow!("В строке таблицы нужны две ячейки."))?;
        let mut line = String::from("|");
        for c in cells {
            let s = c.as_str().unwrap_or_default().trim();
            ensure!(
                !s.is_empty() && !s.contains(['|', '\r', '\n']),
                "Заполни ячейки без переносов строк и вертикальных черт."
            );
            line.push_str(&format!(" {s} |"));
        }
        Ok(line)
    }
    let mut table = vec![row(&v["header"])?, "| --- | --- |".into()];
    for r in v["rows"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("Заполни rows."))?
    {
        table.push(row(r)?);
    }
    let mut keys = std::collections::HashSet::new();
    for line in table.iter().skip(2) {
        let key = words(line.split('|').nth(1).unwrap_or_default());
        ensure!(
            !key.is_empty() && keys.insert(key),
            "Убери пустые или повторные строки таблицы."
        );
    }
    blocks.push(table.join("\n"));
    blocks.push(field("outcome")?.to_owned());
    blocks.push(heading("practice")?);
    let mut steps = vec![];
    for s in v["steps"]
        .as_array()
        .filter(|s| (3..=5).contains(&s.len()))
        .ok_or_else(|| anyhow::anyhow!("Нужно 3–5 шагов."))?
    {
        let step = s.as_str().unwrap_or_default().trim();
        ensure!(!step.is_empty(), "Пустой шаг.");
        steps.push(format!("{}. {step}", steps.len() + 1));
    }
    blocks.push(steps.join("\n"));
    let icon = match v["icon"].as_str() {
        Some(x @ ("🔎" | "⚠️" | "✅" | "📌" | "🧭" | "🛠️")) => x,
        _ => "💡",
    };
    blocks.push(format!("> {icon} **Подсказка.** {}", field("tip")?));

    let body = blocks.join("\n\n");
    ensure!(
        body.matches("[1]").count() == 1 && body.matches("[2]").count() == 1,
        "Удали все маркеры источников из полей. Их задаёт сервер."
    );
    Ok(body)
}

#[cfg(test)]
mod composition_tests {
    use super::*;

    #[test]
    fn structured_fields_own_their_markup_and_source_order() {
        let mut v = json!({
            "lead":"Как сверить варианты?", "background":"Условия", "first":"Магазин.",
            "second":"Сервис.", "example":"Пример", "case":"Пусть есть два цвета.",
            "header":["Товар","Действие"],"rows":[["Белый","Сверить"],["Синий","Открыть"]],
            "outcome":"Выбрали белый.", "practice":"Шаги",
            "steps":["Откройте.","Сравните.","Сохраните."], "icon":"<img>",
            "tip":"Проверьте цвет.", "result":"Цвет совпадает."
        });
        let md = compose(&v).unwrap();
        assert!(md.contains("Магазин. [1]\n\nСервис. [2]"));
        assert!(md.contains("> 💡 **Подсказка.**"));
        inspect(
            &DraftContent {
                content: md,
                ..Default::default()
            },
            &[],
        )
        .unwrap();
        let mut inconsistent = v.clone();
        inconsistent["case"] =
            json!("У четырёх ошибка. У остальных шести всё верно. Ещё у части другое значение.");
        assert!(compose(&inconsistent).is_err());
        v["rows"][0][0] = json!("синий!");
        assert!(compose(&v).is_err());
        v["rows"][0][0] = json!("Товар|Цена");
        assert!(compose(&v).is_err());
        v["rows"][0][0] = json!("Товар");
        v["steps"] = json!([]);
        assert!(compose(&v).is_err());
    }
}
