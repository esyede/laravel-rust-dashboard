//! Work a queued job does once, even when the queue holds the job twice:
//! the framework inserts a job again when the database connection drops
//! during the insert, and both copies carry the same payload.

use std::future::Future;

use laravel::cache;
use laravel::prelude::*;

/// Names one dispatch; made before the job is queued.
pub fn token() -> String {
    crate::services::auth::generate_token().1
}

/// Runs `work` unless a copy of the job finished it; `None` when one did.
/// Failed work may run again. A job queued before it had a token runs as is.
pub async fn once<T, F, Fut>(token: &str, work: F) -> laravel::Result<Option<T>>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = laravel::Result<T>>,
{
    if token.is_empty() {
        return work().await.map(Some);
    }
    let done = format!("once:{token}");
    // Longer than a job may run (60 seconds), so the lock outlives the work.
    cache::lock(&format!("{done}:lock"), 70.seconds())?
        .block(50.seconds())
        .get(async || {
            if cache::has(&done).await? {
                return Ok(None);
            }
            let result = work().await?;
            // The work is done: an error here must not run it again.
            if let Err(error) = cache::put(&done, true, 1.days()).await {
                tracing::error!(%error, "job not marked as done");
            }
            Ok(Some(result))
        })
        .await
}
