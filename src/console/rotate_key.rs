use std::time::{Duration, Instant};

use laravel::console::{Console, command};

use crate::services::key_rotation::Rotation;

/// Re-encrypt secret settings, 2FA secrets and KYC files from OLD_APP_KEY
/// to the current APP_KEY.
///
/// Put the new key in APP_KEY, run with OLD_APP_KEY set to the old one
/// (--dry-run first), restart the app, then run once more to catch values
/// written with the old key before the restart. The old key comes from the
/// environment, not a flag, so it stays out of the shell history.
#[command("app:rotate-key")]
pub async fn rotate_key(
    /// Count what would be rotated, write nothing.
    #[arg(long)]
    dry_run: bool,
    /// Rows per query.
    #[arg(long, default_value_t = 200)]
    batch: u64,
    /// Milliseconds to wait between batches.
    #[arg(long, default_value_t = 20)]
    pause: u64,
    console: &mut Console,
) -> laravel::Result<u8> {
    let old = std::env::var("OLD_APP_KEY").unwrap_or_default();
    if old.is_empty() {
        console.error("set OLD_APP_KEY to the previous APP_KEY (APP_KEY must already hold the new one)");
        return Ok(1);
    }
    let mut rotation = match Rotation::new(&old) {
        Ok(rotation) => rotation,
        Err(error) => {
            console.error(error);
            return Ok(1);
        }
    };
    rotation.dry_run = dry_run;
    rotation.batch = batch.max(1);
    rotation.pause = Duration::from_millis(pause);
    let started = Instant::now();
    let (result, outcome) = rotation.run().await;
    for name in ["settings", "users", "admins", "kyc_files"] {
        if let Some(count) = result.get(name) {
            console.info(format!(
                "{name:<10} rotated {}, already current {}, unreadable {}",
                count.rotated, count.current, count.failed
            ));
        }
    }
    outcome?;
    let failed: u64 = result.values().map(|count| count.failed).sum();
    let mode = if dry_run { "dry run, nothing written" } else { "done" };
    console.info(format!("{mode} in {}ms", started.elapsed().as_millis()));
    if failed > 0 {
        console.error(format!(
            "{failed} value(s) open with neither key and were left as they are"
        ));
        return Ok(1);
    }
    Ok(0)
}
