//! Separate VK ID grant for wall.post. Never consult a buyer's OAuth session.
use super::{AppState, Failure, Uuid, open_token, seal_token};
use serde::{Deserialize, Serialize};
use std::time::Duration;

const PREFIX: &str = "vkid1:";

#[derive(Serialize, Deserialize)]
struct Grant {
    client_id: String,
    device_id: String,
    target: String,
    user_id: u64,
    access_token: String,
    refresh_token: String,
    expires_at: i64,
}

#[derive(Deserialize)]
struct Rotation {
    state: String,
    user_id: u64,
    scope: String,
    expires_in: i64,
    access_token: String,
    refresh_token: String,
}

fn reconnect() -> Failure {
    Failure::Rejected(
        "Проверьте доступ «Стена» и повторно авторизуйте администратора VK ID.".into(),
    )
}

impl Grant {
    fn rotate(&mut self, next: Rotation, state: &str, now: i64) -> Result<(), Failure> {
        if next.state != state
            || next.user_id != self.user_id
            || !next.scope.split_ascii_whitespace().any(|s| s == "wall")
            || !(180..=86400).contains(&next.expires_in)
            || next.access_token.is_empty()
            || next.refresh_token.is_empty()
        {
            return Err(reconnect());
        }
        self.access_token = next.access_token;
        self.refresh_token = next.refresh_token;
        self.expires_at = now + next.expires_in;
        Ok(())
    }
}

pub(super) async fn access(app: &AppState, id: Uuid, target: &str) -> Result<String, Failure> {
    // Refresh tokens rotate. Serialize only this channel, including across replicas.
    // The transaction must commit before wall.post can use the new credentials.
    let mut tx = app.db.begin().await.map_err(|_| Failure::Retry(30))?;
    let cipher: Vec<u8> = sqlx::query_scalar(
        "SELECT token_ciphertext FROM autopublish_channels
         WHERE id=$1 AND provider='vk' AND enabled AND target_ref=$2
           AND token_ciphertext IS NOT NULL FOR UPDATE NOWAIT",
    )
    .bind(id)
    .bind(target)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|_| Failure::Retry(30))?
    .ok_or_else(reconnect)?;
    let plain = open_token("vk", &cipher).map_err(|_| reconnect())?;
    let Some(raw) = plain.strip_prefix(PREFIX) else {
        return Ok(plain);
    };
    let mut grant: Grant = serde_json::from_str(raw).map_err(|_| reconnect())?;
    if grant.target != target || grant.device_id.is_empty() || grant.refresh_token.is_empty() {
        return Err(reconnect());
    }
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    if grant.expires_at > now + 120 && !grant.access_token.is_empty() {
        return Ok(grant.access_token);
    }
    let state = Uuid::new_v4().simple().to_string();
    let response = app
        .oauth_http
        .post("https://id.vk.ru/oauth2/auth")
        .timeout(Duration::from_secs(8))
        .form(&[
            ("grant_type", "refresh_token"),
            ("client_id", grant.client_id.as_str()),
            ("device_id", grant.device_id.as_str()),
            ("refresh_token", grant.refresh_token.as_str()),
            ("state", state.as_str()),
        ])
        .send()
        .await
        .map_err(|_| Failure::Retry(60))?;
    if response.status().is_server_error() || response.status().as_u16() == 429 {
        return Err(Failure::Retry(60));
    }
    if !response.status().is_success() {
        return Err(reconnect());
    }
    let next = response.json::<Rotation>().await.map_err(|_| reconnect())?;
    grant.rotate(next, &state, now)?;
    let updated = serde_json::to_string(&grant).map_err(|_| reconnect())?;
    let sealed = seal_token("vk", &format!("{PREFIX}{updated}")).map_err(|_| reconnect())?;
    sqlx::query("UPDATE autopublish_channels SET token_ciphertext=$2 WHERE id=$1")
        .bind(id)
        .bind(sealed)
        .execute(&mut *tx)
        .await
        .map_err(|_| reconnect())?;
    tx.commit().await.map_err(|_| reconnect())?;
    Ok(grant.access_token)
}

// Check the integration once on startup without making a wall post.
pub(super) async fn preflight(app: &AppState) {
    let rows = sqlx::query_as::<_, (Uuid, String)>(
        "SELECT id,target_ref FROM autopublish_channels WHERE provider='vk'
         AND enabled AND token_ciphertext IS NOT NULL ORDER BY id LIMIT 8",
    )
    .fetch_all(&app.db)
    .await;
    if let Ok(rows) = rows {
        for (id, target) in rows {
            if access(app, id, &target).await.is_err() {
                tracing::warn!(%id, "VK wall authorization preflight failed");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_rotate_matching_wall_grant() {
        let mut grant = Grant {
            client_id: "app".into(),
            device_id: "dev".into(),
            target: "group".into(),
            user_id: 1,
            access_token: "old".into(),
            refresh_token: "previous".into(),
            expires_at: 0,
        };
        let next = |scope: &str, id, state: &str| Rotation {
            state: state.into(),
            user_id: id,
            scope: scope.into(),
            expires_in: 3600,
            access_token: "new".into(),
            refresh_token: "rotated".into(),
        };
        assert!(grant.rotate(next("wall", 2, "s"), "s", 10).is_err());
        assert!(grant.rotate(next("wall", 1, "x"), "s", 10).is_err());
        assert!(grant.rotate(next("other_wall", 1, "s"), "s", 10).is_err());
        assert_eq!(grant.refresh_token, "previous");
        grant
            .rotate(next("wall vkid.personal_info", 1, "s"), "s", 10)
            .unwrap();
        assert_eq!(grant.expires_at, 3610);
        assert_eq!(grant.refresh_token, "rotated");
    }
}
