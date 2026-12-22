// Public pages only, one fixed origin, no redirects, cookies or marketplace credentials.
use super::{
    auth::require_same_origin,
    media::{clean_editor_html, seller_id},
};
use crate::{error::AppError, state::AppState};
use axum::{Json, extract::State, http::HeaderMap};
use serde_json::{Value, json};
use std::time::Duration;
use uuid::Uuid;
const ROOT: &str = "https://liveopencart.ru/";
static LIMIT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
fn profile(s: &str) -> bool {
    s.strip_prefix(ROOT).is_some_and(|p| {
        (2..=80).contains(&p.len())
            && p.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
            && p != ".."
    })
}
fn links(html: &str) -> Vec<String> {
    let doc = dom_query::Document::from(html);
    let mut result = Vec::new();
    for link in doc.select(".product-thumb .name a").iter() {
        let Some(raw) = link.attr("href") else {
            continue;
        };
        let Ok(mut url) = url::Url::parse(&raw) else {
            continue;
        };
        url.set_query(None);
        url.set_fragment(None);
        let s = url.to_string();
        if s.len() < 600
            && s.starts_with("https://liveopencart.ru/opencart-moduli-shablony/moduli/")
            && !result.contains(&s)
        {
            result.push(s)
        }
        if result.len() == 30 {
            break;
        }
    }
    result
}
pub(super) fn is_trial(title: &str) -> bool {
    let name = title.to_lowercase();
    ["ознакомительн", "пробн", "бесплатно 30 дней", "trial"]
        .iter()
        .any(|needle| name.contains(needle))
}
fn card(html: &str, owner: &str, options: &[(i64, String, String)]) -> Option<Value> {
    let doc = dom_query::Document::from(html);
    let attr = |selector: &str, key: &str| doc.select(selector).attr(key).map(|v| v.to_string());
    if attr("a[title='Все товары автора']", "href")?.trim_end_matches('/') != owner {
        return None;
    }
    let id = attr("input[name=product_id]", "value")?
        .parse::<u64>()
        .ok()?;
    let title = doc.select("h1").text().trim().to_owned();
    let trial = is_trial(&title);
    let old = doc
        .select(".price")
        .iter()
        .next()?
        .select(".price-old")
        .text()
        .replace(['₽', ' ', '\u{00a0}', '\u{202f}'], "");
    let special = doc
        .select(".price")
        .iter()
        .next()?
        .select(".price-old")
        .length()
        > 0;
    let price = attr("meta[property='og:price:amount']", "content").filter(|p| {
        super::seller_products::amount(p).is_some_and(|v| v > 0)
            && attr("meta[property='og:price:currency']", "content").as_deref() == Some("RUB")
    });
    let base = if special {
        super::seller_products::amount(&old)
            .filter(|v| *v > 0)
            .map(|_| old)
    } else {
        price.clone()
    };
    let review = trial || price.is_none() || base.is_none() || title.chars().count() > 160;
    let images = doc
        .select("a[href]")
        .iter()
        .filter_map(|a| a.attr("href").map(|u| u.to_string()))
        .filter(|url| {
            url.starts_with("https://liveopencart.ru/image/data/products/")
                && url.len() < 500
                && !url.contains(['?', '#'])
        })
        .collect::<std::collections::BTreeSet<_>>();
    let changes = doc
        .select("#tab-whatsnew")
        .text()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let mut php_values = Vec::new();
    let mut cms_values = Vec::new();
    let summary = attr("meta[property='og:description']", "content")?
        .chars()
        .take(400)
        .collect::<String>();
    doc.select("#tab-description img,#tab-description iframe,#tab-description script,#tab-description style").remove();
    let content = clean_editor_html(&doc.select("#tab-description").inner_html());
    if content.trim().is_empty() || content.len() > 60000 || title.is_empty() || summary.is_empty()
    {
        return None;
    }
    let mut ids = Vec::new();
    let mut unknown = Vec::new();
    for span in doc.select("#tab-attribute .attribute span").iter() {
        let val = span.text().trim().to_lowercase();
        let (kind, target) = if let Some(php) = val.strip_prefix("php ") {
            php_values.push(php.to_string());
            ("php", php)
        } else if val.starts_with("opencart ")
            || val.starts_with("ocstore ")
            || val.starts_with("livestore ")
        {
            cms_values.push(span.text().trim().to_owned());
            (
                "cms",
                match val.as_str() {
                    "opencart 4.1" => "opencart 4.1.x",
                    "opencart 4.0" => "opencart 4.0.x",
                    "opencart 3.*" => "opencart 3.0.x",
                    "ocstore 3.*" => "ocstore 3.0.x",
                    v => v,
                },
            )
        } else {
            continue;
        };
        if let Some((id, _, _)) = options
            .iter()
            .find(|(_, k, label)| k == kind && label.to_lowercase() == target)
        {
            ids.push(*id)
        } else {
            unknown.push(val)
        }
    }
    ids.sort_unstable();
    ids.dedup();
    Some(
        json!({"title":title,"summary":summary,"price":base,"effective":price,"trial":trial,"review_only":review,
        "special":special,"php":php_values,"cms":cms_values,"images":images,"changes":changes.chars().take(500).collect::<String>(),"content":content,"slug":format!("live-{id}"),"external_id":format!("live:{id}"),"specs":ids,"unmatched":unknown}),
    )
}
// Candidates are advisory only. Names, including near matches, never authorise updates.
fn words(title: &str) -> Vec<String> {
    title
        .to_lowercase()
        .replace('ё', "е")
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| {
            !matches!(
                *s,
                "модуль"
                    | "модуля"
                    | "для"
                    | "opencart"
                    | "ocstore"
                    | "в"
                    | "на"
                    | "и"
                    | "по"
                    | "через"
                    | "от"
                    | "без"
                    | "с"
                    | "к"
            )
        })
        .map(str::to_owned)
        .collect()
}
pub(super) fn similarity(source: &str, local: &str) -> u8 {
    let a = words(source);
    let b = words(local);
    if a.is_empty() || b.is_empty() {
        return 0;
    }
    if a == b {
        return 100;
    }
    if ["lite", "pro", "premium"]
        .iter()
        .any(|tier| a.iter().any(|w| w == tier) != b.iter().any(|w| w == tier))
    {
        return 0;
    }
    let same_prefix = a.iter().zip(&b).take_while(|(l, r)| l == r).count();
    let distinctive = |w: &String| {
        w.chars().count() >= 5
            && !matches!(
                w.as_str(),
                "быстрый"
                    | "вход"
                    | "модули"
                    | "редактор"
                    | "массовый"
                    | "товаров"
                    | "оплата"
                    | "менеджер"
                    | "поиск"
                    | "индексация"
                    | "склад"
                    | "google"
                    | "авторизация"
                    | "заказов"
                    | "каталог"
                    | "доставка"
                    | "установка"
            )
    };
    if same_prefix >= 2 && (same_prefix >= 3 || a[0].chars().count() + a[1].chars().count() >= 8) {
        return 90;
    }
    if distinctive(&b[0]) && a.contains(&b[0]) {
        return 80;
    }
    if distinctive(&a[0]) && b.contains(&a[0]) {
        return 70;
    }
    0
}
fn compare(item: &mut Value, own: &[Value]) {
    let title = item["title"].as_str().unwrap_or_default();
    let trial = item["trial"] == true;
    let mut hits = own
        .iter()
        .filter_map(|m| {
            let name = m["title"].as_str()?;
            let linked = m["external_id"].is_string() && m["external_id"] == item["external_id"];
            let score = if linked { 110 } else { similarity(title, name) };
            if score == 0 {
                return None;
            }
            let mut v = m.clone();
            v["reason"] = json!(match score {
                110 => "Идентификатор источника",
                100 => "Название",
                _ if trial => "Возможная основная версия",
                _ => "Сходное название",
            });
            Some((score, v))
        })
        .collect::<Vec<_>>();
    hits.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    if let Some((best, _)) = hits.first() {
        let best = *best;
        let candidates = hits
            .into_iter()
            .take_while(|(rank, _)| *rank == best)
            .take(4)
            .map(|(_, m)| m)
            .collect::<Vec<_>>();
        item["matches"] = Value::Array(candidates.iter().map(|m| m["slug"].clone()).collect());
        item["candidates"] = Value::Array(candidates);
    }
}
const CATALOG: &str = r#"
SELECT jsonb_build_object('id',m.id,'slug',m.slug,'title',m.title,'version',m.current_version,
 'status',m.status,'price',m.price_kopecks,'effective',module_public_unit_price(m.id,m.price_kopecks),
 'cover',m.cover_url,'gallery',jsonb_array_length(m.gallery_media),'php',m.compatible_php,
 'cms',ARRAY(SELECT coalesce((SELECT b.label FROM cms_builds b WHERE b.code=build LIMIT 1),build)
    FROM unnest(m.compatible_builds) build),'external_id',r.external_id,
 'docs',ARRAY(SELECT d.title FROM module_docs_pages d WHERE d.module_id=m.id ORDER BY d.sort_order LIMIT 50),
 'releases',files.approved,'check_versions',files.check_versions)
