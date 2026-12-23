//! What an admin does to a member account.

use laravel::model::update;

use crate::models::{AuthToken, User};
use crate::services::auth::normalize_email;

#[derive(Debug, thiserror::Error)]
pub enum AdminUserError {
    #[error("admin.users.email_taken")]
    EmailTaken,
}

/// Saves only the edited columns (a 2FA or suspension change made since the
/// page loaded is not written back). Returns whether the email changed; an
/// admin's change counts as verified.
pub async fn update(
    user: &mut User,
    name: &str,
    email: &str,
    locale: &str,
    timezone: &str,
) -> laravel::Result<Result<bool, AdminUserError>> {
    let email = normalize_email(email);
    let saved = laravel::db::transaction(async |_| {
        // The page's copy may be old by now.
        *user = User::query()
            .filter(User::id.eq(user.id))
            .lock_for_update()
            .first_or_fail()
            .await?;
        let email_changed = email != user.email;
        if email_changed {
            if User::query()
                .filter(User::email.eq(&email) & User::id.ne(user.id))
                .exists()
                .await?
            {
                return Ok(Err(AdminUserError::EmailTaken));
            }
            update!(user {
                email: &email,
                email_verified_at: laravel::now()
            })
            .await?;
            crate::services::auth::revoke_pending_links(user.id).await?;
        }
        update!(user {
            name: name,
            locale: locale,
            timezone: timezone
        })
        .await?;
        Ok(Ok(email_changed))
    })
    .await;
    match saved {
        Err(error) if laravel::db::is_unique_violation(&error) => Ok(Err(AdminUserError::EmailTaken)),
        saved => saved,
    }
}

/// Blocks the account at once: the session guard skips suspended members,
/// and their unused login links are revoked.
pub async fn suspend(user: &mut User) -> laravel::Result<()> {
    update!(user {
        suspended_at: laravel::now()
    })
    .await?;
    AuthToken::query()
        .filter(AuthToken::email.eq(&user.email) & AuthToken::used_at.is_null())
        .delete()
        .await?;
    Ok(())
}

pub async fn unsuspend(user: &mut User) -> laravel::Result<()> {
    update!(user {
        suspended_at: None::<laravel::time::Timestamp>
    })
    .await?;
    Ok(())
}
