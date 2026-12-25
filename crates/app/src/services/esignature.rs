use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::error::AppError;

pub const OFFER: &str = include_str!("../../../../docs/legal/author-agency-offer.md");
const TAX_MEMO: &str = include_str!("../../../../docs/legal/author-tax-and-kkt-memo.md");
const TARIFFS: &str = include_str!("../../../../docs/legal/author-tariffs.md");
pub const VERSION: &str = "2.3";
// Section 6.1.1 records offset at settlement, never on report approval.
pub const REPORT_CREATES_OFFSET: bool = false;

pub fn agreement_text(id: Uuid, name: &str, inn: &str) -> String {
    format!(
        "Заявление о присоединении {id}\nАвтор: {name}\nИНН: {inn}\nРедакция: {VERSION}\n\n{OFFER}\n\n{TAX_MEMO}\n\n{TARIFFS}"
    )
}

pub async fn finish(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    previous_status: &str,
    method: &str,
    signer: Option<Uuid>,
    user_agent: &str,
) -> Result<(), AppError> {
    let agreement: Uuid = sqlx::query_scalar(
        "INSERT INTO seller_agreements
          (agreement_number,user_id,kind,legal_doc_id,doc_version,doc_sha256,legal_type,inn,profile_snapshot,sign_method,user_agent)
         SELECT r.id::text, r.seller_user_id, 'joining_statement', r.legal_doc_id, d.version,
          r.document_sha256, r.seller_legal_type,r.seller_inn,
          jsonb_build_object('legal_name',r.seller_legal_name,'reviewer_id',$4::uuid,
            'certificate_sha256',r.cert_thumbprint,'document_sha256',r.document_sha256),$3,$5
         FROM seller_signing_requests r JOIN legal_documents d ON d.id=r.legal_doc_id
         WHERE r.id=$1 AND r.status=$2
         RETURNING id",
    ).bind(id).bind(previous_status).bind(method).bind(signer).bind(user_agent)
        .fetch_optional(&mut **tx).await?.ok_or(AppError::NotFound)?;
    sqlx::query("UPDATE seller_signing_requests SET status='signed',signature_method=$2,signed_agreement_id=$3 WHERE id=$1")
        .bind(id).bind(method).bind(agreement).execute(&mut **tx).await?;
    Ok(())
}

use std::time::Duration;

