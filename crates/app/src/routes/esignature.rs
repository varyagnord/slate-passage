use axum::{
    Form,
    extract::{Extension, Multipart, Path, State},
    http::{HeaderMap, header},
    response::{Redirect, Response},
};
use miropencart_templates::{AdminPage, Agreement, AgreementPage};
use serde::Deserialize;
use uuid::Uuid;

use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    services::{esignature as agreements, signature_crypto as crypto},
    state::AppState,
};

use super::{
    auth::{AdminSession, require_same_origin},
    customer, media, session,
};

pub async fn index(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let owner = media::seller_id(&state, &headers).await?;
    let profile_ready = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM seller_profiles WHERE user_id=$1 AND verified_at IS NOT NULL)",
    )
    .bind(owner)
    .fetch_one(&state.db)
    .await?;
    let request: Option<(Uuid, String, String, Option<String>)> = sqlx::query_as(
        "SELECT r.id,r.document_sha256,r.status,d.state AS diadoc_status
         FROM seller_signing_requests r JOIN legal_documents l ON l.id=r.legal_doc_id
         LEFT JOIN diadoc_dispatches d ON d.request_id=r.id
         WHERE r.seller_user_id=$1 AND l.version=$2",
    )
    .bind(owner)
    .bind(agreements::VERSION)
    .fetch_optional(&state.db)
    .await?;
    Ok(session::no_store(HtmlTemplate(AgreementPage {
        lang,
        profile_ready,
        request: request.map(|(id, document_sha256, status, diadoc_status)| Agreement {
            id: id.to_string(),
            document_sha256,
            status,
            diadoc_status,
        }),
        cms_ready: crypto::secret_file("SELLER_CMS_TRUST_PEM").is_some()
            && crypto::secret_file("SELLER_CMS_CRLS_PEM").is_some(),
        diadoc_ready: agreements::diadoc_configured(),
    })))
}

async fn fresh_seller(state: &AppState, headers: &HeaderMap) -> Result<Uuid, AppError> {
    require_same_origin(state, headers)?;
    if let Some(admin)=super::auth::admin_session(state,headers).await? {
        if !admin.fresh {return Err(AppError::Unauthorized);}
    } else {customer::fresh(state, headers).await?;}
    media::seller_id(state, headers).await
}

pub async fn create(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Redirect, AppError> {
    let owner = fresh_seller(&state, &headers).await?;
    let mut tx = state.db.begin().await?;
    let (kind, name, inn): (String, String, String) = sqlx::query_as(
        "SELECT legal_type,legal_name,inn FROM seller_profiles
         WHERE user_id=$1 AND verified_at IS NOT NULL AND inn IS NOT NULL AND legal_name IS NOT NULL FOR SHARE",
    ).bind(owner).fetch_optional(&mut *tx).await?.ok_or(AppError::Forbidden)?;
    let offer_hash = crypto::sha256(agreements::OFFER.as_bytes());
    sqlx::query(
        "INSERT INTO legal_documents(doc_type,version,title,body_md,body_sha256)
         VALUES('seller_agency_offer',$1,'Оферта для авторов',$2,$3)
         ON CONFLICT(doc_type,version) DO NOTHING",
    )
    .bind(agreements::VERSION)
    .bind(agreements::OFFER)
    .bind(&offer_hash)
    .execute(&mut *tx)
    .await?;
    let legal_doc: Uuid = sqlx::query_scalar(
        "SELECT id FROM legal_documents
         WHERE doc_type='seller_agency_offer' AND version=$1 AND body_sha256=$2 AND is_active",
    )
    .bind(agreements::VERSION)
    .bind(offer_hash)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::Forbidden)?;
    let id = Uuid::now_v7();
    let text = agreements::agreement_text(id, &name, &inn);
    sqlx::query(
        "INSERT INTO seller_signing_requests(id,seller_user_id,seller_inn,seller_legal_type,
         seller_legal_name,legal_doc_id,canonical_text,document_sha256) VALUES($1,$2,$3,$4,$5,$6,$7,$8)
         ON CONFLICT(seller_user_id,legal_doc_id) DO NOTHING",
    ).bind(id).bind(owner).bind(inn).bind(kind).bind(name).bind(legal_doc)
        .bind(&text).bind(crypto::sha256(text.as_bytes())).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Redirect::to("/seller/agreements"))
}

