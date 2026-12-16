//! Magic-link sign-in.

use laravel::db;
use laravel::model::{create, update};
use laravel::time::Timestamp;
use rand::RngCore;
use sha2::{Digest, Sha256};

use crate::models::{AuthToken, User};
use crate::services::settings::Settings;

pub const PURPOSE_LOGIN: &str = "login";
pub const PURPOSE_SIGNUP: &str = "signup";
pub const PURPOSE_EMAIL_CHANGE: &str = "email_change";

/// How long a login, signup or admin login link works (Login protection).
pub async fn link_minutes() -> laravel::Result<i64> {
    Ok(Settings::load().await?.int("login.link_minutes"))
}

/// How long an email change link works (Login protection).
pub async fn email_change_minutes() -> laravel::Result<i64> {
    Ok(Settings::load().await?.int("login.email_change_minutes"))
}

/// When a link made now for `minutes` stops working.
pub fn expires_in(minutes: i64) -> Timestamp {
    Timestamp::from(laravel::now() + std::time::Duration::from_secs(minutes.max(1) as u64 * 60))
}

/// Errors whose message is the lang key shown to the visitor.
#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    #[error("auth.invalid_link")]
    InvalidLink,
    #[error("auth.suspended")]
    Suspended,
    #[error("auth.signup_disabled")]
    SignupDisabled,
    #[error("auth.email_change.wrong_browser")]
    WrongBrowser,
    #[error("auth.email_change.taken")]
    EmailTaken,
}

impl AuthError {
    pub fn lang_key(&self) -> String {
        self.to_string()
    }
}

pub fn normalize_email(email: &str) -> String {
    email.trim().to_lowercase()
}

/// (raw, sha256 hex): only the hash is stored, the raw value is mailed once.
pub fn generate_token() -> (String, String) {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    let raw = hex::encode(bytes);
    let hash = hash_token(&raw);
    (raw, hash)
}

pub fn hash_token(raw: &str) -> String {
    hex::encode(Sha256::digest(raw.as_bytes()))
}

fn expired(expires_at: Option<Timestamp>) -> bool {
    expires_at.is_none_or(|t| t < Timestamp::from(laravel::now()))
}

/// Stores a login token for `email` and returns the raw token. Only an
/// existing account can use it.
pub async fn request_magic_link(email: &str) -> laravel::Result<String> {
    store_link(email, PURPOSE_LOGIN, None).await
}

/// Stores a link that makes the account of the register form and returns
/// the raw token.
pub async fn request_signup_link(email: &str, name: &str) -> laravel::Result<String> {
    store_link(email, PURPOSE_SIGNUP, Some(name.trim())).await
}

async fn store_link(email: &str, purpose: &str, name: Option<&str>) -> laravel::Result<String> {
    let email = normalize_email(email);
    let (raw, hash) = generate_token();
    let user = User::first_where(User::email.eq(&email)).await?;
    let expires_at = expires_in(link_minutes().await?);
    create!(AuthToken {
        user_id: user.map(|u| u.id),
        email: &email,
        purpose: purpose,
        name: name,
        token_hash: &hash,
        expires_at: expires_at,
        created_at: laravel::now(),
    })
    .await?;
    Ok(raw)
}

/// The still-usable token behind a raw link (for the confirm page).
pub async fn preview(raw: &str) -> laravel::Result<Option<AuthToken>> {
    let token = AuthToken::first_where(AuthToken::token_hash.eq(hash_token(raw))).await?;
    Ok(token.filter(|t| t.used_at.is_none() && !expired(t.expires_at)))
}

