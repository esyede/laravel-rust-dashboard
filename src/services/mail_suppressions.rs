//! Addresses no mail goes to: the mail server refused them for good.
//! Sending again would only bounce and wear down the sender's reputation;
//! an admin removes an entry once the mailbox works again.

use laravel::model::create;

use crate::models::MailSuppression;
use crate::services::auth::normalize_email;

pub async fn suppressed(email: &str) -> laravel::Result<bool> {
    MailSuppression::query()
        .filter(MailSuppression::email.eq(normalize_email(email)))
        .exists()
        .await
}

/// Suppresses `email` (an address already listed keeps its entry).
pub async fn add(email: &str, reason: &str) -> laravel::Result<()> {
    let email = normalize_email(email);
    if suppressed(&email).await? {
        return Ok(());
    }
    let reason: String = reason.chars().take(255).collect();
    if let Err(error) = create!(MailSuppression {
        email: &email,
        reason: &reason
    })
    .await
    {
        // Two refusals of one address at once: the other insert won.
        if !suppressed(&email).await? {
            return Err(error);
        }
    }
    Ok(())
}
