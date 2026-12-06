use std::{
    io::{self, Read},
    time::Duration,
};

use anyhow::{Context, ensure};
use argon2::{
    Argon2,
    password_hash::{PasswordHasher, PasswordVerifier, phc::PasswordHash},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

pub const SESSION_TTL: Duration = Duration::from_secs(8 * 60 * 60);
pub const MAX_PASSWORD_BYTES: usize = 1024;
const TOKEN_BYTES: usize = 32;

pub async fn set_admin_password(db: &PgPool, username: &str) -> anyhow::Result<()> {
    let mut password = String::new();
    io::stdin()
        .take(u64::try_from(MAX_PASSWORD_BYTES + 3)?)
        .read_to_string(&mut password)?;
    let password = password
        .strip_suffix("\r\n")
        .or_else(|| password.strip_suffix('\n'))
        .unwrap_or(&password);
    ensure!(
        (16..=MAX_PASSWORD_BYTES).contains(&password.len()),
        "Передайте пароль от 16 до {MAX_PASSWORD_BYTES} байт через стандартный ввод"
    );
    let hash = Argon2::default()
        .hash_password(password.as_bytes())
        .context("Не удалось создать хеш пароля")?
        .to_string();

    let mut transaction = db.begin().await?;
    let user_id: Uuid = sqlx::query_scalar(
        "UPDATE users SET password_hash = $2, updated_at = now()
         WHERE username = $1 AND role_code = 'superadmin' AND NOT is_anonymized
         RETURNING id",
    )
    .bind(username)
    .bind(hash)
    .fetch_optional(&mut *transaction)
    .await?
    .context("Учётная запись суперадминистратора не найдена")?;
    sqlx::query("DELETE FROM admin_sessions WHERE user_id = $1")
        .bind(user_id)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok(())
}

pub fn verify_password(password: &str, hash: &str) -> bool {
    PasswordHash::new(hash).is_ok_and(|hash| {
        Argon2::default()
            .verify_password(password.as_bytes(), &hash)
            .is_ok()
    })
}

pub fn issue_token() -> anyhow::Result<String> {
    let mut bytes = [0; TOKEN_BYTES];
    getrandom::fill(&mut bytes).context("Не удалось получить случайные данные для сессии")?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

pub fn token_hash(token: &str) -> Option<[u8; TOKEN_BYTES]> {
    if token.len() != 43 {
        return None;
    }
    let mut bytes = [0; TOKEN_BYTES];
    URL_SAFE_NO_PAD.decode_slice(token, &mut bytes).ok()?;
    Some(Sha256::digest(bytes).into())
}
