use std::{process::Stdio, time::Duration};

use anyhow::{Context, ensure};
use reqwest::Identity;
use sqlx::PgPool;
use tokio::{fs, io::AsyncWriteExt, process::Command, sync::Semaphore};
use x509_parser::pem::Pem;

use super::{
    oauth_secret,
    signature_crypto::{secret_file, sha256},
};

pub const MAX_UPLOAD: usize = 256 * 1024;
static CONVERSIONS: Semaphore = Semaphore::const_new(2);

pub struct ClientIdentity {
    pub pem: Vec<u8>,
    pub sha256: String,
    pub expires_at: i64,
}

pub fn storage_context(client_id: &str) -> String {
    format!("miropencart/sber/mtls/v1:{client_id}")
}

pub async fn load(db: &PgPool) -> anyhow::Result<Identity> {
    let stored: Option<(String, Vec<u8>)> = sqlx::query_as(
        "SELECT c.client_id,c.sealed_identity FROM sber_client_certificate c
         JOIN customer_oauth_config p ON p.provider='sber' AND p.client_id=c.client_id
         WHERE c.singleton AND c.expires_at>now()",
    )
    .fetch_optional(db)
    .await?;
    let pem = if let Some((id, ciphertext)) = stored {
        oauth_secret::open(&ciphertext, &storage_context(&id))?
    } else {
        let path = secret_file("SBER_CLIENT_IDENTITY_PEM")
            .context("Sber ID mTLS certificate is not configured")?;
        fs::read(path).await?
    };
    Ok(Identity::from_pem(&pem)?)
}

pub async fn parse(file: Vec<u8>, passphrase: &str) -> anyhow::Result<ClientIdentity> {
    ensure!(
        !file.is_empty() && file.len() <= MAX_UPLOAD,
        "Invalid identity size"
    );
    ensure!(
        passphrase.len() <= 512 && !passphrase.contains(['\n', '\r', '\0']),
        "Invalid PKCS#12 password"
    );
    let pem = if file.starts_with(b"-----BEGIN ") {
        ensure!(
            passphrase.is_empty(),
            "A password is supported for PKCS#12 only"
        );
        file
    } else {
        unpack(file, passphrase).await?
    };
    ensure!(pem.len() <= MAX_UPLOAD, "Identity PEM is too large");
    let certificate = Pem::iter_from_buffer(&pem)
        .find_map(|block| block.ok().filter(|block| block.label == "CERTIFICATE"))
        .context("Missing client certificate")?;
    let parsed = certificate.parse_x509()?;
    ensure!(
        !parsed.is_ca() && parsed.validity().is_valid(),
        "The client certificate is invalid or expired"
    );
    if let Some(usage) = parsed.extended_key_usage()? {
        ensure!(
            usage.value.client_auth,
            "The certificate is not valid for client authentication"
        );
    }
    reqwest::Client::builder()
        .tls_certs_only([])
        .identity(Identity::from_pem(&pem)?)
        .build()?;
    Ok(ClientIdentity {
        pem,
        sha256: sha256(&certificate.contents),
        expires_at: parsed.validity().not_after.timestamp(),
    })
}

async fn unpack(file: Vec<u8>, passphrase: &str) -> anyhow::Result<Vec<u8>> {
    let _slot = CONVERSIONS
        .try_acquire()
        .context("Another certificate is being read")?;
    let work = tempfile::tempdir()?;
    let input = work.path().join("input.p12");
    fs::write(&input, file).await?;
    let mut process = Command::new("openssl");
    process
        .args(["pkcs12", "-noenc", "-passin", "stdin", "-in"])
        .arg(input)
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = process.spawn()?;
    let mut stdin = child.stdin.take().context("OpenSSL stdin unavailable")?;
    let output = tokio::time::timeout(Duration::from_secs(8), async {
        stdin.write_all(passphrase.as_bytes()).await?;
        stdin.write_all(b"\n").await?;
        drop(stdin);
        child.wait_with_output().await
    })
    .await??;
    ensure!(
        output.status.success(),
        "OpenSSL could not read the PKCS#12 file"
    );
    Ok(output.stdout)
}
