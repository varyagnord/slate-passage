use sqlx::PgPool;

pub const CHAT_ENABLED: &str = "community_chat_enabled";
pub const DEMO_CHECKOUT: &str = "demo_checkout_enabled";
pub const DEMO_RECEIPT: &str = "demo_receipt_enabled";
pub const READ_ONLY_MAINTENANCE: &str = "read_only_maintenance_enabled";

pub async fn enabled(db: &PgPool, flag: &str) -> sqlx::Result<bool> {
    Ok(
        sqlx::query_scalar("SELECT value = 'true'::jsonb FROM site_settings WHERE key = $1")
            .bind(flag)
            .fetch_optional(db)
            .await?
            .unwrap_or(false),
    )
}

pub async fn save(db: &PgPool, flags: &[(&str, bool)]) -> sqlx::Result<()> {
    let mut tx = db.begin().await?;
    for (flag, enabled) in flags {
        sqlx::query(
            "INSERT INTO site_settings (key, value) VALUES ($1, to_jsonb($2::boolean))
             ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value, updated_at = now()",
        )
        .bind(flag)
        .bind(enabled)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await
}
