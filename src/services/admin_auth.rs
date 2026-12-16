//! Admin magic-link sign-in.

use laravel::model::{create, update};
use laravel::time::Timestamp;

use crate::models::{Admin, AdminAuthToken};
use crate::services::auth::{expires_in, generate_token, hash_token, link_minutes, normalize_email};

/// The session key that holds the signed-in admin.
pub const SESSION_KEY: &str = "admin_id";
/// While an admin views the app as a member: the admin to return to.
pub const IMPERSONATOR_KEY: &str = "impersonator_admin_id";

#[derive(Debug, thiserror::Error)]
pub enum AdminAuthError {
    #[error("admin.invalid_link")]
    InvalidLink,
    #[error("admin.suspended")]
    Suspended,
}

/// Stores a login token for an existing admin and returns the raw token.
/// `None` for any other address: nothing is mailed, so the form cannot mail
/// arbitrary addresses, yet it answers the same either way.
pub async fn request_magic_link(email: &str) -> laravel::Result<Option<(Admin, String)>> {
    let email = normalize_email(email);
    let Some(admin) = Admin::first_where(Admin::email.eq(&email)).await? else {
        return Ok(None);
    };
    let (raw, hash) = generate_token();
    let expires_at = expires_in(link_minutes().await?);
    create!(AdminAuthToken {
        admin_id: admin.id,
        email: &email,
        token_hash: &hash,
        expires_at: expires_at,
        created_at: laravel::now(),
    })
    .await?;
    Ok(Some((admin, raw)))
}

/// The still-usable token behind a raw link (for the confirm page).
pub async fn preview(raw: &str) -> laravel::Result<Option<AdminAuthToken>> {
    let token = AdminAuthToken::first_where(AdminAuthToken::token_hash.eq(hash_token(raw))).await?;
    let now = Timestamp::from(laravel::now());
    Ok(token.filter(|t| t.used_at.is_none() && t.admin_id.is_some() && t.expires_at.is_some_and(|at| at > now)))
}

/// Uses a login link: claims it atomically and returns the admin.
pub async fn consume_magic_link(raw: &str) -> laravel::Result<Result<Admin, AdminAuthError>> {
    let Some(token) = preview(raw).await? else {
        return Ok(Err(AdminAuthError::InvalidLink));
    };
    laravel::db::transaction(async |_| {
        let Some(mut admin) = Admin::query()
            .filter(Admin::id.eq(token.admin_id.unwrap_or_default()) & Admin::email.eq(&token.email))
            .lock_for_update()
            .first()
            .await?
        else {
            return Ok(Err(AdminAuthError::InvalidLink));
        };
        if admin.suspended_at.is_some() {
            return Ok(Err(AdminAuthError::Suspended));
        }
        let now = Timestamp::from(laravel::now());
        let claimed = update!(AdminAuthToken::query().filter(AdminAuthToken::id.eq(token.id)
            & AdminAuthToken::used_at.is_null() & AdminAuthToken::expires_at.gt(now)) { used_at: now })
        .await?;
        if claimed == 0 {
            return Ok(Err(AdminAuthError::InvalidLink));
        }
        update!(admin {
            email_verified_at: now,
            last_login_at: now
        })
        .await?;
        Ok(Ok(admin))
    })
    .await
}
