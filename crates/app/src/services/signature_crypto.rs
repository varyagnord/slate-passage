use std::{
    ffi::OsStr,
    path::PathBuf,
    process::Stdio,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, ensure};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::{fs, process::Command, sync::Semaphore};
use x509_parser::{pem::Pem, prelude::X509Certificate};

static VERIFIERS: Semaphore = Semaphore::const_new(2);

pub fn sha256(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut hex = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

pub fn service_token(name: &str) -> Option<String> {
    let file = format!("{name}_FILE");
    let raw = if std::env::var_os(&file).is_some() {
        let path = secret_file(&file)?;
        if path.metadata().ok()?.len() > 16384 {
            return None;
        }
        std::fs::read_to_string(path).ok()?
    } else {
        std::env::var(name).ok()?
    };
    let token = raw.trim();
    (!token.is_empty() && token.len() <= 16384 && token.bytes().all(|b| b.is_ascii_graphic()))
        .then(|| token.to_owned())
}

pub fn secret_file(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute() && path.is_file())
}

pub async fn openssl(args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> anyhow::Result<()> {
    let _slot = VERIFIERS
        .try_acquire()
        .context("Signature verifiers are busy")?;
    let mut command = Command::new("openssl");
    command
        .args(args)
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let status = tokio::time::timeout(Duration::from_secs(8), command.status()).await??;
    ensure!(
        status.success(),
        "OpenSSL rejected the document or signature"
    );
    Ok(())
}

pub async fn gost_ready() -> bool {
    openssl(["engine", "-t", "gost"]).await.is_ok()
}

#[derive(Deserialize)]
struct Header {
    alg: String,
}

#[derive(Deserialize)]
struct SberClaims {
    iss: String,
    aud: String,
    sub: String,
    exp: i64,
    iat: i64,
    nonce: String,
    azp: Option<String>,
}

impl SberClaims {
    fn validate(&self, issuer: &str, audience: &str, nonce: &str, now: i64) -> anyhow::Result<()> {
        ensure!(
            self.iss == issuer
                && self.aud == audience
                && self.nonce == nonce
                && self.azp.as_deref().is_none_or(|party| party == audience)
                && self.exp > now
                && self.iat <= now + 30
                && self.iat >= now - 630
                && !self.sub.is_empty()
                && self.sub.len() <= 128,
            "Sber ID token claims do not match this authorization"
        );
        Ok(())
    }
}

pub fn allows_sber_mtls_token() -> bool {
    std::env::var("SBER_ID_TOKEN_MTLS_ONLY").as_deref() == Ok("true")
}

pub async fn sber_subject_from_token_endpoint(
    token: &str,
    audience: &str,
    nonce: &str,
) -> anyhow::Result<String> {
    ensure!(token.len() <= 8192, "Sber ID token is too large");
    let (signed, signature) = token.rsplit_once('.').context("Missing JWS signature")?;
    let (header, claims) = signed.split_once('.').context("Missing JWS claims")?;
    let header: Header = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(header)?)?;
    let claims: SberClaims = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(claims)?)?;
    claims.validate(
        &std::env::var("SBER_OIDC_ISSUER")?,
        audience,
        nonce,
        i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())?,
    )?;

    // OIDC Core 3.1.3.7 permits issuer validation via TLS for tokens read directly
    // from the configured token endpoint. The callback never accepts an ID token.
    if header.alg == "none" {
        ensure!(
            signature.is_empty() && allows_sber_mtls_token(),
            "Unsigned Sber ID token is not configured"
        );
        return Ok(claims.sub);
    }
    ensure!(
        matches!(header.alg.as_str(), "gost34.10-2012" | "gost34-10.2012"),
        "Unsupported Sber ID token algorithm"
    );
    let signature = URL_SAFE_NO_PAD.decode(signature)?;
    let digest = match signature.len() {
        64 => "-md_gost12_256",
        128 => "-md_gost12_512",
        _ => anyhow::bail!("Invalid GOST signature length"),
    };
    let key =
        secret_file("SBER_SIGNING_PUBLIC_KEY_PEM").context("Sber ID signing key is missing")?;
    let dir = tempfile::tempdir()?;
    let payload = dir.path().join("jws");
    let sig = dir.path().join("signature");
    fs::write(&payload, signed).await?;
    fs::write(&sig, signature).await?;
    openssl([
        OsStr::new("dgst"),
        OsStr::new("-engine"),
        OsStr::new("gost"),
        OsStr::new(digest),
        OsStr::new("-verify"),
        key.as_os_str(),
        OsStr::new("-signature"),
        sig.as_os_str(),
        payload.as_os_str(),
    ])
    .await?;
    Ok(claims.sub)
}

