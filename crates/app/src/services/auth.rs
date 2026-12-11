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
        "UPDATE users SET password_hash = $2, auth_epoch = auth_epoch + 1, updated_at = now()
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

pub async fn check_password(
    state: &crate::state::AppState,
    password: String,
    hash: Option<String>,
) -> anyhow::Result<bool> {
    let Ok(permit) = state.password_checks.clone().try_acquire_owned() else {
        return Ok(false);
    };
    Ok(tokio::task::spawn_blocking(move || {
        let _permit = permit;
        match hash {
            Some(hash) => verify_password(&password, &hash),
            None => {
                let _ = Argon2::default().hash_password(password.as_bytes());
                false
            }
        }
    })
    .await?)
}

pub fn valid_customer_password(password: &str) -> bool {
    use regex_automata::meta::Regex;
    use std::sync::LazyLock;

    static REQUIRED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::builder()
            .configure(Regex::config().match_kind(regex_automata::MatchKind::All))
            .build_many(&[r"\p{Lu}", r"\p{Nd}", r"[\p{P}\p{S}]"])
            .expect("valid Unicode password rules")
    });
    if !(8..=128).contains(&password.chars().count()) {
        return false;
    }
    let mut matches = regex_automata::PatternSet::new(REQUIRED.pattern_len());
    REQUIRED.which_overlapping_matches(&regex_automata::Input::new(password), &mut matches);
    matches.is_full()
}

pub async fn customer_password(
    state: &crate::state::AppState,
    password: String,
) -> Result<String, crate::error::AppError> {
    let permit = state
        .password_checks
        .clone()
        .try_acquire_owned()
        .map_err(|_| {
            crate::error::AppError::BadRequest("Повторите попытку через несколько секунд.".into())
        })?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        Argon2::default()
            .hash_password(password.as_bytes())
            .map(|hash| hash.to_string())
            .context("Не удалось создать хеш пароля")
    })
    .await
    .map_err(anyhow::Error::from)?
    .map_err(Into::into)
}

pub async fn permit(
    db: impl sqlx::PgExecutor<'_>,
    scope: &str,
    identity: &str,
    hits: i32,
    seconds: i32,
) -> sqlx::Result<bool> {
    let key = Sha256::digest(format!("{scope}\0{identity}"));
    let allowed: Option<i32> = sqlx::query_scalar(
        "INSERT INTO auth_rate_limits (key,hits,expires_at)
         VALUES ($1,1,now() + make_interval(secs => $3::double precision))
         ON CONFLICT (key) DO UPDATE SET
             hits = CASE WHEN auth_rate_limits.expires_at <= now() THEN 1 ELSE auth_rate_limits.hits + 1 END,
             expires_at = CASE WHEN auth_rate_limits.expires_at <= now() THEN excluded.expires_at ELSE auth_rate_limits.expires_at END
         WHERE auth_rate_limits.expires_at <= now() OR auth_rate_limits.hits < $2
         RETURNING hits",
    )
    .bind(key.as_slice()).bind(hits).bind(f64::from(seconds)).fetch_optional(db).await?;
    Ok(allowed.is_some())
}

pub async fn issue_admin_enrollment(db: &PgPool, username: &str) -> anyhow::Result<String> {
    let code = issue_token()?;
    let hash = token_hash(&code).context("Не удалось создать код привязки")?;
    let mut tx = db.begin().await?;
    let user: uuid::Uuid = sqlx::query_scalar(
        "SELECT id FROM users WHERE username=$1 AND role_code='superadmin' AND NOT is_anonymized FOR UPDATE",
    ).bind(username).fetch_optional(&mut *tx).await?.context("Суперадминистратор не найден")?;
    sqlx::query("DELETE FROM admin_access_grants WHERE user_id=$1")
        .bind(user).execute(&mut *tx).await?;
    sqlx::query("DELETE FROM admin_key_codes WHERE user_id=$1 AND kind='setup'")
        .bind(user)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO admin_key_codes VALUES ($1,$2,'setup',now() + interval '15 minutes')")
        .bind(hash.as_slice())
        .bind(user)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(code)
}

#[cfg(test)]
mod customer_password_tests {
    use super::valid_customer_password;

    #[test]
    fn password_rules_match_the_browser_unicode_rules() {
        assert!(valid_customer_password("Ёжик-то٣"));
        assert!(valid_customer_password(" A1234😺!"));
        assert!(valid_customer_password(&format!("A1!{}", "🦊".repeat(125))));
        assert!(!valid_customer_password(&format!("A1!{}", "🦊".repeat(126))));
        for password in ["lowercase7!", "NoDigit!", "NoSymbol7", "Almost7 ", "A١!😺x"] {
            assert!(!valid_customer_password(password));
        }
    }
}
