//! A serving process announces itself (Go `instances.go`): a row in
//! `app_instances`, refreshed every 30 seconds. `app:restore` refuses to run
//! beside a live app; a process that died stops counting once its row
//! expires.

use std::sync::OnceLock;
use std::time::Duration;

use laravel::db::{self, col, values};
use laravel::time::Timestamp;

const BEAT: Duration = Duration::from_secs(30);
const TTL_SECONDS: i64 = 90;

static STARTED: OnceLock<()> = OnceLock::new();

fn name() -> String {
    let host = std::env::var("HOSTNAME")
        .ok()
        .filter(|host| !host.is_empty())
        .or_else(|| {
            std::process::Command::new("hostname")
                .output()
                .ok()
                .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
        })
        .unwrap_or_else(|| "host".into());
    format!("{host}:{}", std::process::id())
}

async fn beat(name: &str) -> laravel::Result<()> {
    let expires_at = laravel::now().timestamp() + laravel::time::SignedDuration::from_secs(TTL_SECONDS);
    let updated = db::table("app_instances")
        .filter(col("name").eq(name))
        .update(values! { expires_at: expires_at })
        .await?;
    if updated == 0 {
        db::table("app_instances")
            .insert(values! { name: name, expires_at: expires_at })
            .await?;
    }
    Ok(())
}

/// Starts this process's announcement once (the first request does).
pub fn announce() {
    if laravel::config().app.env.as_str() == "testing" || STARTED.set(()).is_err() {
        return;
    }
    // task::spawn carries the app context `laravel::now()` and the database need.
    laravel::task::spawn(async {
        let name = name();
        loop {
            if let Err(error) = beat(&name).await {
                tracing::warn!("instance heartbeat: {error}");
            }
            tokio::time::sleep(BEAT).await;
        }
    });
}

/// The processes that announced themselves recently.
pub async fn running() -> laravel::Result<Vec<String>> {
    let now: Timestamp = laravel::now().timestamp();
    let rows = db::table("app_instances")
        .filter(col("expires_at").ge(now))
        .order_by("name")
        .pluck::<String>("name")
        .await?;
    Ok(rows)
}
