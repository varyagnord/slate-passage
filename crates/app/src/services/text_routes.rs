//! Only editorial workloads may opt into external processing. Never fall back across vendors.
use super::{
    ai_provider::{self, Provider},
    signature_crypto::sha256,
};
use crate::state::AppState;
use anyhow::{Context, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::OnceLock,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Vendor {
    #[default]
    Easy,
    Cloud,
    Giga,
    Alice,
}
impl Vendor {
    pub fn id(self) -> &'static str {
        match self {
            Self::Easy => "easy",
            Self::Cloud => "cloud",
            Self::Giga => "giga",
            Self::Alice => "alice",
        }
    }
    fn origin(self) -> &'static str {
        match self {
            Self::Easy => ai_provider::ORIGIN,
            Self::Cloud => "https://foundation-models.api.cloud.ru/v1",
            Self::Giga => "https://api.giga.chat/v1",
            Self::Alice => "https://llm.api.cloud.yandex.net/v1",
        }
    }
    pub fn accepts(self, model: &str, param: &str) -> bool {
        if model.len() > 120
            || !model
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"/-._".contains(&c))
        {
            return false;
        }
        match self {
            Self::Easy => false,
            Self::Alice => {
                matches!(model, "aliceai-llm" | "aliceai-llm-flash")
                    && (6..=64).contains(&param.len())
                    && param
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'-')
            }
            Self::Giga => {
                model.starts_with("GigaChat")
                    && !model.contains('/')
                    && matches!(
                        param,
                        "GIGACHAT_API_B2B" | "GIGACHAT_API_CORP" | "GIGACHAT_API_PERS"
                    )
            }
            Self::Cloud => {
                param.is_empty()
                    && (model.starts_with("GigaChat/GigaChat")
                        || model.starts_with("ai-sage/GigaChat"))
            }
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Routes {
    pub translations: Vendor,
    pub editorial: Vendor,
    pub profiles: BTreeMap<Vendor, Profile>,
}

#[derive(Serialize, Deserialize)]
pub struct Profile {
    pub model: String,
    pub param: String,
    pub models: Vec<String>,
    pub ciphertext: Vec<u8>,
}

pub async fn read(db: &sqlx::PgPool) -> sqlx::Result<(i64, sqlx::types::Json<Routes>)> {
    sqlx::query_as("SELECT revision,config FROM ai_text_routes WHERE singleton")
        .fetch_one(db)
        .await
}

pub struct External {
    vendor: Vendor,
    model: String,
    param: String,
    secret: String,
}

impl Profile {
    pub fn external(&self, vendor: Vendor) -> anyhow::Result<External> {
        ensure!(vendor.accepts(&self.model, &self.param), "Invalid profile");
        let text = ai_provider::unseal(&self.ciphertext)?;
        let secret = text
            .strip_prefix(&format!("text-v1:{}:", vendor.id()))
            .context("Wrong profile")?
            .to_owned();
        Ok(External {
            vendor,
            model: self.model.clone(),
            param: self.param.clone(),
            secret,
        })
    }
}
type Tokens = moka::future::Cache<String, (String, u64)>;
static TOKENS: OnceLock<Tokens> = OnceLock::new();
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn expiry(epoch: u64) -> u64 {
    if epoch > 10_000_000_000 {
        epoch / 1000
    } else {
        epoch
    }
}

impl External {
    // Separate trust store, no bank client identity and no redirects.
    pub async fn client(&self, state: &AppState) -> anyhow::Result<reqwest::Client> {
        if self.vendor != Vendor::Giga {
            return Ok(state.ai_http.clone());
        }
        static GIGA: tokio::sync::OnceCell<reqwest::Client> = tokio::sync::OnceCell::const_new();
        GIGA.get_or_try_init(|| async {
            let pem: String = sqlx::query_scalar(
                "SELECT pem_body FROM russian_ca_certificates WHERE id='russian_trusted_root_ca'",
            )
            .fetch_one(&state.db)
            .await?;
            super::russian_ca::fingerprint(&pem, "SBER_ROOT_CA_SHA256")?;
            Ok::<_, anyhow::Error>(
                reqwest::Client::builder()
                    .no_proxy()
                    .https_only(true)
                    .tls_certs_only([reqwest::Certificate::from_pem(pem.as_bytes())?])
                    .connect_timeout(Duration::from_secs(8))
                    .timeout(Duration::from_secs(45))
                    .redirect(reqwest::redirect::Policy::none())
                    .build()?,
            )
        })
        .await
        .cloned()
    }