/// Uses a login or signup link: returns the account and whether it is
/// new. Only a signup link makes an account, with the register form's name,
/// the terms accepted and `locale`; one whose address got an account in
/// the meantime signs in to it.
pub async fn consume_magic_link(
    raw: &str,
    signup_enabled: bool,
    locale: &str,
) -> laravel::Result<Result<(User, bool), AuthError>> {
    let Some(token) = preview(raw).await? else {
        return Ok(Err(AuthError::InvalidLink));
    };
    if token.purpose != PURPOSE_LOGIN && token.purpose != PURPOSE_SIGNUP {
        return Ok(Err(AuthError::InvalidLink));
    }
    let email = normalize_email(&token.email);
    db::transaction(async |_| {
        // Lock an account by primary key. A locking lookup for a missing
        // signup address can hold a MySQL gap lock while another signup inserts it.
        let account_id = match token.user_id {
            Some(id) => Some(id),
            None if token.purpose == PURPOSE_SIGNUP => {
                User::first_where(User::email.eq(&email)).await?.map(|user| user.id)
            }
            None => return Ok(Err(AuthError::InvalidLink)),
        };
        let existing = if let Some(id) = account_id {
            User::query()
                .filter(User::id.eq(id))
                .lock_for_update()
                .first()
                .await?
                .filter(|user| normalize_email(&user.email) == email)
        } else {
            None
        };
        match &existing {
            None if account_id.is_some() => {
                return Ok(Err(AuthError::InvalidLink));
            }
            None if !signup_enabled => return Ok(Err(AuthError::SignupDisabled)),
            Some(user) if user.suspended_at.is_some() => return Ok(Err(AuthError::Suspended)),
            _ => {}
        }
        // Atomic single-use claim: of two concurrent clicks only one wins.
        if !claim(token.id).await? {
            return Ok(Err(AuthError::InvalidLink));
        }
        let now = laravel::now();
        if let Some(mut user) = existing {
            sign_in(&mut user).await?;
            return Ok(Ok((user, false)));
        }
        // In a savepoint: a signup through another link for the same
        // address may have made the account since it was looked up.
        let created = db::transaction(async |_| {
            create!(User {
                email: &email,
                name: token.name.as_deref().unwrap_or_default(),
                locale: locale,
                terms_accepted_at: now.clone(),
                email_verified_at: now.clone(),
                last_login_at: now.clone(),
            })
            .await
        })
        .await;
        match created {
            Ok(user) => Ok(Ok((user, true))),
            Err(error) if db::is_unique_violation(&error) => {
                let Some(mut user) = User::query()
                    .filter(User::email.eq(&email))
                    .lock_for_update()
                    .first()
                    .await?
                else {
                    return Err(error);
                };
                if user.suspended_at.is_some() {
                    return Ok(Err(AuthError::Suspended));
                }
                sign_in(&mut user).await?;
                Ok(Ok((user, false)))
            }
            Err(error) => Err(error),
        }
    })
    .await
}

/// Marks a link used; false when another request used it first.
async fn claim(token_id: u64) -> laravel::Result<bool> {
    let now = Timestamp::from(laravel::now());
    let claimed = update!(AuthToken::query().filter(AuthToken::id.eq(token_id) & AuthToken::used_at.is_null() & AuthToken::expires_at.gt(now)) {
        used_at: now,
    })
    .await?;
    Ok(claimed > 0)
}

async fn sign_in(user: &mut User) -> laravel::Result<()> {
    let now = laravel::now();
    update!(user {
        email_verified_at: now.clone(),
        last_login_at: now
    })
    .await?;
    Ok(())
}

/// Stores a link that moves `user` to `new_email`, mailed to the new
/// address; returns the raw token.
pub async fn request_email_change(user: &User, new_email: &str) -> laravel::Result<String> {
    let (raw, hash) = generate_token();
    let expires_at = expires_in(email_change_minutes().await?);
    create!(AuthToken {
        user_id: user.id,
        email: normalize_email(new_email),
        purpose: PURPOSE_EMAIL_CHANGE,
        token_hash: &hash,
        expires_at: expires_at,
        created_at: laravel::now(),
    })
    .await?;
    Ok(raw)
}

/// Applies an email change; only the browser signed in as the requesting
/// account may use the link. Returns the account and its previous address.
pub async fn consume_email_change(
    raw: &str,
    actor_id: Option<u64>,
) -> laravel::Result<Result<(User, String), AuthError>> {
    let Some(token) = preview(raw).await?.filter(|t| t.purpose == PURPOSE_EMAIL_CHANGE) else {
        return Ok(Err(AuthError::InvalidLink));
    };
    if actor_id.is_none() || token.user_id != actor_id {
        return Ok(Err(AuthError::WrongBrowser));
    }
    let id = actor_id.unwrap_or_default();
    let email = normalize_email(&token.email);
    if User::first_where(User::email.eq(&email))
        .await?
        .is_some_and(|taken| taken.id != id)
    {
        return Ok(Err(AuthError::EmailTaken));
    }
    db::transaction(async |_| {
        let Some(mut user) = User::query().filter(User::id.eq(id)).lock_for_update().first().await? else {
            return Ok(Err(AuthError::InvalidLink));
        };
        if user.suspended_at.is_some() || !claim(token.id).await? {
            return Ok(Err(AuthError::InvalidLink));
        }
        let previous = user.email.clone();
        // Another account may have taken the address since the check; the
        // rollback leaves the link usable.
        update!(user {
            email: &email,
            email_verified_at: laravel::now()
        })
        .await?;
        revoke_pending_links(user.id).await?;
        Ok(Ok((user, previous)))
    })
    .await
    .or_else(|error| {
        if db::is_unique_violation(&error) {
            Ok(Err(AuthError::EmailTaken))
        } else {
            Err(error)
        }
    })
}

/// Onboarding is done once the account has a name and accepted the terms.
pub fn needs_onboarding(user: &User) -> bool {
    user.name.trim().is_empty() || user.terms_accepted_at.is_none()
}

pub(crate) async fn revoke_pending_links(user_id: u64) -> laravel::Result<()> {
    AuthToken::query()
        .filter(AuthToken::user_id.eq(user_id) & AuthToken::used_at.is_null())
        .delete()
        .await?;
    Ok(())
}