pub async fn download(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let owner = media::seller_id(&state, &headers).await?;
    let text: String = sqlx::query_scalar(
        "SELECT canonical_text FROM seller_signing_requests WHERE id=$1 AND seller_user_id=$2",
    )
    .bind(id)
    .bind(owner)
    .fetch_optional(&state.db)
    .await?
    .ok_or(AppError::NotFound)?;
    Ok(session::no_store((
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=agreement.txt",
            ),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        text,
    )))
}

async fn attachment(mut parts: Multipart) -> Result<Vec<u8>, AppError> {
    let Some(field) = parts
        .next_field()
        .await
        .map_err(|_| AppError::BadRequest("Проверьте размер файла.".into()))?
    else {
        return Err(AppError::BadRequest("Выберите файл.".into()));
    };
    if field.name() != Some("file") {
        return Err(AppError::BadRequest("Выберите файл.".into()));
    }
    Ok(field
        .bytes()
        .await
        .map_err(|_| AppError::BadRequest("Не удалось прочитать файл.".into()))?
        .to_vec())
}

pub async fn upload_signature(
    State(state): State<AppState>,
    Path((id, kind)): Path<(Uuid, String)>,
    headers: HeaderMap,
    parts: Multipart,
) -> Result<Redirect, AppError> {
    let owner = fresh_seller(&state, &headers).await?;
    let method = match kind.as_str() {
        "goskey" => "goskey_cms",
        "cryptopro" => "cryptopro_cms",
        _ => return Err(AppError::NotFound),
    };
    let (document, inn): (String, String) = sqlx::query_as(
        "SELECT r.canonical_text,r.seller_inn FROM seller_signing_requests r
         JOIN seller_profiles p ON p.user_id=r.seller_user_id AND p.inn=r.seller_inn
         WHERE r.id=$1 AND r.seller_user_id=$2 AND r.status='pending' AND p.verified_at IS NOT NULL",
    ).bind(id).bind(owner).fetch_optional(&state.db).await?.ok_or(AppError::NotFound)?;
    let file = attachment(parts).await?;
    let proof = crypto::verify_cms(document.as_bytes(), &file, &inn).await.map_err(|error| {
        tracing::info!(%error, "Seller signature verification refused");
        AppError::BadRequest("Подпись не прошла проверку. Выберите подпись для скачанного заявления и проверьте сертификат.".into())
    })?;
    let mut tx = state.db.begin().await?;
    let updated = sqlx::query(
        "UPDATE seller_signing_requests r SET detached_signature=$3,cert_thumbprint=$4,cert_issuer=$5
         WHERE r.id=$1 AND r.seller_user_id=$2 AND r.status='pending'
         AND EXISTS (SELECT 1 FROM seller_profiles p WHERE p.user_id=$2 AND p.inn=r.seller_inn AND p.verified_at IS NOT NULL)
         AND NOT EXISTS (SELECT 1 FROM diadoc_dispatches d WHERE d.request_id=r.id AND d.state NOT IN ('failed','manual_roaming'))",
    ).bind(id).bind(owner).bind(file).bind(proof.certificate_sha256).bind(proof.issuer)
        .execute(&mut *tx).await?;
    if updated.rows_affected() != 1 {
        return Err(AppError::NotFound);
    }
    agreements::finish(&mut tx, id, "pending", method, None, user_agent(&headers)).await?;
    tx.commit().await?;
    Ok(Redirect::to("/seller/agreements"))
}

