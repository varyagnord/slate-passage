use reqwest::Method;
use serde_json::{Value, json};
use url::Url;

use super::{Connection, Credentials, Job, MOSCOW, api_json, dates, request, snapshot};
use crate::state::AppState;

const GOOGLE: &str = "https://www.googleapis.com/webmasters/v3/sites";
const YANDEX: &str = "https://api.webmaster.yandex.net/v4/user";

fn segment(value: &str) -> String {
    url::form_urlencoded::byte_serialize(value.as_bytes())
        .collect::<String>()
        .replace('+', "%20")
}

fn properties(state: &AppState) -> [&Url; 2] {
    [&state.config.primary_origin, &state.config.docs_origin]
}

async fn get(state: &AppState, token: &Credentials, url: &str) -> anyhow::Result<Value> {
    api_json(request(state, Method::GET, url, token)).await
}

async fn webmaster_snapshot(state: &AppState, token: &Credentials, url: &str) -> Value {
    let Ok(response) = request(state, Method::GET, url, token).send().await else {
        return json!({"status":"Сеть или тайм-аут API"});
    };
    let status = response.status();
    let Ok(data) = response.json::<Value>().await else {
        return json!({"status":format!("API HTTP {status}"),"http_status":status.as_u16()});
    };
    if status.is_success() {
        return data;
    }
    let code = data["error_code"].as_str().unwrap_or_default();
    let label = match code {
        "HOST_NOT_INDEXED" => "Сайт ещё не проиндексирован",
        "HOST_NOT_LOADED" => "Вебмастер ещё подготавливает данные сайта",
        "HOST_NOT_FOUND" => "Вебмастер не нашёл ресурс по этому идентификатору",
        "HOST_NOT_VERIFIED" => "Нужно подтвердить права на ресурс в Вебмастере",
        _ => return json!({"status":format!("API HTTP {status}"),"http_status":status.as_u16()}),
    };
    json!({"status":label,"error_code":code,"http_status":status.as_u16()})
}

async fn yandex_hosts(state: &AppState, token: &Credentials) -> anyhow::Result<(i64, Value)> {
    let user = get(state, token, &format!("{YANDEX}/")).await?;
    let id = user["user_id"]
        .as_i64()
        .ok_or_else(|| anyhow::anyhow!("Нет ID Яндекс Вебмастера"))?;
    let hosts = get(state, token, &format!("{YANDEX}/{id}/hosts/")).await?;
    Ok((id, hosts))
}

fn yandex_host<'a>(origin: &Url, hosts: &'a Value) -> Option<&'a str> {
    hosts["hosts"]
        .as_array()?
        .iter()
        .find(|row| {
            row["verified"].as_bool() == Some(true)
                && row["ascii_host_url"]
                    .as_str()
                    .or_else(|| row["host_url"].as_str())
                    .and_then(|value| Url::parse(value).ok())
                    .is_some_and(|url| url.origin() == origin.origin())
        })
        .and_then(|row| row["host_id"].as_str())
}

pub async fn sync(state: &AppState, conn: &Connection, token: &Credentials) -> anyhow::Result<()> {
    let (begin, end) = dates(
        30,
        2,
        if conn.provider == "google" {
            time::UtcOffset::UTC
        } else {
            MOSCOW
        },
    );
    if conn.provider == "google" {
        let sites = get(state, token, GOOGLE).await?;
        sqlx::query("UPDATE promotion_connections SET discovered=$2 WHERE provider=$1")
            .bind("google")
            .bind(Value::Array(sites["siteEntry"].as_array().cloned().unwrap_or_default()))
            .execute(&state.db)
            .await?;
        for origin in properties(state) {
            let resource = origin.as_str();
            let verified = sites["siteEntry"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|entry| {
                    entry["siteUrl"].as_str() == Some(resource)
                        && entry["permissionLevel"] != "siteUnverifiedUser"
                });
            if !verified {
                continue;
            }
            let base = format!("{GOOGLE}/{}", segment(resource));
            let maps = get(state, token, &format!("{base}/sitemaps")).await?;
            snapshot(state, "google", "sitemaps", resource, maps).await?;
            for (kind, scope, dimensions) in [
                ("web", "overall", vec!["date"]),
                ("web", "overall", vec!["page"]),
                ("web", "overall", vec!["page", "query"]),
                ("image", "overall", vec!["date"]),
                ("video", "overall", vec!["date"]),
                ("news", "overall", vec!["date"]),
                ("discover", "overall", vec!["date"]),
                ("googleNews", "overall", vec!["date"]),
                ("webMultimodal", "overall", vec!["date"]),
                ("web", "generativeAi", vec!["page"]),
                ("webMultimodal", "generativeAi", vec!["date"]),
                ("discover", "generativeAi", vec!["date"]),
            ] {
                let report = format!("{kind}_{scope}_{}", dimensions.join("_"));
                let response = api_json(
                    request(
                        state,
                        Method::POST,
                        &format!("{base}/searchAnalytics/query"),
                        token,
                    )
                    .json(
                        &json!({"startDate":begin,"endDate":end,"type":kind,"scope":scope,
                        "dataState":"final","dimensions":dimensions,"rowLimit":1000}),
                    ),
                )
                .await;
                match response {
                    Ok(data) => snapshot(state,"google",&report,resource,json!({"date_from":begin,"date_to":end,"rows":data["rows"],"period_zone":"America/Los_Angeles"})).await?,
                    Err(error) if scope=="generativeAi" => snapshot(state,"google",&report,resource,json!({"status":error.to_string()})).await?,
                    Err(error) => return Err(error),
                }
            }
        }
        return Ok(());
    }

    let (id, hosts) = yandex_hosts(state, token).await?;
    sqlx::query("UPDATE promotion_connections SET discovered=$1 WHERE provider='webmaster'")
        .bind(Value::Array(hosts["hosts"].as_array().cloned().unwrap_or_default()))
        .execute(&state.db)
        .await?;
    for origin in properties(state) {
        let Some(host) = yandex_host(origin, &hosts) else {
            continue;
        };
        let base = format!("{YANDEX}/{id}/hosts/{}", segment(host));
        for (report, endpoint) in [
            ("overview", "summary"),
            ("diagnostics", "diagnostics/"),
            ("sitemaps", "sitemaps/"),
            ("index_history", "indexing/history/"),
            ("in_search", "search-urls/in-search/history"),
            ("important", "important-urls/"),
            ("recrawl_quota", "recrawl/quota/"),
            ("recrawl", "recrawl/queue/"),
        ] {
            let stored = webmaster_snapshot(state, token, &format!("{base}/{endpoint}")).await;
            snapshot(state, "webmaster", report, origin.as_str(), stored).await?;
        }
        for kind in ["QUERY", "URL"] {
            let data = api_json(
                request(
                    state,
                    Method::POST,
                    &format!("{base}/query-analytics/list"),
                    token,
                )
                .json(&json!({"text_indicator":kind,"limit":100})),
            )
            .await?;
            snapshot(state, "webmaster", kind, origin.as_str(), data).await?;
        }
    }
    Ok(())
}

