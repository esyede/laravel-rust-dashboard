//! A running server or queue worker announces itself: a row in
//! `app_instances`, written when it starts, refreshed every 30 seconds and
//! deleted when it stops gracefully. `app:restore` refuses to run beside a
//! live app; a process that died stops counting once its row expires.

use std::sync::LazyLock;

use laravel::config::Config;
use laravel::db::{self, col, values};
use laravel::task::Ticks;
use laravel::time::{Timestamp, ToSpan};

const TTL_SECONDS: i64 = 90;

static NAME: LazyLock<String> = LazyLock::new(|| {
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
});

pub fn ticks(ticks: &mut Ticks, _config: &Config) {
    ticks
        .every(30.seconds(), beat)
        .name("instances:beat")
        .immediately()
        .when(|host| host.is_server() || host.is_worker());
    // Never due while the process runs (the beat keeps the row): it only
    // runs once, at shutdown.
    ticks
        .every((24 * 365).hours(), withdraw)
        .name("instances:withdraw")
        .run_on_shutdown()
        .when(|host| host.is_server() || host.is_worker());
}

async fn beat() -> laravel::Result<()> {
    let name = NAME.as_str();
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

async fn withdraw() -> laravel::Result<()> {
    db::table("app_instances")
        .filter(col("name").eq(NAME.as_str()))
        .delete()
        .await?;
    Ok(())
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