FROM modules m CROSS JOIN LATERAL (
 SELECT count(*) AS approved,array_agg(f.version ORDER BY f.version)
   FILTER(WHERE f.security_scan_status IS DISTINCT FROM 'clean') AS check_versions
 FROM module_releases f WHERE f.module_id=m.id AND f.release_status='approved'
) files LEFT JOIN import_rows r ON r.seller=m.seller_id AND r.module_id=m.id AND r.source_id=$2 AND r.phase='saved'
WHERE m.seller_id=$1 ORDER BY m.id
"#;

async fn read(c: &reqwest::Client, url: &str) -> Option<String> {
    let mut res = c.get(url).send().await.ok()?;
    if !res.status().is_success() {
        return None;
    }
    let mut data = Vec::new();
    while let Some(chunk) = res.chunk().await.ok()? {
        if data.len() + chunk.len() > 1_500_000 {
            return None;
        }
        data.extend_from_slice(&chunk);
    }
    String::from_utf8(data).ok()
}
#[derive(serde::Deserialize)]
pub struct Source {
    id: Uuid,
}
pub async fn preview(
    State(s): State<AppState>,
    h: HeaderMap,
    Json(input): Json<Source>,
) -> Result<axum::response::Response, AppError> {
    require_same_origin(&s, &h)?;
    let seller = seller_id(&s, &h).await?;
    let _permit = LIMIT
        .try_acquire()
        .map_err(|_| AppError::BadRequest("Перенос уже выполняется.".into()))?;
    let owner=sqlx::query_scalar::<_,String>("UPDATE import_sources SET last_preview=now() WHERE id=$1 AND seller=$2 AND phase='verified' AND (last_preview IS NULL OR last_preview<now()-interval '2 minutes') RETURNING address").bind(input.id).bind(seller).fetch_optional(&s.db).await?.filter(|v|profile(v)).ok_or(AppError::Forbidden)?;
    let client = reqwest::Client::builder()
        .https_only(true)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .user_agent("MirOpenCart/1.0 author-approved catalog preview")
        .build()
        .map_err(|_| AppError::Forbidden)?;
    let html = read(&client, &owner)
        .await
        .ok_or_else(|| AppError::BadRequest("Не удалось прочитать профиль".into()))?;
    let options=sqlx::query_as::<_,(i64,String,String)>("SELECT o.id,g.kind,o.label FROM spec_options o JOIN spec_groups g ON g.id=o.group_id WHERE g.kind IN ('cms','php')").fetch_all(&s.db).await?;
    let own = sqlx::query_scalar::<_, Value>(CATALOG)
        .bind(seller)
        .bind(input.id)
        .fetch_all(&s.db)
        .await?;
    let mut errors = Vec::new();
    let mut rows = Vec::new();
    let urls = links(&html);
    let total = urls.len();
    let start = std::time::Instant::now();
    for url in &urls {
        if start.elapsed() > Duration::from_secs(24) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(450)).await;
        let Some(mut item) = read(&client, url)
            .await
            .and_then(|html| card(&html, &owner, &options))
        else {
            errors.push(url);
            continue;
        };
        item["source_url"] = json!(url);
        compare(&mut item, &own);
        rows.push(item)
    }
    let valid=sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM import_sources i JOIN users u ON u.id=i.seller WHERE i.id=$1 AND i.seller=$2 AND i.phase='verified' AND u.is_seller AND u.seller_status='approved' AND NOT u.is_anonymized)").bind(input.id).bind(seller).fetch_one(&s.db).await?;
    if !valid {
        return Err(AppError::Forbidden);
    }
    Ok(super::session::no_store(Json(
        json!({"modules":rows,"total":total,"errors":errors,"skipped":total-rows.len()-errors.len()}),
    )))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restricted() {
        assert!(profile("https://liveopencart.ru/varyagnord"));
        assert!(!profile("https://liveopencart.ru.example.org/varyagnord"));
        assert_eq!(
            links(
                r#"<div class="product-thumb"><div class="name"><a href="https://liveopencart.ru/opencart-moduli-shablony/uslugi/x">x</a><a href="https://example.org/a">x</a><a href="https://liveopencart.ru/opencart-moduli-shablony/moduli/x?comment=1">x</a></div></div>"#
            ),
            vec!["https://liveopencart.ru/opencart-moduli-shablony/moduli/x"]
        );
    }
    #[test]
    #[ignore = "local public snapshots"]
    fn live_example() {
        let owner = "https://liveopencart.ru/varyagnord";
        let html = std::fs::read_to_string(std::env::var("GR04_CARD").unwrap()).unwrap();
        let items =
            links(&std::fs::read_to_string(std::env::var("GR04_PROFILE").unwrap()).unwrap());
        assert_eq!(items.len(), 7);
        let item = card(
            &html,
            owner,
            &[
                (1, "php".into(), "8.2".into()),
                (2, "php".into(), "8.3".into()),
            ],
        )
        .unwrap();
        assert_eq!(item["specs"], json!([1]));
        assert_eq!(item["price"], "4900");
        assert_eq!(item["external_id"], "live:3200");
        assert!(card(&html, "https://liveopencart.ru/someone", &[]).is_none());
    }
}