use anyhow::{Context, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use reqwest::{Client, Method, RequestBuilder, Response, StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};

use super::signature_crypto::{secret_file, verify_cms};
use crate::state::AppState;

struct Diadoc {
    box_id: Uuid,
    token: String,
}

impl Diadoc {
    fn configured() -> Option<Self> {
        let box_id = std::env::var("DIADOC_MY_BOX_ID").ok()?.parse().ok()?;
        let token = super::signature_crypto::service_token("DIADOC_ACCESS_TOKEN")?;
        let signer = std::env::var("DIADOC_SIGNER_INN").ok()?;
        (!token.is_empty()
            && token.len() <= 8192
            && matches!(signer.len(), 10 | 12)
            && signer.bytes().all(|b| b.is_ascii_digit())
            && secret_file("SELLER_CMS_TRUST_PEM").is_some()
            && secret_file("SELLER_CMS_CRLS_PEM").is_some())
        .then_some(Self { box_id, token })
    }

    fn request(&self, http: &Client, method: Method, path: &str) -> RequestBuilder {
        http.request(method, format!("https://diadoc-api.kontur.ru/{path}"))
            .bearer_auth(&self.token)
            .header("Accept", "application/json")
    }
}

pub fn diadoc_configured() -> bool {
    Diadoc::configured().is_some()
}

#[derive(sqlx::FromRow)]
struct Dispatch {
    request_id: Uuid,
    box_id: Uuid,
    state: String,
    platform_signature: Vec<u8>,
    invite_task_id: Option<String>,
    invitation_started: bool,
    lease_id: Uuid,
    message_id: Option<String>,
    entity_id: Option<String>,
    attempts: i16,
    canonical_text: String,
    seller_inn: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct BoxInfo {
    box_id_guid: Uuid,
    organization: Organization,
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Organization {
    inn: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Relationship {
    current_status: String,
    organization: Organization,
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Invitation {
    task_id: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Message {
    message_id: String,
    #[serde(default)]
    entities: Vec<MessageEntity>,
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct MessageEntity {
    entity_id: String,
    attachment_type: Option<String>,
    entity_type: Option<String>,
    #[serde(default)]
    is_approvement_signature: bool,
    parent_entity_id: Option<String>,
    signer_box_id: Option<String>,
}

struct Next {
    state: &'static str,
    delay: u64,
    task: Option<String>,
    identifiers: Option<(String, String)>,
    note: Option<&'static str>,
}

impl Next {
    fn wait(state: &'static str, delay: u64) -> Self {
        Self {
            state,
            delay,
            task: None,
            identifiers: None,
            note: None,
        }
    }

    fn manual(note: &'static str) -> Self {
        Self {
            note: Some(note),
            ..Self::wait("manual_roaming", 0)
        }
    }
}

fn retry_after(response: &Response) -> u64 {
    response
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok()?.parse::<u64>().ok())
        .unwrap_or(30)
        .clamp(5, 3600)
}

async fn read_bounded(mut response: Response, max: usize) -> anyhow::Result<Vec<u8>> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            body.len() + chunk.len() <= max,
            "Diadoc response exceeded the size limit"
        );
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

async fn api_json<T: serde::de::DeserializeOwned>(response: Response) -> anyhow::Result<T> {
    Ok(serde_json::from_slice(
        &read_bounded(response.error_for_status()?, 5 * 1024 * 1024).await?,
    )?)
}

async fn process(state: &AppState, api: &Diadoc, job: &Dispatch) -> anyhow::Result<Next> {
    let http = &state.oauth_http;
    let my_box = api.box_id.to_string();
    let their_box = job.box_id.to_string();
    if job.state == "recipient_signature" {
        return recipient_signature(state, api, job, &my_box).await;
    }
    let box_info: BoxInfo = api_json(
        api.request(http, Method::GET, "GetBox")
            .query(&[("boxId", &their_box)])
            .send()
            .await?,
    )
    .await?;
    ensure!(
        box_info.box_id_guid == job.box_id && box_info.organization.inn == job.seller_inn,
        "Diadoc mailbox does not belong to the seller"
    );
    if let Some(task) = &job.invite_task_id {
        let response = api
            .request(http, Method::GET, "V3/AcquireCounteragentResult")
            .query(&[("myBoxId", &my_box), ("taskId", task)])
            .send()
            .await?;
        if response.status() == StatusCode::NO_CONTENT {
            return Ok(Next::wait("invitation_sent", retry_after(&response)));
        }
        if matches!(
            response.status(),
            StatusCode::CONFLICT | StatusCode::BAD_REQUEST | StatusCode::NOT_FOUND
        ) {
            return Ok(Next::manual("Проверьте результат приглашения в Диадоке."));
        }
        response.error_for_status()?;
    }
    let response = api
        .request(http, Method::GET, "V3/GetCounteragent")
        .query(&[("myBoxId", &my_box), ("counteragentBoxId", &their_box)])
        .send()
        .await?;
    if response.status() != StatusCode::NOT_FOUND {
        let relationship: Relationship = api_json(response).await?;
        ensure!(
            relationship.organization.inn == job.seller_inn,
            "Diadoc counterparty INN changed"
        );
        match relationship.current_status.as_str() {
            "IsMyCounteragent" => return post_document(http, api, job, &my_box, &their_box).await,
            "InvitesMe" | "RejectsMe" => {
                return Ok(Next::manual(
                    "Проверьте отношения с контрагентом в Диадоке.",
                ));
            }
            "InvitedByMe" => return Ok(Next::wait("invitation_sent", 600)),
            _ => {}
        }
    }
    if job.invite_task_id.is_some() {
        return Ok(Next::wait("invitation_sent", 600));
    }
    if job.invitation_started {
        return Ok(Next::manual(
            "Диадок не подтвердил приглашение. Проверьте ящик перед повторной отправкой.",
        ));
    }
    let marked = sqlx::query(
        "UPDATE diadoc_dispatches SET invitation_started=true WHERE request_id=$1 AND lease_id=$2 AND NOT invitation_started",
    ).bind(job.request_id).bind(job.lease_id).execute(&state.db).await?;
    ensure!(marked.rows_affected() == 1, "Diadoc lease expired");
    let response = api
        .request(http, Method::POST, "V3/AcquireCounteragent")
        .query(&[("myBoxId", &my_box)])
        .json(&json!({"BoxId": their_box}))
        .send()
        .await?;
    if matches!(
        response.status(),
        StatusCode::CONFLICT | StatusCode::BAD_REQUEST
    ) {
        return Ok(Next::manual("Диадок просит настроить роуминг вручную."));
    }
    let task: Invitation = api_json(response).await?;
    ensure!(
        !task.task_id.is_empty() && task.task_id.len() <= 256,
        "Invalid Diadoc task ID"
    );
    Ok(Next {
        task: Some(task.task_id),
        ..Next::wait("invitation_sent", 30)
    })
}

async fn post_document(
    http: &Client,
    api: &Diadoc,
    job: &Dispatch,
    my_box: &str,
    their_box: &str,
) -> anyhow::Result<Next> {
    let signature = if job.platform_signature.starts_with(b"-----BEGIN ") {
        x509_parser::pem::parse_x509_pem(&job.platform_signature)?
            .1
            .contents
    } else {
        job.platform_signature.clone()
    };
    let mut signed = json!({
        "Content": STANDARD.encode(job.canonical_text.as_bytes()),
        "Signature": STANDARD.encode(signature)
    });
    if let Ok(number) = std::env::var("DIADOC_MCHD_REG_NUMBER") {
        let reg: Uuid = number.parse()?;
        let issuer = std::env::var("DIADOC_MCHD_ISSUER_INN")?;
        let representative = std::env::var("DIADOC_SIGNER_INN")?;
        signed["PowerOfAttorney"] = json!({"FullId": {
            "RegistrationNumber": reg, "IssuerInn": issuer, "RepresentativeInn": representative
        }});
    }
    let payload: Value = json!({
        "FromBoxId": my_box, "ToBoxId": their_box, "DocumentAttachments": [{
            "SignedContent": signed, "TypeNamedId": "Nonformalized", "NeedRecipientSignature": true,
            "Metadata": [{"Key": "FileName", "Value": format!("agreement-{}.txt", job.request_id)}]
        }]
    });
    let response = api
        .request(http, Method::POST, "V3/PostMessage")
        .query(&[("operationId", job.request_id)])
        .json(&payload)
        .send()
        .await?;
    if matches!(
        response.status(),
        StatusCode::NO_CONTENT | StatusCode::TOO_MANY_REQUESTS
    ) {
        return Ok(Next::wait(
            if job.state == "queued" {
                "queued"
            } else {
                "invitation_sent"
            },
            retry_after(&response),
        ));
    }
    let message: Message = api_json(response).await?;
    let document = message
        .entities
        .into_iter()
        .find(|entity| {
            entity.entity_type.as_deref() == Some("Attachment")
                && entity.attachment_type.as_deref() == Some("Nonformalized")
        })
        .context("Diadoc response does not contain the expected attachment")?;
    ensure!(
        !message.message_id.is_empty() && !document.entity_id.is_empty(),
        "Invalid Diadoc message"
    );
    Ok(Next {
        identifiers: Some((message.message_id, document.entity_id)),
        ..Next::wait("recipient_signature", 120)
    })
}

async fn recipient_signature(
    state: &AppState,
    api: &Diadoc,
    job: &Dispatch,
    my_box: &str,
) -> anyhow::Result<Next> {
    let message_id = job.message_id.as_deref().context("Missing message ID")?;
    let attachment_id = job.entity_id.as_deref().context("Missing document ID")?;
    let http = &state.oauth_http;
    let message: Message = api_json(
        api.request(http, Method::GET, "V6/GetMessage")
            .query(&[
                ("boxId", my_box),
                ("messageId", message_id),
                ("entityId", attachment_id),
            ])
            .send()
            .await?,
    )
    .await?;
    ensure!(message.message_id == message_id, "Diadoc message mismatch");
    let Some(signer) = message.entities.into_iter().find(|entity| {
        entity.entity_type.as_deref() == Some("Signature")
            && !entity.is_approvement_signature
            && entity.parent_entity_id.as_deref() == Some(attachment_id)
            && entity
                .signer_box_id
                .as_deref()
                .and_then(|id| id.split('@').next())
                .and_then(|id| id.parse::<Uuid>().ok())
                == Some(job.box_id)
    }) else {
        return Ok(Next::wait("recipient_signature", 600));
    };
    let response = api
        .request(http, Method::GET, "V4/GetEntityContent")
        .query(&[
            ("boxId", my_box),
            ("messageId", message_id),
            ("entityId", &signer.entity_id),
        ])
        .send()
        .await?
        .error_for_status()?;
    let signature = read_bounded(response, 2_097_152).await?;
    let cert = verify_cms(job.canonical_text.as_bytes(), &signature, &job.seller_inn).await?;
    let mut tx = state.db.begin().await?;
    let verified = sqlx::query(
        "UPDATE seller_signing_requests SET detached_signature=$3,cert_thumbprint=$4,cert_issuer=$5
         WHERE id=$1 AND status='pending' AND EXISTS (
             SELECT 1 FROM diadoc_dispatches WHERE request_id=$1 AND lease_id=$2
         )",
    )
    .bind(job.request_id)
    .bind(job.lease_id)
    .bind(signature)
    .bind(cert.certificate_sha256)
    .bind(cert.issuer)
    .execute(&mut *tx)
    .await?;
    ensure!(
        verified.rows_affected() == 1,
        "The Diadoc signing request changed"
    );
    finish(&mut tx, job.request_id, "pending", "diadoc_edo", None, "").await?;
    sqlx::query("UPDATE diadoc_dispatches SET state='complete',lease_id=NULL,last_error=NULL WHERE request_id=$1 AND lease_id=$2")
        .bind(job.request_id).bind(job.lease_id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Next::wait("complete", 0))
}

async fn dispatch_one(state: &AppState, api: &Diadoc) -> anyhow::Result<bool> {
    let job: Option<Dispatch> = sqlx::query_as(
        "WITH claim AS (
            SELECT d.request_id FROM diadoc_dispatches d JOIN seller_signing_requests r ON r.id=d.request_id
            WHERE next_attempt_at<=now() AND d.state IN ('queued','invitation_sent','recipient_signature')
                AND r.status='pending' ORDER BY next_attempt_at LIMIT 1 FOR UPDATE OF d SKIP LOCKED
         ), leased AS (
            UPDATE diadoc_dispatches d SET lease_id=uuidv7(),next_attempt_at=now()+interval '10 minutes'
            FROM claim WHERE d.request_id=claim.request_id RETURNING d.*
         ) SELECT leased.*,r.canonical_text,r.seller_inn FROM leased JOIN seller_signing_requests r ON r.id=leased.request_id",
    ).fetch_optional(&state.db).await?;
    let Some(job) = job else {
        return Ok(false);
    };
    let (next, failed) = match process(state, api, &job).await {
        Ok(next) => (next, false),
        Err(error) => {
            tracing::warn!(id=%job.request_id, %error, "Diadoc request failed");
            let mut next = match job.state.as_str() {
                _ if job.attempts >= 6 => Next::wait("failed", 0),
                "invitation_sent" => Next::wait("invitation_sent", 600),
                "recipient_signature" => Next::wait("recipient_signature", 600),
                _ => Next::wait("queued", 120),
            };
            next.note = Some("Не удалось подтвердить операцию Диадока.");
            (next, true)
        }
    };
    let (message_id, entity_id) = next.identifiers.unzip();
    sqlx::query(
        "UPDATE diadoc_dispatches SET state=$3,next_attempt_at=now()+make_interval(secs=>$4),
           invite_task_id=coalesce($5,invite_task_id),message_id=coalesce($6,message_id),entity_id=coalesce($7,entity_id),
           lease_id=NULL, attempts=CASE WHEN $8 THEN attempts+1 ELSE 0 END,last_error=$9
         WHERE request_id=$1 AND lease_id=$2",
    ).bind(job.request_id).bind(job.lease_id).bind(next.state).bind(next.delay as f64)
        .bind(next.task).bind(message_id).bind(entity_id).bind(failed).bind(next.note)
        .execute(&state.db).await?;
    Ok(true)
}

pub async fn run_diadoc_roaming_autopilot(state: AppState) {
    let Some(api) = Diadoc::configured() else {
        return;
    };
    loop {
        match dispatch_one(&state, &api).await {
            Ok(true) => continue,
            Ok(false) => {}
            Err(error) => tracing::warn!(%error, "Diadoc queue is unavailable"),
        }
        tokio::time::sleep(Duration::from_secs(10)).await;
    }
}

pub async fn seller_agreement(
    db: impl sqlx::PgExecutor<'_>,
    seller: Uuid,
    sublicense: bool,
) -> sqlx::Result<Option<Uuid>> {
    sqlx::query_scalar(
        "SELECT a.id FROM seller_agreements a
         JOIN seller_profiles sp ON sp.user_id=a.user_id AND sp.inn=a.inn AND sp.legal_type=a.legal_type
         JOIN users u ON u.id=sp.user_id JOIN legal_documents l ON l.id=a.legal_doc_id
         WHERE u.id=$1 AND u.is_seller AND u.seller_status='approved' AND NOT u.is_anonymized
           AND sp.verified_at IS NOT NULL AND sp.legal_type<>'individual_free_only'
           AND sp.selling_state IN ('active','grace_period') AND a.kind='joining_statement'
           AND l.is_active AND l.doc_type='seller_agency_offer' AND l.effective_from<=now()
           AND (NOT $2 OR sp.sublicense_b2b_accepted_at IS NOT NULL)
         ORDER BY a.signed_at DESC LIMIT 1",
    ).bind(seller).bind(sublicense).fetch_optional(db).await
}