fn user_agent(headers: &HeaderMap) -> &str {
    headers
        .get(header::USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .filter(|value| value.len() <= 512)
        .unwrap_or_default()
}

pub async fn upload_scan(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    parts: Multipart,
) -> Result<Redirect, AppError> {
    let owner = fresh_seller(&state, &headers).await?;
    let file = attachment(parts).await?;
    let mime = if file.starts_with(b"%PDF-") {
        "application/pdf"
    } else if file.starts_with(b"\xff\xd8\xff") {
        "image/jpeg"
    } else if file.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else {
        return Err(AppError::BadRequest("Загрузите PDF, JPEG или PNG.".into()));
    };
    if !(16..=8_388_608).contains(&file.len()) {
        return Err(AppError::BadRequest("Файл должен весить до 8 МБ.".into()));
    }
    let mut tx = state.db.begin().await?;
    let changed = sqlx::query(
        "UPDATE seller_signing_requests SET status='pending_manual_review',signature_method='paper_manual'
         WHERE id=$1 AND seller_user_id=$2 AND status='pending'
         AND NOT EXISTS (SELECT 1 FROM diadoc_dispatches WHERE request_id=$1 AND state NOT IN ('failed','manual_roaming'))",
    ).bind(id).bind(owner).execute(&mut *tx).await?;
    if changed.rows_affected() != 1 {
        return Err(AppError::NotFound);
    }
    sqlx::query("INSERT INTO paper_scan_verifications(request_id,media_type,file_bytes,file_sha256) VALUES($1,$2,$3,$4)")
        .bind(id).bind(mime).bind(&file).bind(crypto::sha256(&file)).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Redirect::to("/seller/agreements"))
}

pub async fn admin_index(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
) -> Result<Response, AppError> {
    let scans = sqlx::query_as(
        "SELECT s.id::text,r.seller_legal_name,r.seller_inn FROM paper_scan_verifications s
         JOIN seller_signing_requests r ON r.id=s.request_id WHERE s.reviewed_at IS NULL ORDER BY s.created_at LIMIT 100",
    ).fetch_all(&state.db).await?;
    let authors = sqlx::query_as(
        "SELECT id::text,username FROM users WHERE is_seller AND seller_status='approved'
         AND NOT is_anonymized ORDER BY username LIMIT 100",
    )
    .fetch_all(&state.db)
    .await?;
    let dispatches = sqlx::query_as(
        "SELECT r.id::text,r.seller_legal_name,d.state,d.last_error FROM diadoc_dispatches d
         JOIN seller_signing_requests r ON r.id=d.request_id WHERE d.state <> 'complete'
         ORDER BY r.created_at DESC LIMIT 100",
    )
    .fetch_all(&state.db)
    .await?;
    Ok(session::no_store(HtmlTemplate(AdminPage {
        lang,
        scans,
        dispatches,
        authors,
        diadoc_ready: agreements::diadoc_configured(),
    })))
}

fn admin_fresh(admin: AdminSession) -> Result<(), AppError> {
    if !admin.fresh {
        return Err(AppError::Unauthorized);
    }
    Ok(())
}

pub async fn admin_scan(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let (mime, file): (String, Vec<u8>) =
        sqlx::query_as("SELECT media_type,file_bytes FROM paper_scan_verifications WHERE id=$1")
            .bind(id)
            .fetch_optional(&state.db)
            .await?
            .ok_or(AppError::NotFound)?;
    Ok(session::no_store((
        [
            (header::CONTENT_TYPE, mime.as_str()),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=agreement-scan",
            ),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        file,
    )))
}

#[derive(Deserialize)]
pub struct Review {
    verdict: String,
    note: String,
}

