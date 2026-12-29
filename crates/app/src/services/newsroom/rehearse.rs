use super::*;

/// Explicit operator command. No scheduler, run records, covers, drafts or publishing.
/// Only the normal AI usage reservation is written to the database.
pub async fn rehearse(state: &AppState) -> Result<()> {
    use std::io::Read;
    let mut raw = Vec::new();
    std::io::stdin().take(65537).read_to_end(&mut raw)?;
    ensure!(raw.len() <= 65536, "Input too large");
    let input: Value = serde_json::from_slice(&raw)?;
    let items = input["sources"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("sources"))?;
    ensure!(
        items.len() == 2 && edition::host(&items[0]) != edition::host(&items[1]),
        "pair"
    );
    let mut sources = Vec::new();
    for (i, a) in items.iter().enumerate() {
        let text = a["text"].as_str().unwrap_or_default();
        ensure!(
            !edition::host(a).is_empty() && (200..=7000).contains(&text.chars().count()),
            "source"
        );
        sources.push(json!({"ref":i+1,"publisher":edition::host(a),"date":a["date"],"title":a["title"],"excerpt":text}));
    }
    let (today,brief):(String,String)=sqlx::query_as("SELECT (now() AT TIME ZONE 'Europe/Moscow')::date::text,config->>'instructions' FROM newsroom").fetch_one(&state.db).await?;
    let p = Provider::for_task(state, Task::Editorial).await?;
    ensure!(p.settings.drafts, "disabled");
    let mut report = String::new();
    let result = edition::write(
        state,
        &p,
        Uuid::now_v7(),
        &sources,
        json!({"today":today,"history":[],"brief":brief,"angle":input["angle"]}),
        &mut report,
    )
    .await;
    let (d, quotes) = match result {
        Ok(v) => v,
        Err(e) => {
            eprintln!("{}", serde_json::to_string(&report)?);
            return Err(e);
        }
    };
    let (md, html) = layout::render(d.content, &items.iter().collect::<Vec<_>>())?;
    println!(
        "{}",
        json!({"title":d.title,"excerpt":d.excerpt,"content":md,"html":html,"report":report,"quotes":quotes})
    );
    Ok(())
}
