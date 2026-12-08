use laravel::console::{Console, command};

use crate::services::backup::{self, Error};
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

/// Replace the database and the uploads with a backup (a .zip file, or a
/// name on the backup disk). Stop the app first; APP_KEY must be the key of
/// the server the backup came from.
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
    console: &mut Console,
) -> laravel::Result<u8> {
    // Servers left running would write into the tables being replaced and
    // keep serving what they cached from the old data.
    let running = crate::services::instances::running().await?;
    if !running.is_empty() && !while_running {
        console.error(format!(
            "stop the app first: {} server(s) running ({}). A server that died stops counting within 90 seconds; --while-running restores anyway",
            running.len(),
            running.join(", ")
        ));
        return Ok(1);
    }
    let data = match tokio::fs::read(&source).await {
        Ok(data) => data,
        Err(_) => match backup::fetch(&source).await? {
            Ok(data) => data,
            Err(_) => {
                let disk = backup_disks::name(&Settings::load().await?);
                console.error(format!("{source} is not a file nor a backup on disk {disk:?}"));
                return Ok(1);
            }
        },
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
    let restored = match backup::restore(data).await? {
        Ok(restored) => restored,
        Err(_) => {
            console.warn("A backup or restore is running; try again when it ends.");
            return Ok(0);
        }
    };
    for (table, count) in &restored.tables {
        console.line(format!("  {table:<28} {count}"));
    }
    console.info(format!(
        "Restored the backup of {} ({}): {} rows in {} tables, {} uploads.",
        restored.created_at,
        restored.database,
        restored.tables.values().sum::<i64>(),
        restored.tables.len(),
        restored.uploads
    ));
    console.warn("Restart the app so every server drops what it cached.");
    Ok(0)
}