pub async fn review(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    Path(id): Path<Uuid>,
    Form(form): Form<Review>,
) -> Result<Redirect, AppError> {
    admin_fresh(admin)?;
    let note = form.note.trim();
    if note.is_empty()
        || note.len() > 2000
        || !matches!(form.verdict.as_str(), "approve" | "reject")
    {
        return Err(AppError::BadRequest("Укажите основание решения.".into()));
    }
    let mut tx = state.db.begin().await?;
    let request: Uuid = sqlx::query_scalar(
        "UPDATE paper_scan_verifications SET reviewer_id=$2,reviewer_note=$3,reviewed_at=now()
         WHERE id=$1 AND reviewed_at IS NULL RETURNING request_id",
    )
    .bind(id)
    .bind(admin.user_id)
    .bind(note)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;
    let pending: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM seller_signing_requests WHERE id=$1 AND status='pending_manual_review' FOR UPDATE)",
    ).bind(request).fetch_one(&mut *tx).await?;
    if !pending {
        return Err(AppError::NotFound);
    }
    if form.verdict == "approve" {
        agreements::finish(
            &mut tx,
            request,
            "pending_manual_review",
            "paper_manual",
            Some(admin.user_id),
            "",
        )
        .await?;
    } else {
        sqlx::query("UPDATE seller_signing_requests SET status='rejected' WHERE id=$1")
            .bind(request)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(Redirect::to("/admin/esignature/settings"))
}

#[derive(Deserialize)]
pub struct Profile {
    seller: Uuid,
    legal_type: String,
    legal_name: String,
    inn: String,
}

fn valid_inn(inn: &str) -> bool {
    if !matches!(inn.len(), 10 | 12) || !inn.bytes().all(|digit| digit.is_ascii_digit()) {
        return false;
    }
    let digits: Vec<_> = inn.bytes().map(|b| (b - b'0') as u32).collect();
    let check = |coefficients: &[u32], index: usize| {
        let sum: u32 = coefficients
            .iter()
            .zip(&digits)
            .map(|(coefficient, digit)| coefficient * digit)
            .sum();
        sum % 11 % 10 == digits[index]
    };
    if inn.len() == 10 {
        check(&[2, 4, 10, 3, 5, 9, 4, 6, 8], 9)
    } else {
        check(&[7, 2, 4, 10, 3, 5, 9, 4, 6, 8], 10)
            && check(&[3, 7, 2, 4, 10, 3, 5, 9, 4, 6, 8], 11)
    }
}

pub async fn verify_profile(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    Form(profile): Form<Profile>,
) -> Result<Redirect, AppError> {
    admin_fresh(admin)?;
    let name = profile.legal_name.trim();
    let inn = profile.inn.trim();
    let valid_kind = matches!(
        (profile.legal_type.as_str(), inn.len()),
        ("ooo", 10) | ("ip" | "self_employed_npd", 12)
    );
    if !(2..=256).contains(&name.len())
        || name.chars().any(char::is_control)
        || !valid_kind
        || !valid_inn(inn)
    {
        return Err(AppError::BadRequest(
            "Проверьте наименование, ИНН и форму продавца.".into(),
        ));
    }
    let changed = sqlx::query(
        "INSERT INTO seller_profiles(user_id,public_brand_name,legal_type,legal_name,inn,tax_regime,verified_at,verified_by)
         SELECT id,left(display_name,80),$2,$3,$4,'none',now(),$5 FROM users
         WHERE id=$1 AND is_seller AND seller_status='approved' AND NOT is_anonymized AND length(display_name)>=2
         ON CONFLICT(user_id) DO UPDATE SET legal_type=excluded.legal_type,legal_name=excluded.legal_name,inn=excluded.inn,
             verified_at=now(),verified_by=excluded.verified_by,updated_at=now()
         WHERE (seller_profiles.inn IS NOT DISTINCT FROM excluded.inn AND seller_profiles.legal_name IS NOT DISTINCT FROM excluded.legal_name
            AND seller_profiles.legal_type=excluded.legal_type)
            OR NOT EXISTS (SELECT 1 FROM seller_signing_requests WHERE seller_user_id=$1)",
    ).bind(profile.seller).bind(profile.legal_type).bind(name).bind(inn).bind(admin.user_id)
        .execute(&state.db).await?;
    if changed.rows_affected() != 1 {
        return Err(AppError::BadRequest(
            "Запись не сохранена. Проверьте продавца и его действующие заявления.".into(),
        ));
    }
    Ok(Redirect::to("/admin/esignature/settings"))
}

