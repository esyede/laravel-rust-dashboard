use laravel::console::{Console, command};

use crate::services::content;

/// Notify members of news whose publication time has come.
#[command("news:notify")]
pub async fn news_notify(console: &mut Console) -> laravel::Result<u8> {
    let (articles, notified) = content::notify_due().await?;
    if articles > 0 {
        console.info(format!("announced {articles} article(s), {notified} notification(s)"));
    }
    Ok(0)
}
