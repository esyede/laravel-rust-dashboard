//! Team-scoped API tokens. The raw `sk_…` value is shown once; only its
//! SHA-256 hash is stored.

use laravel::db::{col, values};
use laravel::model::create;
use laravel::time::Timestamp;
use rand::RngCore;

use crate::models::{ApiToken, Team, User};
use crate::services::auth::hash_token;
use crate::services::entitlements;
use crate::services::notifications::notify;
use crate::services::settings::Settings;

#[derive(Debug, PartialEq, thiserror::Error)]
pub enum Error {
    #[error("team.settings.api.expires_too_far")]
    TooLong,
    #[error("team.settings.api.limit_reached")]
    LimitReached(i64),
}

/// The team's tokens that still work.
pub async fn active_count(team: &Team) -> laravel::Result<i64> {
    let now = laravel::now().timestamp();
    Ok(ApiToken::query()
        .filter(
            ApiToken::team_id.eq(team.id)
                & ApiToken::revoked_at.is_null()
                & (ApiToken::expires_at.is_null() | ApiToken::expires_at.gt(now)),
        )
        .count()
        .await? as i64)
}

/// Mints a token; no expiry means the longest `api.max_token_days` allows.
pub async fn create(
    actor: &User,
    team: &Team,
    name: &str,
    expires_at: Option<Timestamp>,
) -> laravel::Result<Result<(String, ApiToken), Error>> {
    let limit = entitlements::team_limit(team, entitlements::LIMIT_API_TOKENS).await?;
    let days = Settings::load().await?.int("api.max_token_days");
    let mut expires_at = expires_at;
    if days > 0 {
        let longest = longest_expiry(days)?;
        match expires_at {
            None => expires_at = Some(longest),
            Some(at) if at > longest => return Ok(Err(Error::TooLong)),
            Some(_) => {}
        }
    }
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    let raw = format!("sk_{}", hex::encode(bytes));
    let token = laravel::db::transaction(async |_tx| {
        // The team's row is locked so two creates cannot share the last slot.
        laravel::db::table("teams")
            .filter(col("id").eq(team.id))
            .lock_for_update()
            .value::<u64>("id")
            .await?;
        if active_count(team).await? >= limit {
            return Ok(None);
        }
        Ok(Some(
            create!(ApiToken {
                user_id: actor.id,
                team_id: team.id,
                name: name,
                token_hash: hash_token(&raw),
                expires_at: expires_at
            })
            .await?,
        ))
    })
    .await?;
    let Some(token) = token else {
        return Ok(Err(Error::LimitReached(limit)));
    };
    let url = serde_json::json!({ "url": format!("/teams/{}/settings/api", team.id) });
    notify(
        actor,
        "security.api_token_created",
        &[("name", name.to_string()), ("team", team.name.clone())],
        Some(url),
    )
    .await;
    Ok(Ok((raw, token)))
}

/// The end of the day `days` from now (UTC).
fn longest_expiry(days: i64) -> laravel::Result<Timestamp> {
    let today = laravel::now().timestamp().in_tz("UTC")?.date();
    let after = today.checked_add(laravel::time::Span::new().days(days + 1))?;
    let start = Timestamp::from(after.in_tz("UTC")?);
    Ok(start.checked_sub(laravel::time::Span::new().seconds(1))?)
}

/// Retires one active token of the team.
pub async fn revoke(token: &ApiToken) -> laravel::Result<()> {
    laravel::db::table("api_tokens")
        .filter(col("id").eq(token.id) & col("revoked_at").is_null())
        .update(values! { revoked_at: laravel::now().timestamp() })
        .await?;
    Ok(())
}

/// The token and owner behind a Bearer value. Unknown, revoked, expired
/// and suspended all answer `None` so nothing tells them apart.
pub async fn authenticate(raw: &str) -> laravel::Result<Option<(ApiToken, User)>> {
    if raw.is_empty() {
        return Ok(None);
    }
    let Some(token) = ApiToken::first_where(ApiToken::token_hash.eq(hash_token(raw))).await? else {
        return Ok(None);
    };
    let now = laravel::now().timestamp();
    if token.revoked_at.is_some() || token.expires_at.is_some_and(|at| at < now) {
        return Ok(None);
    }
    let user = User::find(token.user_id)
        .await?
        .filter(|user| user.suspended_at.is_none());
    Ok(user.map(|user| (token, user)))
}

/// Stamps `last_used_at`, at most once a minute and only that column: a
/// full save could write a stale `revoked_at` over a revoke in flight.
pub async fn touch(token: &ApiToken) {
    let now = laravel::now().timestamp();
    if token
        .last_used_at
        .is_some_and(|at| now.as_second() - at.as_second() < 60)
    {
        return;
    }
    let touched = laravel::db::table("api_tokens")
        .filter(col("id").eq(token.id))
        .update(values! { last_used_at: now })
        .await;
    if let Err(error) = touched {
        tracing::error!(%error, "touch api token");
    }
}
