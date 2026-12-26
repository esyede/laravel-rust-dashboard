//! Work a queued job does once, even when it runs again: the framework
//! inserts a job twice when the database connection drops during the
//! insert (both copies carry the same payload), and a job whose worker
//! died is taken up by another. The `once_runs` table keeps who runs what,
//! so every worker sees it whatever the cache store.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use laravel::db::{self, col, values};
use laravel::prelude::*;

use crate::support::sql::write_once;

/// A run older than this lost its worker: longer than a job may take (60
/// seconds).
const STALE: i64 = 70;
/// How long a copy waits for a run in progress, in half seconds.
const WAITS: u32 = 100;

/// Names one dispatch; made before the job is queued.
pub fn token() -> String {
    crate::services::auth::generate_token().1
}

/// The run holding a token.
pub struct Run {
    token: String,
    owner: String,
    sealed: AtomicBool,
}

impl Run {
    fn row(&self) -> db::Builder {
        db::table("once_runs").filter(col("token").eq(&self.token) & col("owner").eq(&self.owner))
    }

    /// Marks the work done. Called right before a step that cannot be taken
    /// back, it keeps the work from running again however that step ends;
    /// called in a transaction, it holds exactly when the rest of it does.
    pub async fn seal(&self) -> laravel::Result<()> {
        let sealed = write_once(self.row().filter(col("done").eq(false)).update(values! { done: true })).await?;
        if sealed == 0 {
            return Err(laravel::Error::msg("another run of this job took over"));
        }
        self.sealed.store(true, Ordering::SeqCst);
        Ok(())
    }

    /// Takes `seal` back: the step surely did not happen.
    pub async fn unseal(&self) -> laravel::Result<()> {
        write_once(self.row().update(values! { done: false })).await?;
        self.sealed.store(false, Ordering::SeqCst);
        Ok(())
    }

    pub fn is_sealed(&self) -> bool {
        self.sealed.load(Ordering::SeqCst)
    }

    /// Lets failed work run again, unless it was sealed. A seal that
    /// answered an error may still have been written: the row goes too.
    async fn release(&self) {
        let mut row = self.row();
        if self.is_sealed() {
            row = row.filter(col("done").eq(false));
        }
        if let Err(error) = row.delete().await {
            tracing::error!(%error, "job not released; it can run again in {STALE} seconds");
        }
    }
}

/// Runs `work` unless another run of the job finished it; `None` when one
/// did. Work that fails before it is sealed may run again. A job queued
/// before it had a token runs as is.
pub async fn once<T>(token: &str, work: impl AsyncFnOnce(&Run) -> laravel::Result<T>) -> laravel::Result<Option<T>> {
    let run = Run {
        token: if token.is_empty() {
            self::token()
        } else {
            token.to_string()
        },
        owner: self::token(),
        sealed: AtomicBool::new(false),
    };
    if !claim(&run).await? {
        return Ok(None);
    }
    match work(&run).await {
        Ok(result) => {
            // The work is done: an error here must not run it again.
            if !run.is_sealed()
                && let Err(error) = run.seal().await
            {
                tracing::error!(%error, "job not marked as done");
            }
            Ok(Some(result))
        }
        Err(error) => {
            run.release().await;
            Err(error)
        }
    }
}

/// Whether `run` got the token; `false` when the work is done.
async fn claim(run: &Run) -> laravel::Result<bool> {
    for _ in 0..WAITS {
        let now = laravel::now().timestamp();
        let new = values! { token: &run.token, owner: &run.owner, done: false, claimed_at: now };
        if write_once(db::table("once_runs").insert_or_ignore(new)).await? > 0 {
            return Ok(true);
        }
        let held = db::table("once_runs").filter(col("token").eq(&run.token));
        if held.clone().filter(col("done").eq(true)).count().await? > 0 {
            return Ok(false);
        }
        let stale = held.filter(col("done").eq(false) & col("claimed_at").lt(now - STALE.seconds()));
        if write_once(stale.update(values! { owner: &run.owner, claimed_at: now })).await? > 0 {
            return Ok(true);
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    Err(laravel::Error::msg("another run of this job is still in progress"))
}
