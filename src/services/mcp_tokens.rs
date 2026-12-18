//! Tokens an admin gives an AI client for the read-only MCP endpoint. The
//! raw `mcp_…` value is shown once; only its SHA-256 hash is stored.

use laravel::db::{col, values};
use laravel::model::create;
use laravel::time::SignedDuration;
use rand::RngCore;

use crate::models::{Admin, AdminMcpToken};
use crate::services::auth::hash_token;
use crate::services::settings::Settings;

/// Mints a token that lasts `mcp.token_days`; `sql_access` lets it run
/// read-only SQL too.
pub async fn create(admin: &Admin, name: &str, sql_access: bool) -> laravel::Result<(String, AdminMcpToken)> {
    let days = Settings::load().await?.int("mcp.token_days");
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    let raw = format!("mcp_{}", hex::encode(bytes));
    let token = create!(AdminMcpToken {
        admin_id: admin.id,
        name: name,
        token_hash: hash_token(&raw),
        expires_at: laravel::now().timestamp() + SignedDuration::from_hours(24 * days),
        created_at: laravel::now(),
        sql_access: sql_access
    })
    .await?;
    Ok((raw, token))
}

/// The token and admin behind a Bearer value. Unknown, expired and a
/// suspended admin all answer `None` so nothing tells them apart.
pub async fn authenticate(raw: &str) -> laravel::Result<Option<(AdminMcpToken, Admin)>> {
    if !raw.starts_with("mcp_") {
        return Ok(None);
    }
    let Some(token) = AdminMcpToken::first_where(AdminMcpToken::token_hash.eq(hash_token(raw))).await? else {
        return Ok(None);
    };
    if token.expires_at < laravel::now().timestamp() {
        return Ok(None);
    }
    let admin = Admin::find(token.admin_id)
        .await?
        .filter(|admin| admin.suspended_at.is_none());
    Ok(admin.map(|admin| (token, admin)))
}

/// Stamps `last_used_at`, at most once a minute.
pub async fn touch(token: &AdminMcpToken) {
    let now = laravel::now().timestamp();
    if token
        .last_used_at
        .is_some_and(|at| now.as_second() - at.as_second() < 60)
    {
        return;
    }
    let touched = laravel::db::table("admin_mcp_tokens")
        .filter(col("id").eq(token.id))
        .update(values! { last_used_at: now })
        .await;
    if let Err(error) = touched {
        tracing::warn!(%error, "mcp token touch");
    }
}
