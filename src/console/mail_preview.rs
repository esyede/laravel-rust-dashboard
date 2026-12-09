use laravel::console::{Console, command};

use crate::services::mail;

/// Send a sample mail through the template engine and HTML mail layout.
#[command("mail:preview")]
pub async fn mail_preview(
    /// Where to send it (default preview@saas.test).
    email: Option<String>,
    console: &mut Console,
) -> laravel::Result<u8> {
    let to = email
        .filter(|email| !email.trim().is_empty())
        .unwrap_or_else(|| "preview@saas.test".into());
    let link = laravel::url::to("/login/magic/sample");
    let minutes = crate::services::auth::link_minutes().await?.to_string();
    mail::send_now("auth.magic_link", "en", &to, &[("link", link), ("minutes", minutes)]).await?;
    console.info(format!("Sample mail sent to {to}"));
    Ok(0)
}
