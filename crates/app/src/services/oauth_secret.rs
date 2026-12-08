use aes_gcm::{
    Aes256Gcm, Nonce,
    aead::{Aead, KeyInit, Payload},
};
use anyhow::{Context, ensure};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};

pub fn configured() -> bool {
    settings_key().is_some()
}

fn settings_key() -> Option<[u8; 32]> {
    let encoded = std::env::var("AUTH_SETTINGS_KEY").ok()?;
    URL_SAFE_NO_PAD.decode(encoded.trim()).ok()?.try_into().ok()
}

fn cipher() -> anyhow::Result<Aes256Gcm> {
    Ok(Aes256Gcm::new_from_slice(
        &settings_key().context("AUTH_SETTINGS_KEY is unavailable")?,
    )?)
}

pub fn seal(value: &[u8], context: &str) -> anyhow::Result<Vec<u8>> {
    let mut nonce = [0; 12];
    getrandom::fill(&mut nonce).map_err(|_| anyhow::anyhow!("Cannot obtain random nonce"))?;
    let sealed = cipher()?
        .encrypt(
            &Nonce::from(nonce),
            Payload {
                msg: value,
                aad: context.as_bytes(),
            },
        )
        .map_err(|_| anyhow::anyhow!("Could not seal OAuth credential"))?;
    Ok([nonce.as_slice(), sealed.as_slice()].concat())
}

pub fn open(value: &[u8], context: &str) -> anyhow::Result<Vec<u8>> {
    ensure!(value.len() >= 28, "Invalid sealed OAuth credential");
    let (nonce, ciphertext) = value.split_at(12);
    let nonce = Nonce::from(<[u8; 12]>::try_from(nonce)?);
    cipher()?
        .decrypt(
            &nonce,
            Payload {
                msg: ciphertext,
                aad: context.as_bytes(),
            },
        )
        .map_err(|_| anyhow::anyhow!("Could not open OAuth credential"))
}
