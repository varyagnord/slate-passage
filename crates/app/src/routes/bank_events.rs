//! Authenticated event inbox. Financial postings are reconciled against booked statements.
use crate::{error::AppError, services::signature_crypto::sha256, state::AppState};
use axum::{
    body::Bytes,
    extract::{Path, State},
    http::HeaderMap,
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::signature::{RSA_PKCS1_2048_8192_SHA256, RsaPublicKeyComponents};
use serde::Deserialize;
use serde_json::Value;
use std::{collections::BTreeMap, net::IpAddr};
use subtle::ConstantTimeEq;

fn env(name: &str) -> Result<String, AppError> {
    std::env::var(name)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .ok_or(AppError::NotFound)
}

fn source(headers: &HeaderMap, nets: &str) -> Result<(), AppError> {
    if env("TRUST_PROXY_REAL_IP")? != "1" {
        return Err(AppError::Forbidden);
    }
    let ip = headers
        .get("x-real-ip")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<IpAddr>().ok())
        .ok_or(AppError::Forbidden)?
        .to_canonical();
    let allowed = nets
        .split(',')
        .map(|s| s.trim().parse::<ipnet::IpNet>())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| AppError::Forbidden)?;
    if allowed.iter().any(|net| net.contains(&ip)) {
        Ok(())
    } else {
        Err(AppError::Forbidden)
    }
}

fn field(v: &Value, key: &str) -> Option<String> {
    let v = v.get(key)?;
    let s = match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => return None,
    };
    (!s.is_empty() && s.len() <= 160 && !s.chars().any(char::is_control)).then_some(s)
}

fn verified_jwt(compact: &[u8], jwk: &[u8]) -> Option<Value> {
    #[derive(Deserialize)]
    struct Key {
        kty: String,
        n: String,
        e: String,
    }
    let key: Key = serde_json::from_slice(jwk).ok()?;
    let token = std::str::from_utf8(compact).ok()?.trim();
    let (signed, sig) = token.rsplit_once('.')?;
    let (header, body) = signed.split_once('.')?;
    let header: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(header).ok()?).ok()?;
    if key.kty != "RSA" || header["alg"] != "RS256" || header.get("crit").is_some() {
        return None;
    }
    RsaPublicKeyComponents {
        n: URL_SAFE_NO_PAD.decode(key.n).ok()?,
        e: URL_SAFE_NO_PAD.decode(key.e).ok()?,
    }
    .verify(
        &RSA_PKCS1_2048_8192_SHA256,
        signed.as_bytes(),
        &URL_SAFE_NO_PAD.decode(sig).ok()?,
    )
    .ok()?;
    serde_json::from_slice(&URL_SAFE_NO_PAD.decode(body).ok()?).ok()
}

pub(super) fn acquiring_token(v: &Value, secret: String) -> Option<String> {
    let mut fields = BTreeMap::new();
    for (key, value) in v.as_object()? {
        if key == "Password" {
            return None;
        }
        if key == "Token" {
            continue;
        }
        let text = match value {
            Value::Number(n) => n.to_string(),
            Value::String(s) => s.clone(),
            Value::Bool(b) => b.to_string(),
            _ => continue,
        };
        fields.insert(key.as_str(), text);
    }
    fields.insert("Password", secret);
    Some(sha256(fields.into_values().collect::<String>().as_bytes()))
}

pub async fn receive(
    State(s): State<AppState>,
    Path(stream): Path<String>,
    h: HeaderMap,
    body: Bytes,
) -> Result<&'static str, AppError> {
    let forbidden = || AppError::Forbidden;
    let (value, operation, kind) = match stream.as_str() {
        "tochka" => {
            let customer = env("TOCHKA_HOOK_CUSTOMER_CODE")?;
            let file = crate::services::signature_crypto::secret_file("TOCHKA_HOOK_JWK")
                .ok_or(AppError::NotFound)?;
            let bytes = tokio::fs::read(file)
                .await
                .map_err(|_| AppError::Forbidden)?;
            let v = verified_jwt(&body, &bytes).ok_or_else(forbidden)?;
            let kind = field(&v, "webhookType").ok_or_else(forbidden)?;
            if v["customerCode"] != customer
                || !matches!(
                    kind.as_str(),
                    "incomingPayment"
                        | "outgoingPayment"
                        | "incomingSbpPayment"
                        | "acquiringInternetPayment"
                        | "incomingSbpB2BPayment"
                )
            {
                return Err(AppError::Forbidden);
            }
            let id = field(&v, "operationId")
                .or_else(|| field(&v, "paymentId"))
                .ok_or_else(forbidden)?;
            (v, id, kind)
        }
        "tbank-business" => {
            let secret = env("TBANK_BUSINESS_HOOK_SECRET")?;
            source(&h, "91.194.226.0/23,91.218.132.0/22,212.233.80.0/22")?;
            let sent = h
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.strip_prefix("Bearer "))
                .ok_or_else(forbidden)?;
            if secret.len() < 32
                || !bool::from(
                    sha256(sent.as_bytes())
                        .as_bytes()
                        .ct_eq(sha256(secret.as_bytes()).as_bytes()),
                )
            {
                return Err(AppError::Forbidden);
            }
            let v: Value = serde_json::from_slice(&body).map_err(|_| AppError::Forbidden)?;
            let id = field(&v, "operationId")
                .or_else(|| field(&v, "OperationId"))
                .ok_or_else(forbidden)?;
            (v, id, "oper-feed-operation".to_owned())
        }
        "tbank-acquiring" => {
            let terminal = env("TBANK_ACQUIRING_TERMINAL")?;
            source(&h, &env("TBANK_ACQUIRING_HOOK_CIDRS")?)?;
            let v: Value = serde_json::from_slice(&body).map_err(|_| AppError::Forbidden)?;
            let token =
                acquiring_token(&v, env("TBANK_ACQUIRING_PASSWORD")?).ok_or_else(forbidden)?;
            if v["TerminalKey"] != terminal
                || !bool::from(
                    token
                        .as_bytes()
                        .ct_eq(v["Token"].as_str().unwrap_or("").as_bytes()),
                )
            {
                return Err(AppError::Forbidden);
            }
            let id = field(&v, "PaymentId").ok_or_else(forbidden)?;
            let kind = field(&v, "Status").ok_or_else(forbidden)?;
            (v, id, kind)
        }
        _ => return Err(AppError::NotFound),
    };
    let digest = sha256(&serde_json::to_vec(&value).map_err(|_| AppError::Forbidden)?);
    sqlx::query("INSERT INTO bank_webhook_receipts(stream,operation,kind,digest) VALUES($1,$2,$3,$4) ON CONFLICT(stream,digest) DO NOTHING")
        .bind(stream).bind(operation).bind(kind).bind(digest).execute(&s.db).await?;
    Ok("OK")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bank_token_uses_scalar_fields_in_order_and_excludes_nested_receipt() {
        let value = serde_json::json!({"TerminalKey":"demo","Amount":19900,"Success":true,"Receipt":{"Items":[]},"Token":"ignored"});
        assert_eq!(
            acquiring_token(&value, "test-secret".into()),
            Some(sha256(b"19900test-secrettruedemo"))
        );
    }
    #[test]
    fn only_a_signed_jwt_is_accepted() {
        assert!(
            verified_jwt(
                b"eyJhbGciOiJub25lIn0.e30.",
                br#"{"kty":"RSA","n":"AQ","e":"AQAB"}"#
            )
            .is_none()
        );
    }
}