#[derive(serde::Deserialize)]
pub struct Proof {
    id: Uuid,
    issue: bool,
}
fn contains_proof(html: &str, token: Uuid) -> bool {
    let doc = dom_query::Document::from(html);
    let bio = doc.select(".manufacturer-description .manufacturer-desc-full");
    bio.length() == 1
        && bio
            .text()
            .split_whitespace()
            .any(|word| word == format!("miro-verify-{token}"))
}
pub async fn proof(
    State(s): State<AppState>,
    h: HeaderMap,
    Json(input): Json<Proof>,
) -> Result<Json<Value>, AppError> {
    require_same_origin(&s, &h)?;
    let seller = seller_id(&s, &h).await?;
    let addr=sqlx::query_scalar::<_,String>("SELECT address FROM import_sources WHERE id=$1 AND seller=$2 AND phase='pending' AND proved_at IS NULL").bind(input.id).bind(seller).fetch_optional(&s.db).await?.filter(|v|profile(v)).ok_or(AppError::Forbidden)?;
    if input.issue {
        sqlx::query("UPDATE import_sources SET challenge=gen_random_uuid(),expires=now()+interval '20 minutes' WHERE id=$1 AND seller=$2 AND phase='pending' AND (challenge IS NULL OR expires<=now())").bind(input.id).bind(seller).execute(&s.db).await?;
        return Ok(Json(json!({"ok":true})));
    }
    let _permit = LIMIT
        .try_acquire()
        .map_err(|_| AppError::BadRequest("Повторите через минуту.".into()))?;
    let token=sqlx::query_scalar::<_,Uuid>("UPDATE import_sources SET last_preview=now() WHERE id=$1 AND seller=$2 AND phase='pending' AND challenge IS NOT NULL AND expires>now() AND (last_preview IS NULL OR last_preview<now()-interval '20 seconds') RETURNING challenge").bind(input.id).bind(seller).fetch_optional(&s.db).await?.ok_or(AppError::Forbidden)?;
    let client = reqwest::Client::builder()
        .https_only(true)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .user_agent("MirOpenCart/1.0 author profile verification")
        .build()
        .map_err(|_| AppError::Forbidden)?;
    let page = read(&client, &addr).await.ok_or(AppError::Forbidden)?;
    if !contains_proof(&page, token) {
        return Err(AppError::BadRequest("Код не найден.".into()));
    }
    let count=sqlx::query("UPDATE import_sources SET proved_at=now(),expires=NULL,challenge=NULL,last_preview=NULL WHERE id=$1 AND seller=$2 AND challenge=$3 AND expires>now() AND phase='pending'").bind(input.id).bind(seller).bind(token).execute(&s.db).await?.rows_affected();
    if count != 1 {
        return Err(AppError::Forbidden);
    }
    Ok(Json(json!({"ok":true})))
}