    fn token_id(&self) -> String {
        sha256(format!("{}:{}", self.param, self.secret).as_bytes())
    }
    fn tokens() -> &'static Tokens {
        TOKENS.get_or_init(|| {
            Tokens::builder()
                .time_to_live(Duration::from_secs(1680))
                .max_capacity(8)
                .build()
        })
    }
    async fn auth(&self, client: &reqwest::Client) -> anyhow::Result<String> {
        if self.vendor != Vendor::Giga {
            return Ok(self.secret.clone());
        }
        let cache = Self::tokens();
        let id = self.token_id();
        if let Some((token, expires)) = cache.get(&id).await {
            if expires > now() + 60 {
                return Ok(token);
            }
            cache.invalidate(&id).await;
        }
        let (token, expires) = cache
            .try_get_with(id, async {
                let r = client
                    .post("https://ngw.devices.sberbank.ru:9443/api/v2/oauth")
                    .header("RqUID", Uuid::new_v4().to_string())
                    .header("Accept", "application/json")
                    .header("Authorization", format!("Basic {}", self.secret))
                    .form(&[("scope", &self.param)])
                    .send()
                    .await?;
                let v = Provider::response(r).await?;
                let expires = expiry(v["expires_at"].as_u64().context("Missing expiry")?);
                let token = v["access_token"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .context("Missing token")?;
                ensure!(expires > now() + 60, "Expired token");
                Ok::<_, anyhow::Error>((token.to_owned(), expires))
            })
            .await
            .map_err(|_| anyhow::anyhow!("GigaChat authorization failed"))?;
        ensure!(expires > now() + 60, "Expired token");
        Ok(token)
    }
    fn model_id(&self) -> String {
        if self.vendor == Vendor::Alice {
            format!("gpt://{}/{}", self.param, self.model)
        } else {
            self.model.clone()
        }
    }
    async fn send(
        &self,
        client: &reqwest::Client,
        request: reqwest::RequestBuilder,
    ) -> anyhow::Result<Value> {
        let mut req = request.bearer_auth(self.auth(client).await?);
        if self.vendor == Vendor::Alice {
            req = req
                .header("x-data-logging-enabled", "false")
                .header("OpenAI-Project", &self.param);
        }
        let r = ai_provider::send_text(req).await?;
        if self.vendor == Vendor::Giga && r.status() == 401 {
            Self::tokens().invalidate(&self.token_id()).await;
        }
        Provider::response(r).await
    }
    pub async fn check(&self, client: &reqwest::Client, effort:ai_provider::Effort) -> anyhow::Result<Vec<String>> {
        let mut models = if self.vendor == Vendor::Alice {
            vec!["aliceai-llm".into(), "aliceai-llm-flash".into()]
        } else {
            let reply = self
                .send(
                    client,
                    client.get(format!("{}/models", self.vendor.origin())),
                )
                .await?;
            reply["data"]
                .as_array()
                .context("No models")?
                .iter()
                .filter_map(|row| row["id"].as_str())
                .filter(|id| self.vendor.accepts(id, &self.param))
                .take(100)
                .map(str::to_owned)
                .collect()
        };
        models.sort();
        models.dedup();
        ensure!(models.contains(&self.model), "Model unavailable");
        self.complete(client, "Reply with OK only.", "OK", 64,effort)
            .await?;
        Ok(models)
    }
    fn body(&self, system: &str, input: &str, max: i32) -> Value {
        ai_provider::with_output_limit(json!({"model":self.model_id(),"temperature":0.2,"stream":false,
          "messages":[{"role":"system","content":system},{"role":"user","content":input}]}), max)
    }
    pub async fn complete(
        &self,
        client: &reqwest::Client,
        system: &str,
        input: &str,
        max: i32,
        effort:ai_provider::Effort,
    ) -> anyhow::Result<String> {
        let req = client
            .post(format!("{}/chat/completions", self.vendor.origin()))
            .json(&effort.apply(self.body(system, input, max)));
        extract(&self.send(client, req).await?)
    }
}