#[derive(Deserialize)]
pub struct DiadocBox {
    box_id: Uuid,
}

pub async fn request_diadoc(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Form(form): Form<DiadocBox>,
) -> Result<Redirect, AppError> {
    let owner = fresh_seller(&state, &headers).await?;
    if !agreements::diadoc_configured() {
        return Err(AppError::BadRequest("Диадок ещё не подключён.".into()));
    }
    let mut tx = state.db.begin().await?;
    let request: Uuid = sqlx::query_scalar(
        "SELECT id FROM seller_signing_requests WHERE id=$1 AND seller_user_id=$2 AND status='pending' FOR UPDATE",
    ).bind(id).bind(owner).fetch_optional(&mut *tx).await?.ok_or(AppError::NotFound)?;
    sqlx::query("INSERT INTO diadoc_dispatches(request_id,box_id) VALUES($1,$2) ON CONFLICT(request_id) DO NOTHING")
        .bind(request).bind(form.box_id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Redirect::to("/seller/agreements"))
}

pub async fn approve_diadoc(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Extension(admin): Extension<AdminSession>,
    parts: Multipart,
) -> Result<Redirect, AppError> {
    admin_fresh(admin)?;
    if !agreements::diadoc_configured() {
        return Err(AppError::NotFound);
    }
    let (document,): (String,) = sqlx::query_as(
        "SELECT r.canonical_text FROM seller_signing_requests r JOIN diadoc_dispatches d ON d.request_id=r.id
         WHERE r.id=$1 AND r.status='pending' AND d.state='approval_required'",
    ).bind(id).fetch_optional(&state.db).await?.ok_or(AppError::NotFound)?;
    let signature = attachment(parts).await?;
    let inn = std::env::var("DIADOC_SIGNER_INN").map_err(anyhow::Error::from)?;
    crypto::verify_cms(document.as_bytes(), &signature, &inn)
        .await
        .map_err(|_| {
            AppError::BadRequest("Проверьте подпись площадки для этого заявления.".into())
        })?;
    let changed = sqlx::query(
        "UPDATE diadoc_dispatches SET state='queued',platform_signature=$2,approved_by=$3,next_attempt_at=now()
         WHERE request_id=$1 AND state='approval_required'",
    ).bind(id).bind(signature).bind(admin.user_id).execute(&state.db).await?;
    if changed.rows_affected() != 1 {
        return Err(AppError::NotFound);
    }
    Ok(Redirect::to("/admin/esignature/settings"))
}

pub async fn admin_document(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let text: String = sqlx::query_scalar(
        "SELECT r.canonical_text FROM seller_signing_requests r JOIN diadoc_dispatches d ON d.request_id=r.id WHERE r.id=$1",
    ).bind(id).fetch_optional(&state.db).await?.ok_or(AppError::NotFound)?;
    Ok(session::no_store((
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=agreement.txt",
            ),
        ],
        text,
    )))
}

#[derive(Deserialize)]
pub struct AcceptTerms {
    accepted: String,
    document_hash: String,
}

