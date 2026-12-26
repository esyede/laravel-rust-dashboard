//! Deletes rows (and editor images) no longer needed, with the retention windows of Settings ›
//! System › Retention. Every step is idempotent, so several instances
//! running it at once is harmless.

use std::collections::BTreeMap;

use laravel::db::{self, Condition, col};
use laravel::time::{SignedDuration, Timestamp};

use crate::services::settings::Settings;

/// How many rows one DELETE removes.
const BATCH: u64 = 5000;

fn ago(seconds: i64) -> Timestamp {
    laravel::now().timestamp() - SignedDuration::from_secs(seconds)
}

pub async fn prune() -> laravel::Result<BTreeMap<&'static str, u64>> {
    let settings = Settings::load().await?;
    let mut result = BTreeMap::new();

    let token_cutoff = ago(settings.int("prune.token_grace_hours") * 3600);
    for table in ["auth_tokens", "admin_auth_tokens", "admin_mcp_tokens"] {
        let deleted = db::table(table)
            .filter(col("expires_at").lt(token_cutoff))
            .delete()
            .await?;
        result.insert(table, deleted);
    }
    // An invitation nobody took holds an email address and nothing else.
    let unanswered = col("accepted_at").is_null() & col("expires_at").lt(token_cutoff);
    result.insert("team_invitations", in_batches("team_invitations", unanswered).await?);

    let days = settings.int("prune.notifications_days");
    if days > 0 {
        let old = !col("read_at").is_null() & col("created_at").lt(ago(days * 86_400));
        result.insert("notifications", in_batches("notifications", old).await?);
    }

    let days = settings.int("prune.activity_logs_days");
    if days > 0 {
        result.insert(
            "activity_logs",
            in_batches("activity_logs", col("created_at").lt(ago(days * 86_400))).await?,
        );
        result.insert(
            "admin_alerts",
            in_batches("admin_alerts", col("created_at").lt(ago(days * 86_400))).await?,
        );
    }

    let days = settings.int("prune.mail_logs_days");
    if days > 0 {
        result.insert(
            "mail_logs",
            in_batches("mail_logs", col("created_at").lt(ago(days * 86_400))).await?,
        );
    }

    let days = settings.int("prune.payment_events_days");
    if days > 0 {
        result.insert(
            "payment_events",
            in_batches("payment_events", col("created_at").lt(ago(days * 86_400))).await?,
        );
    }

    let days = settings.int("prune.failed_jobs_days");
    if days > 0 {
        let deleted = db::table("failed_jobs")
            .filter(col("failed_at").lt(ago(days * 86_400)))
            .delete()
            .await?;
        result.insert("failed_jobs", deleted);
    }

    // Copies of a job run close together; a week outlasts a stalled queue.
    let old = col("claimed_at").lt(ago(7 * 86_400));
    result.insert("once_runs", in_batches("once_runs", old).await?);

    // A day gives an article being written time to be saved.
    let deleted = crate::services::content::prune_news_images(std::time::Duration::from_secs(86_400)).await?;
    result.insert("news_images", deleted);
    Ok(result)
}

/// Deletes the matching rows oldest id first, a batch per statement: a
/// first prune of a large table would otherwise hold its locks (on SQLite
/// the write lock) until one huge statement ends. Each batch is bounded by
/// the id of its last row, found first (MySQL takes no LIMIT in a DELETE
/// subquery).
async fn in_batches(table: &str, matching: Condition) -> laravel::Result<u64> {
    let mut total = 0;
    loop {
        let bound = db::table(table)
            .filter(matching.clone())
            .order_by("id")
            .offset(BATCH - 1)
            .limit(1)
            .pluck::<i64>("id")
            .await?
            .into_iter()
            .next();
        let mut query = db::table(table).filter(matching.clone());
        if let Some(bound) = bound {
            query = query.filter(col("id").le(bound));
        }
        let deleted = query.delete().await?;
        total += deleted;
        if bound.is_none() || deleted == 0 {
            return Ok(total);
        }
    }
}