fn extract(payload: &Value) -> anyhow::Result<String> {
    let choice = &payload["choices"][0];
    ensure!(
        payload.get("error").is_none() && choice["finish_reason"] == "stop",
        "Incomplete model response"
    );
    Ok(choice["message"]["content"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .context("No text")?
        .to_owned())
}

pub enum Task {
    Translations,
    Editorial,
}
impl Provider {
    pub async fn for_task(state: &AppState, task: Task) -> anyhow::Result<Self> {
        let mut provider = Self::load(state).await?;
        let (_, sqlx::types::Json(cfg)) = read(&state.db).await?;
        let vendor = match task {
            Task::Translations => cfg.translations,
            Task::Editorial => cfg.editorial,
        };
        if vendor != Vendor::Easy {
            let external = cfg
                .profiles
                .get(&vendor)
                .context("No profile")?
                .external(vendor)?;
            provider.external = Some((external.client(state).await?, external));
        }
        Ok(provider)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, Router, http::HeaderMap, routing::post};

    #[test]
    fn legacy_defaults_and_restrictions() {
        let routes: Routes = serde_json::from_str("{}").unwrap();
        assert_eq!(routes.translations, Vendor::Easy);
        assert_eq!(routes.editorial, Vendor::Easy);
        assert!(routes.profiles.is_empty());
        assert!(Vendor::Cloud.accepts("ai-sage/GigaChat3.5-432B-A28B", ""));
        assert!(!Vendor::Cloud.accepts("GigaChat/GigaASR", ""));
        assert!(!Vendor::Cloud.accepts("other/model", ""));
        assert!(!Vendor::Alice.accepts("aliceai-llm", "wrong/folder"));
        assert!(!Vendor::Alice.accepts("aliceai-llm\r\n", "folder123"));
        assert!(Vendor::Giga.accepts("GigaChat-2-Pro", "GIGACHAT_API_CORP"));
        assert!(!Vendor::Giga.accepts("GigaChat-2-Pro", "unknown"));
        assert_eq!(expiry(1766300000000), expiry(1766300000));
    }

    #[test]
    fn rejected_answers() {
        for reason in [
            "length",
            "content_filter",
            "blacklist",
            "error",
            "function_call",
        ] {
            assert!(
                extract(
                    &json!({"choices":[{"finish_reason":reason,"message":{"content":"partial"}}]})
                )
                .is_err()
            );
        }
        assert!(extract(&json!({"choices":[]})).is_err());
        assert!(
            extract(&json!({"choices":[{"finish_reason":"stop","message":{"content":" "}}]}))
                .is_err()
        );
    }

    #[tokio::test]
    async fn three_vendor_contracts() {
        let app = Router::new().route(
            "/v1/chat/completions",
            post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                assert_eq!(body["messages"][0]["role"], "system");
                assert_eq!(body["messages"][1]["content"], "Question");
                assert_eq!(body["max_tokens"], 512);
                assert_eq!(body["stream"], false);
                match body["model"].as_str().unwrap() {
                    "gpt://folder123/aliceai-llm" => {
                        assert_eq!(headers["x-data-logging-enabled"], "false");
                        assert_eq!(headers["openai-project"], "folder123");
                        assert_eq!(headers["authorization"], "Bearer alice");
                    }
                    "GigaChat/GigaChat-4-37B-A3" => {
                        assert_eq!(headers["authorization"], "Bearer cloud")
                    }
                    "GigaChat-2" => assert_eq!(headers["authorization"], "Bearer short-lived"),
                    _ => panic!(),
                }
                Json(json!({"choices":[{"finish_reason":"stop","message":{"content":" Answer "}}]}))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = ai_provider::client().unwrap();
        for (vendor, model, param) in [
            (Vendor::Cloud, "GigaChat/GigaChat-4-37B-A3", ""),
            (Vendor::Alice, "aliceai-llm", "folder123"),
            (Vendor::Giga, "GigaChat-2", "GIGACHAT_API_CORP"),
        ] {
            let ext = External {
                vendor,
                model: model.into(),
                param: param.into(),
                secret: vendor.id().into(),
            };
            if vendor == Vendor::Giga {
                External::tokens()
                    .insert(ext.token_id(), ("short-lived".to_string(), now() + 600))
                    .await;
            }
            let req = client
                .post(format!("http://{addr}/v1/chat/completions"))
                .json(&ext.body("System", "Question", 512));
            let payload = ext.send(&client, req).await.unwrap();
            assert_eq!(extract(&payload).unwrap(), "Answer");
        }
        task.abort()
    }
}