pub async fn action(
    state: &AppState,
    conn: &Connection,
    token: &Credentials,
    job: &Job,
) -> anyhow::Result<String> {
    let target = Url::parse(&job.target)?;
    let origin = properties(state)
        .into_iter()
        .find(|o| o.origin() == target.origin())
        .ok_or_else(|| anyhow::anyhow!("Адрес должен принадлежать витрине или документации"))?;
    anyhow::ensure!(
        target.query().is_none()
            && target.fragment().is_none()
            && target.username().is_empty()
            && target.password().is_none(),
        "Нужен канонический URL"
    );
    if job.action == "sitemap" {
        anyhow::ensure!(target.path() == "/sitemap.xml", "Используйте карту сайта");
    } else {
        let published:bool=sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM public_search_pages WHERE on_docs=$1 AND
            CASE WHEN lang='ru' THEN path ELSE '/'||lang||path END=$2
            UNION ALL SELECT FROM public_video_reviews WHERE NOT $1 AND '/module/'||slug||'/reviews/'||anchor=$2)"
        ).bind(origin==&state.config.docs_origin).bind(target.path()).fetch_one(&state.db).await?;
        anyhow::ensure!(published, "Страница отсутствует в публичной карте сайта");
    }
    if conn.provider == "google" {
        if job.action == "sitemap" {
            let endpoint = format!(
                "{GOOGLE}/{}/sitemaps/{}",
                segment(origin.as_str()),
                segment(target.as_str())
            );
            api_json(request(state, Method::PUT, &endpoint, token)).await?;
            return Ok("Карта передана в Search Console".into());
        }
        anyhow::ensure!(
            job.action == "inspect",
            "Google URL Inspection проверяет индекс"
        );
        let data = api_json(
            request(
                state,
                Method::POST,
                "https://searchconsole.googleapis.com/v1/urlInspection/index:inspect",
                token,
            )
            .json(&json!({"inspectionUrl":target,"siteUrl":origin,"languageCode":"ru"})),
        )
        .await?;
        snapshot(state, "google", "inspection", target.as_str(), data).await?;
        return Ok("Проверка URL завершена".into());
    }
    let (id, hosts) = yandex_hosts(state, token).await?;
    let host = yandex_host(origin, &hosts)
        .ok_or_else(|| anyhow::anyhow!("Права на домен не подтверждены"))?;
    let base = format!("{YANDEX}/{id}/hosts/{}", segment(host));
    if job.action == "sitemap" {
        let maps = get(state, token, &format!("{base}/user-added-sitemaps")).await
            .map_err(|e| { let label=format!("Проверка карт Яндекса — {e}"); e.context(label) })?;
        if maps["sitemaps"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|m| m["sitemap_url"] == target.as_str())
        {
            return Ok("Карта уже добавлена".into());
        }
        api_json(
            request(
                state,
                Method::POST,
                &format!("{base}/user-added-sitemaps"),
                token,
            )
            .json(&json!({"url":target})),
        )
        .await.map_err(|e| {let label=format!("Отправка карты Яндексу — {e}"); e.context(label)})?;
        return Ok("Карта передана в Яндекс Вебмастер".into());
    }
    anyhow::ensure!(job.action == "recrawl", "Действие недоступно");
    let quota = get(state, token, &format!("{base}/recrawl/quota/")).await?;
    anyhow::ensure!(
        quota["daily_quota_remainder"].as_i64().unwrap_or(0) > 0,
        "Квота переобхода исчерпана"
    );
    let queued = get(state, token, &format!("{base}/recrawl/queue/")).await?;
    if queued["requests"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|item| {
            item["url"] == target.as_str()
                && matches!(item["state"].as_str(), Some("IN_PROGRESS" | "QUEUED"))
        })
    {
        return Ok("Адрес уже в очереди переобхода".into());
    }
    let data = api_json(
        request(
            state,
            Method::POST,
            &format!("{base}/recrawl/queue/"),
            token,
        )
        .json(&json!({"url":target})),
    )
    .await?;
    snapshot(state, "webmaster", "recrawl_request", target.as_str(), data).await?;
    Ok("Страница передана на переобход".into())
}