#[test]
fn proof_is_scoped() {
    let token = Uuid::now_v7();
    let html = format!(
        "<div class='manufacturer-description'><div class='manufacturer-desc-full'>miro-verify-{token}</div></div>"
    );
    assert!(contains_proof(&html, token));
    assert!(!contains_proof(&html, Uuid::now_v7()));
    assert!(!contains_proof(
        &format!("<div class='review'>miro-verify-{token}</div>"),
        token
    ));
}

#[test]
fn separates_editions_and_product_names() {
    assert_eq!(
        similarity("Стриж 3 [Бесплатно 30 дней]", "Стриж Lite — Яндекс ID"),
        0
    );
    assert!(similarity("Т-Банк Эквайринг для OpenCart", "Т‑Банк Эквайринг") > 0);
    assert!(
        similarity(
            "Массовый редактор-индексатор «Сапсан»",
            "Сапсан — массовый редактор"
        ) > 0
    );
    assert_eq!(similarity("Google Shopping", "Google Indexing API"), 0);
}
#[tokio::test]
#[ignore = "Prepared seven-card snapshots and isolated seeded database"]
async fn seven_card_preview() {
    let root = std::path::PathBuf::from(std::env::var("GR7_SNAPSHOTS").unwrap());
    let pool = sqlx::PgPool::connect(&std::env::var("GR04_TEST_DATABASE").unwrap())
        .await
        .unwrap();
    let own = sqlx::query_scalar::<_, Value>(CATALOG)
        .bind(
            sqlx::query_scalar::<_, Uuid>(
                "SELECT seller_id FROM modules WHERE slug='shelf-manager'",
            )
            .fetch_one(&pool)
            .await
            .unwrap(),
        )
        .bind(Uuid::nil())
        .fetch_all(&pool)
        .await
        .unwrap();
    let options=sqlx::query_as::<_,(i64,String,String)>("SELECT o.id,g.kind,o.label FROM spec_options o JOIN spec_groups g ON g.id=o.group_id WHERE g.kind IN ('cms','php')").fetch_all(&pool).await.unwrap();
    let mut out = vec![];
    let urls = links(&std::fs::read_to_string(root.join("profile")).unwrap());
    assert_eq!(urls.len(), 7);
    for (i, (name, base)) in [
        ("indexnow", 1899),
        ("strizh", 4900),
        ("google-indexing-api", 1990),
        ("sapsan", 1450),
        ("shelf-manager", 1200),
        ("strizh", 0),
        ("tbank-acquiring", 900),
    ]
    .iter()
    .enumerate()
    {
        let mut item = card(
            &std::fs::read_to_string(root.join(format!("live{i}"))).unwrap(),
            "https://liveopencart.ru/varyagnord",
            &options,
        )
        .unwrap();
        compare(&mut item, &own);
        assert_eq!(item["matches"], json!([name]), "index {i}");
        assert!(item["cms"].as_array().is_some_and(|v| !v.is_empty()));
        if i == 5 {
            assert!(item["price"].is_null() && item["review_only"] == true && item["trial"] == true)
        } else {
            assert_eq!(item["price"], base.to_string())
        }
        item["source_url"] = json!(urls[i]);
        out.push(item)
    }
    if let Ok(path) = std::env::var("GR7_RESULT") {
        std::fs::write(path, serde_json::to_vec(&out).unwrap()).unwrap()
    }
}

#[test]
#[ignore = "Read-only comparison of selected local distribution archives"]
fn inspect_local_packages() {
    for path in std::env::split_paths(&std::env::var_os("GR7_PACKAGES").unwrap()) {
        let bytes = std::fs::read(path).unwrap();
        let report = crate::services::release_scanner::scan_zip_bytes(&bytes);
        println!(
            "{} {} {} {:?}",
            report.ocmod_summary.version,
            report.package_format,
            report.status,
            report
                .findings
                .iter()
                .map(|finding| &finding.code)
                .collect::<Vec<_>>()
        );
    }
}
