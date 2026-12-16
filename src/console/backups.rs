use std::path::PathBuf;

use laravel::console::{Console, command};
use laravel::time::Timestamp;

use crate::services::backup::{self, Error, WorkDir};
use crate::services::backup_disks;
use crate::services::settings::Settings;

/// Back up the database and the uploads to the backup disk (feature "backup").
#[command("app:backup")]
pub async fn app_backup(
    /// Run even while the backup feature is off.
    #[arg(long)]
    force: bool,
    console: &mut Console,
) -> laravel::Result<u8> {
    let settings = Settings::load().await?;
    if !force && !settings.feature("backup") {
        console.info("The backup feature is off (Admin → Settings → Features); nothing to do.");
        return Ok(0);
    }
    match backup::run().await? {
        Err(Error::Running) | Err(Error::NotFound) => console.warn("A backup is already running."),
        Ok(result) => console.info(format!(
            "{}/{} on disk {:?}: {} bytes, {} uploads ({} new, {} missing), {} old backups deleted",
            backup::FOLDER,
            result.name,
            backup_disks::name(&settings),
            result.size,
            result.uploads,
            result.stored,
            result.missing,
            result.pruned
        )),
    }
    Ok(0)
}

/// Check backup completion, freshness and archive presence for remote monitoring.
#[command("backup:check")]
pub async fn backup_check(console: &mut Console) -> laravel::Result<u8> {
    if !Settings::load().await?.feature("backup") {
        console.error("the backup feature is off");
        return Ok(1);
    }
    if let Some(issue) = backup::health_issue().await? {
        console.error(issue);
        return Ok(1);
    }
    console.info("backup healthy");
    Ok(0)
}

/// Servers left running would write into the tables being replaced and
/// keep serving what they cached from the old data.
async fn servers_stopped(console: &mut Console) -> laravel::Result<bool> {
    let running = crate::services::instances::running().await?;
    if running.is_empty() {
        return Ok(true);
    }
    console.error(format!(
        "stop the app first: {} server(s) running ({}). A server that died stops counting within 90 seconds; --while-running restores anyway",
        running.len(),
        running.join(", ")
    ));
    Ok(false)
}

/// Replace the database and the uploads with a backup (a .zip file, or a
/// name on the backup disk). Stop the app first; APP_KEY (or a previous key)
/// must be the key of the server the backup came from.
#[command("app:restore")]
pub async fn app_restore(
    /// A .zip file, or the name of a backup on the backup disk.
    source: String,
    /// Do not ask for confirmation.
    #[arg(long)]
    force: bool,
    /// Restore even though app servers are running (they keep stale caches
    /// and may write during the restore).
    #[arg(long)]
    while_running: bool,
    /// Restore a plain zip (a download, or a backup made before archives
    /// were encrypted): nothing proves it unchanged.
    #[arg(long)]
    allow_unencrypted: bool,
    console: &mut Console,
) -> laravel::Result<u8> {
    if !while_running && !servers_stopped(console).await? {
        return Ok(1);
    }
    let work = WorkDir::new("restore")?;
    let path = if tokio::fs::metadata(&source).await.is_ok() {
        PathBuf::from(&source)
    } else {
        match backup::fetch(&source, work.path()).await? {
            Ok(path) => path,
            Err(_) => {
                let disk = backup_disks::name(&Settings::load().await?);
                console.error(format!("{source} is not a file nor a backup on disk {disk:?}"));
                return Ok(1);
            }
        }
    };
    // Opened and authenticated whole before anything changes, migrations
    // included.
    let path = match backup::open(&path, work.path(), allow_unencrypted) {
        Ok(path) => path,
        Err(error) => {
            console.error(format!("{source}: {error}"));
            return Ok(1);
        }
    };
    let database = laravel::config().database.default.clone();
    let question =
        format!("Every row of database {database:?} and the uploads will be replaced with {source}. Continue?");
    if !force && !console.confirm(question).default(false).await? {
        console.info("Nothing restored.");
        return Ok(0);
    }

    // The framework runs migrations only as a command: run this binary's.
    let migrate = tokio::process::Command::new(std::env::current_exe()?)
        .args(["migrate", "--force", "--no-interaction"])
        .status()
        .await?;
    if !migrate.success() {
        console.error("migrate failed");
        return Ok(1);
    }
    // Again: a server may have started during the prompt or the migrations.
    if !while_running && !servers_stopped(console).await? {
        return Ok(1);
    }
    let restored = match backup::restore(&path, true).await? {
        Ok(restored) => restored,
        Err(_) => {
            console.warn("A backup or restore is running; try again when it ends.");
            return Ok(0);
        }
    };
    crate::services::activity::backup_restored(&restored.created_at);
    for (table, count) in &restored.tables {
        console.line(format!("  {table:<28} {count}"));
    }
    console.info(format!(
        "Restored the backup of {} ({}): {} rows in {} tables, {} uploads.",
        backup_time(&restored.created_at),
        restored.database,
        restored.tables.values().sum::<i64>(),
        restored.tables.len(),
        restored.uploads
    ));
    console.warn("Restart the app so every server drops what it cached.");
    Ok(0)
}

/// A manifest's `created_at` as `2026-12-08 01:30:00 UTC`.
fn backup_time(created_at: &str) -> String {
    created_at
        .parse::<Timestamp>()
        .and_then(|at| at.in_tz("UTC"))
        .map_or_else(
            |_| created_at.to_string(),
            |at| at.strftime("%Y-%m-%d %H:%M:%S %Z").to_string(),
        )
}

#[cfg(test)]
mod tests {
    use super::backup_time;

    #[test]
    fn backup_times_name_their_zone() {
        assert_eq!(backup_time("2026-12-08T01:30:00Z"), "2026-12-08 01:30:00 UTC");
        assert_eq!(backup_time("2026-12-08T08:30:00+07:00"), "2026-12-08 01:30:00 UTC");
        assert_eq!(backup_time("yesterday"), "yesterday");
    }
}
