//! Failed queue jobs for the panel: what failed and why, how deep the queue
//! is, and putting a job back on its queue.
//!
//! The framework retries a failed job only from its `queue:retry` command,
//! so a retry here does what that command does for the `database` driver:
//! the payload goes back to the jobs table with a fresh dispatch time and
//! no deduplication id, and the failed row goes, in one transaction.

use laravel::config::queue::{ConnectionConfig, FailedJobs};
use laravel::db::{self, values};
use laravel::queue::{self, QueueSizes};
use serde_json::Value;

use crate::models::FailedJob;

/// How many failed jobs one "retry all" puts back.
pub const RETRY_ALL_BATCH: u64 = 500;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    /// Retried or deleted meanwhile.
    #[error("admin.failed_jobs.gone")]
    Gone,
    /// Not on a `database` queue that shares the failed jobs' database, or
    /// its payload is unreadable: retry it with `queue:retry`.
    #[error("admin.failed_jobs.not_retryable")]
    NotRetryable,
}

/// The job's name: what the worker shows, from its payload.
pub fn name(payload: &str) -> String {
    let payload: Value = serde_json::from_str(payload).unwrap_or_default();
    ["display_name", "job"]
        .iter()
        .find_map(|key| payload[key].as_str().filter(|name| !name.is_empty()))
        .unwrap_or("?")
        .to_string()
}

/// The jobs table of a connection, when a retry can write to it.
fn jobs_table(connection: &str) -> Option<String> {
    let config = &laravel::config().queue;
    let FailedJobs::Database(failed) = &config.failed else {
        return None;
    };
    match config.connections.get(connection) {
        // One transaction holds both tables only on the default database.
        Some(ConnectionConfig::Database(jobs)) if jobs.connection.is_none() && failed.connection.is_none() => {
            Some(jobs.table.clone())
        }
        _ => None,
    }
}

/// Whether the panel can put the job back, or `queue:retry` must.
pub fn retryable(job: &FailedJob) -> bool {
    jobs_table(&job.connection).is_some()
}

/// Puts the job back on its queue.
pub async fn retry(job: &FailedJob) -> laravel::Result<Result<(), Error>> {
    let Some(table) = jobs_table(&job.connection) else {
        return Ok(Err(Error::NotRetryable));
    };
    let Ok(Value::Object(mut payload)) = serde_json::from_str::<Value>(&job.payload) else {
        return Ok(Err(Error::NotRetryable));
    };
    let now = laravel::now().timestamp();
    payload.insert("dispatched_at".into(), now.as_second().into());
    payload.remove("deduplication_id");
    let payload = Value::Object(payload).to_string();
    let (job_id, queue) = (job.job_id.clone(), job.queue.clone());
    db::transaction(async |_| {
        // Deleted first: of two retries at once, only one requeues it.
        let claimed = FailedJob::query()
            .filter(FailedJob::job_id.eq(&job_id))
            .delete()
            .await?;
        if claimed == 0 {
            return Ok::<_, laravel::Error>(Err(Error::Gone));
        }
        db::table(table.as_str())
            .insert(values! { queue: &queue, payload: &payload, attempts: 0, available_at: now, created_at: now })
            .await?;
        Ok(Ok(()))
    })
    .await
}

/// Retries the oldest failed jobs that can be, a batch at a time. Answers
/// how many went back and how many must be retried from the console.
pub async fn retry_all() -> laravel::Result<(u64, u64)> {
    // Only connections the panel can retry: a batch of others would stall
    // every click on jobs it can only skip.
    let connections: Vec<String> = laravel::config()
        .queue
        .connections
        .keys()
        .filter(|name| jobs_table(name).is_some())
        .cloned()
        .collect();
    let skipped_total = FailedJob::query()
        .filter(FailedJob::connection.is_not_in(connections.clone()))
        .count()
        .await?;
    let jobs = FailedJob::query()
        .filter(FailedJob::connection.is_in(connections))
        .order_by(FailedJob::id)
        .limit(RETRY_ALL_BATCH)
        .get()
        .await?;
    let (mut retried, mut skipped) = (0, skipped_total);
    for job in jobs {
        match retry(&job).await? {
            Ok(()) => retried += 1,
            Err(Error::NotRetryable) => skipped += 1,
            Err(Error::Gone) => {}
        }
    }
    Ok((retried, skipped))
}

/// The default connection and its queue, when it keeps jobs (`sync` runs
/// them at once, `discard` drops them).
pub fn default_queue() -> Option<(String, String)> {
    let connection = queue::manager().default_connection().to_string();
    let name = match laravel::config().queue.connections.get(&connection)? {
        ConnectionConfig::Database(config) => config.queue.clone(),
        ConnectionConfig::Redis(config) => config.queue.clone(),
        ConnectionConfig::Sqs(config) => config.queue.clone(),
        ConnectionConfig::Cloud(config) => config.connection.queue.clone(),
        ConnectionConfig::Custom(config) => config.queue.clone(),
        _ => return None,
    };
    Some((connection, name))
}

/// How many jobs wait on the default queue (`None`: the driver cannot say).
pub async fn depth() -> laravel::Result<Option<QueueSizes>> {
    let Some((connection, name)) = default_queue() else {
        return Ok(None);
    };
    queue::manager().sizes(&connection, &name).await
}