pub struct VerifiedSignature {
    pub certificate_sha256: String,
    pub issuer: String,
}

pub async fn verify_cms(
    document: &[u8],
    signature: &[u8],
    inn: &str,
) -> anyhow::Result<VerifiedSignature> {
    let trust =
        secret_file("SELLER_CMS_TRUST_PEM").context("Seller CMS trust is not configured")?;
    let crls = secret_file("SELLER_CMS_CRLS_PEM").context("Seller CMS CRLs are not configured")?;
    ensure!(
        (32..=2_097_152).contains(&signature.len()),
        "Invalid CMS size"
    );
    let dir = tempfile::tempdir()?;
    let input = dir.path().join("document");
    let signed = dir.path().join("signature");
    let output = dir.path().join("verified");
    let signer = dir.path().join("signer");
    let trust_store = dir.path().join("trust");
    let mut trust_and_crls = fs::read(trust).await?;
    trust_and_crls.push(b'\n');
    trust_and_crls.extend(fs::read(crls).await?);
    fs::write(&trust_store, trust_and_crls).await?;
    fs::write(&input, document).await?;
    fs::write(&signed, signature).await?;
    let encoding = if signature.starts_with(b"-----BEGIN ") {
        "PEM"
    } else {
        "DER"
    };
    openssl([
        OsStr::new("cms"),
        OsStr::new("-verify"),
        OsStr::new("-engine"),
        OsStr::new("gost"),
        OsStr::new("-binary"),
        OsStr::new("-inform"),
        OsStr::new(encoding),
        OsStr::new("-in"),
        signed.as_os_str(),
        OsStr::new("-content"),
        input.as_os_str(),
        OsStr::new("-CAfile"),
        trust_store.as_os_str(),
        OsStr::new("-no-CApath"),
        OsStr::new("-no-CAstore"),
        OsStr::new("-crl_check_all"),
        OsStr::new("-purpose"),
        OsStr::new("any"),
        OsStr::new("-signer"),
        signer.as_os_str(),
        OsStr::new("-out"),
        output.as_os_str(),
    ])
    .await?;
    ensure!(
        fs::read(output).await? == document,
        "CMS signed a different document"
    );
    let signer = fs::read(signer).await?;
    let mut pems = Pem::iter_from_buffer(&signer);
    let pem = pems.next().context("Missing signer certificate")??;
    ensure!(pems.next().is_none(), "Expected exactly one signer");
    let cert: X509Certificate<'_> = pem.parse_x509()?;
    ensure!(
        matches!(
            cert.public_key()
                .algorithm
                .algorithm
                .to_id_string()
                .as_str(),
            "1.2.643.7.1.1.1.1" | "1.2.643.7.1.1.1.2"
        ),
        "Unsupported certificate key"
    );
    let inn_oid = if inn.len() == 10 {
        "1.2.643.100.4"
    } else {
        "1.2.643.3.131.1.1"
    };
    ensure!(
        cert.subject().iter_attributes().any(|field| {
            field.attr_type().to_id_string() == inn_oid && field.as_str().ok() == Some(inn)
        }),
        "The certificate belongs to a different taxpayer"
    );
    Ok(VerifiedSignature {
        certificate_sha256: sha256(&pem.contents),
        issuer: cert.issuer().to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sber_claims_are_bound_to_flow() {
        let claims = SberClaims {
            iss: "issuer".into(),
            aud: "app".into(),
            sub: "subject".into(),
            exp: 101,
            iat: 99,
            nonce: "nonce".into(),
            azp: Some("app".into()),
        };
        assert!(claims.validate("issuer", "app", "nonce", 100).is_ok());
        assert!(claims.validate("other", "app", "nonce", 100).is_err());
        assert!(claims.validate("issuer", "other", "nonce", 100).is_err());
        assert!(claims.validate("issuer", "app", "other", 100).is_err());
        assert!(claims.validate("issuer", "app", "nonce", 101).is_err());
    }
}
