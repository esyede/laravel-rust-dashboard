use laravel::console::{Console, command};

use crate::services::prune;

/// Delete expired tokens, old read notifications, failed jobs and audit
/// entries (Settings › Retention).
#[command("app:prune")]
pub async fn app_prune(console: &mut Console) -> laravel::Result<u8> {
    for (table, deleted) in prune::prune().await? {
        console.info(format!("{table}: {deleted} deleted"));
    }
    Ok(0)
}