pub async fn email_proof(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Form(form): Form<AcceptTerms>,
) -> Result<Redirect, AppError> {
    let owner = fresh_seller(&state, &headers).await?;
    if form.accepted != "yes" {
        return Err(AppError::BadRequest(
            "Подтвердите согласие с заявлением и приложениями.".into(),
        ));
    }
    let email=sqlx::query_scalar::<_,String>("SELECT email FROM users WHERE id=$1 AND email IS NOT NULL AND email_verified_at IS NOT NULL")
        .bind(owner).fetch_optional(&state.db).await?
        .ok_or_else(|| {
            AppError::BadRequest("Подтвердите email в кабинете перед подписанием.".into())
        })?;
    let token = crate::services::auth::issue_token()?;
    let digest = crate::services::auth::token_hash(&token).ok_or(AppError::Forbidden)?;
    let affected = sqlx::query(
        "INSERT INTO seller_agreement_email_proofs(request_id,digest,email,expires_at)
         SELECT id,$3,$4,now()+interval '10 minutes' FROM seller_signing_requests
         WHERE id=$1 AND seller_user_id=$2 AND document_sha256=$5 AND status='pending'
           AND NOT EXISTS (SELECT 1 FROM diadoc_dispatches WHERE request_id=$1 AND state NOT IN ('failed','manual_roaming'))
         ON CONFLICT(request_id) DO UPDATE SET digest=excluded.digest,email=excluded.email,
           expires_at=excluded.expires_at,created_at=now(),consumed_at=NULL
         WHERE seller_agreement_email_proofs.created_at<=now()-interval '2 minutes'",
    ).bind(id).bind(owner).bind(digest.as_slice()).bind(&email).bind(form.document_hash).execute(&state.db).await?;
    if affected.rows_affected() != 1 {
        return Err(AppError::BadRequest(
            "Код уже отправлялся. Подождите две минуты или обновите страницу заявления.".into(),
        ));
    }
    if let Err(error) =
        crate::services::mail::send_agreement_code(&state.config.primary_origin, &email, &token)
            .await
    {
        sqlx::query("DELETE FROM seller_agreement_email_proofs WHERE request_id=$1 AND digest=$2 AND consumed_at IS NULL")
            .bind(id).bind(digest.as_slice()).execute(&state.db).await?;
        tracing::warn!(id=%id, %error, "Agreement proof email failed");
        return Err(AppError::BadRequest(
            "Письмо не отправилось. Попробуйте ещё раз позже.".into(),
        ));
    }
    Ok(Redirect::to("/seller/agreements"))
}

#[derive(Deserialize)]
pub struct EmailCode {
    code: String,
    document_hash: String,
}

pub async fn confirm_email_proof(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Form(form): Form<EmailCode>,
) -> Result<Redirect, AppError> {
    let owner = fresh_seller(&state, &headers).await?;
    let digest = crate::services::auth::token_hash(form.code.trim())
        .ok_or_else(|| AppError::BadRequest("Скопируйте код из письма целиком.".into()))?;
    let mut tx = state.db.begin().await?;
    let locked: Uuid = sqlx::query_scalar(
        "SELECT id FROM seller_signing_requests
         WHERE id=$1 AND seller_user_id=$2 AND document_sha256=$3 AND status='pending'
           AND NOT EXISTS (SELECT 1 FROM diadoc_dispatches WHERE request_id=$1 AND state NOT IN ('failed','manual_roaming'))
         FOR UPDATE",
    ).bind(id).bind(owner).bind(form.document_hash).fetch_optional(&mut *tx).await?.ok_or(AppError::NotFound)?;
    let updated = sqlx::query(
        "UPDATE seller_agreement_email_proofs p SET consumed_at=now()
         FROM users u WHERE p.request_id=$1 AND p.digest=$2 AND p.consumed_at IS NULL AND p.expires_at>now()
           AND u.id=$3 AND u.email=p.email AND u.email_verified_at IS NOT NULL AND NOT u.is_anonymized",
    ).bind(locked).bind(digest.as_slice()).bind(owner).execute(&mut *tx).await?;
    if updated.rows_affected() != 1 {
        return Err(AppError::BadRequest(
            "Код неверный или устарел. Запросите новый код.".into(),
        ));
    }
    agreements::finish(
        &mut tx,
        locked,
        "pending",
        "pep_email_code",
        None,
        user_agent(&headers),
    )
    .await?;
    tx.commit().await?;
    Ok(Redirect::to("/seller/agreements"))
}
