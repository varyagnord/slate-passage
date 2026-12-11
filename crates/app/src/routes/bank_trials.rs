//! Test-bank requests are independent of customer orders, licenses and the ledger.
use super::{
    auth::{AdminSession, require_same_origin},
    bank_events::acquiring_token,
};
use crate::{error::AppError, state::AppState};
use axum::{
    Form,
    extract::{Extension, State},
    http::HeaderMap,
    response::Redirect,
};
use serde::Deserialize;
use serde_json::{Value, json};

const TOCHKA: &str = "https://enter.tochka.com/sandbox/v2/acquiring/v1.0/payments";
const TBANK: &str = "https://securepay.tinkoff.ru/v2";
#[derive(Deserialize)]
pub struct Trial {
    provider: String,
    method: String,
}

async fn tochka(http: &reqwest::Client, method: &str, id: &str) -> anyhow::Result<&'static str> {
    let request = json!({"Data":{"customerCode":"1234567ab","merchantId":"200000000001097","amount":10,"ttl":5,
        "purpose":"Проверка API в песочнице","paymentMode":[method],"paymentLinkId":id}});
    let issued: Value = http
        .post(TOCHKA)
        .bearer_auth("sandbox.jwt.token")
        .json(&request)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let op = issued
        .pointer("/Data/operationId")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("Missing operation"))?;
    anyhow::ensure!(
        op.len() <= 120 && op.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-'),
        "Invalid operation"
    );
    anyhow::ensure!(
        issued
            .pointer("/Data/paymentLink")
            .and_then(Value::as_str)
            .is_some(),
        "Missing payment link"
    );
    let found: Value = http
        .get(format!("{TOCHKA}/{op}"))
        .bearer_auth("sandbox.jwt.token")
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let next = found
        .pointer("/Data/Operation/0")
        .ok_or_else(|| anyhow::anyhow!("Missing status"))?;
    if next["operationId"] == op && next["paymentLinkId"] == id {
        Ok("Песочница вернула ссылку и статус для номера проверки.")
    } else {
        Ok(
            "Оба метода ответили. Песочница вернула демонстрационные данные с другими идентификаторами.",
        )
    }
}

async fn tbank_call(
    http: &reqwest::Client,
    method: &str,
    mut payload: Value,
    secret: &str,
) -> anyhow::Result<Value> {
    payload["Token"] = json!(
        acquiring_token(&payload, secret.to_owned())
            .ok_or_else(|| anyhow::anyhow!("Invalid request"))?
    );
    let response: Value = http
        .post(format!("{TBANK}/{method}"))
        .json(&payload)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    anyhow::ensure!(
        response["Success"] == true && response["ErrorCode"] == "0",
        "Terminal declined the request"
    );
    Ok(response)
}

async fn tbank(http: &reqwest::Client, method: &str, id: &str) -> anyhow::Result<&'static str> {
    let terminal = std::env::var("TBANK_DEMO_TERMINAL")?;
    let pass = std::env::var("TBANK_DEMO_PASSWORD")?;
    anyhow::ensure!(
        terminal.ends_with("DEMO") && !pass.is_empty(),
        "DEMO terminal required"
    );
    let init = json!({"TerminalKey":terminal,"OrderId":id,"Amount":1000,"Description":"Проверка оформления лицензии",
        "Receipt":{"Email":"sandbox@example.invalid","Taxation":"usn_income","Items":[{"Name":"Право использования тестового модуля",
        "Price":1000,"Amount":1000,"Quantity":1,"Tax":"none","PaymentMethod":"full_payment","PaymentObject":"intellectual_activity"}]}});
    let reply = tbank_call(http, "Init", init, &pass).await?;
    let payment = reply["PaymentId"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("Missing payment ID"))?;
    anyhow::ensure!(
        reply["OrderId"] == id
            && reply["TerminalKey"] == terminal
            && reply["Amount"] == 1000
            && reply["PaymentURL"].as_str().is_some(),
        "Order mismatch"
    );
    if method == "sbp" {
        let qr=tbank_call(http,"GetQr",json!({"TerminalKey":terminal,"PaymentId":payment,"DataType":"PAYLOAD","PaymentMethod":"SBP"}),&pass).await?;
        anyhow::ensure!(
            qr["PaymentId"] == payment && qr["Data"].as_str().is_some(),
            "QR mismatch"
        );
    }
    let status = tbank_call(
        http,
        "GetState",
        json!({"TerminalKey":terminal,"PaymentId":payment}),
        &pass,
    )
    .await?;
    anyhow::ensure!(
        status["PaymentId"] == payment
            && status["TerminalKey"] == terminal
            && status["OrderId"] == id
            && status["Amount"] == 1000,
        "Status mismatch"
    );
    Ok(
        "Тестовый терминал подтвердил создание платёжной ссылки и данные заказа. Списания не выполнялись.",
    )
}

pub async fn check(
    State(s): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    h: HeaderMap,
    Form(f): Form<Trial>,
) -> Result<Redirect, AppError> {
    require_same_origin(&s, &h)?;
    if actor.user_id != super::admin_access::OWNER || !actor.fresh {
        return Err(AppError::Forbidden);
    }
    if !matches!(f.method.as_str(), "card" | "sbp")
        || !matches!(f.provider.as_str(), "tbank" | "tochka")
    {
        return Err(AppError::BadRequest(
            "Выберите банк и способ оплаты.".into(),
        ));
    }
    if f.provider == "tbank"
        && (!std::env::var("TBANK_DEMO_TERMINAL").is_ok_and(|v| v.ends_with("DEMO"))
            || !std::env::var("TBANK_DEMO_PASSWORD").is_ok_and(|v| !v.is_empty()))
    {
        return Err(AppError::BadRequest(
            "Укажите терминал DEMO и его пароль в серверных настройках Т-Банка.".into(),
        ));
    }
    if !crate::services::auth::permit(&s.db, "bank-contract-test", &f.provider, 3, 60).await? {
        return Err(AppError::BadRequest("Повторите через минуту.".into()));
    }
    let id = uuid::Uuid::now_v7();
    let http = reqwest::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(8))
        .build()
        .map_err(anyhow::Error::from)?;
    let result = if f.provider == "tochka" {
        tochka(&http, &f.method, &id.to_string()).await
    } else {
        tbank(&http, &f.method, &id.to_string()).await
    };
    let label = result.unwrap_or(
        "Не удалось подтвердить ответ. Проверьте настройки, доступность API и журнал терминала.",
    );
    sqlx::query(
        "INSERT INTO acquiring_trials(id,owner_id,provider,method,result) VALUES($1,$2,$3,$4,$5)",
    )
    .bind(id)
    .bind(actor.user_id)
    .bind(f.provider)
    .bind(f.method)
    .bind(label)
    .execute(&s.db)
    .await?;
    Ok(Redirect::to("/admin/payments#bank-test"))
}
