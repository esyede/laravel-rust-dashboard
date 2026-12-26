//! Tells the admins when background work goes wrong: jobs failing for
//! good, a queue nobody works, payments billing had to refuse. Each kind
//! waits out a cooldown, so a storm is one mail, and the next mail counts
//! everything since the last one.

use laravel::model::{create, update};
use laravel::queue::{Queueable, job};
use laravel::time::{SignedDuration, Timestamp};

use crate::models::{Admin, AdminAlert, FailedJob, PaymentEvent, QueueHeartbeat};
use crate::services::settings::Settings;
use crate::services::{billing, failed_jobs, mail, mail_suppressions};
use crate::support::sql::write_once;

pub mod kind {
    pub const FAILED_JOBS: &str = "failed_jobs";
    pub const QUEUE_STUCK: &str = "queue_stuck";
    pub const BACKUP: &str = "backup_unhealthy";
    pub const PAYMENTS: &str = "payments_refused";
}

const KINDS: [&str; 4] = [kind::FAILED_JOBS, kind::QUEUE_STUCK, kind::PAYMENTS, kind::BACKUP];

/// How long an alert shows on the dashboard.
pub const SHOWN_HOURS: i64 = 24;

/// Raises what is wrong now, and answers the kinds sent.
pub async fn check() -> laravel::Result<Vec<&'static str>> {
    let settings = Settings::load().await?;
    if !settings.feature("alerts") {
        return Ok(Vec::new());
    }
    let now = laravel::now().timestamp();
    let cooldown = SignedDuration::from_mins(settings.int("alerts.cooldown_minutes"));
    let mut raised = Vec::new();
    for kind in KINDS {
        let last = AdminAlert::query()
            .filter(AdminAlert::kind.eq(kind))
            .order_by(AdminAlert::id.desc())
            .first()
            .await?
            .and_then(|alert| alert.created_at);
        if last.is_some_and(|at| at > now - cooldown) {
            continue;
        }
        let since = last.unwrap_or(now - cooldown);
        // One kind failing to measure (a queue driver down) must not
        // silence the others.
        match measure(kind, since, now, &settings).await {
            Ok(0) => {}
            Ok(count) => {
                raise(kind, count, now).await;
                if kind == kind::QUEUE_STUCK {
                    resend_heartbeat().await;
                }
                raised.push(kind);
            }
            Err(error) => tracing::error!(%error, kind, "admin alert check"),
        }
    }
    Ok(raised)
}

/// Sends the stuck queue's test job again: the first may be lost (a queue
/// flushed, the job deleted), which would otherwise read as stuck forever.
/// The wait still counts from the first.
async fn resend_heartbeat() {
    let Some((connection, queue)) = failed_jobs::default_queue() else {
        return;
    };
    let beat = QueueHeartbeat::query()
        .filter(QueueHeartbeat::connection.eq(&connection) & QueueHeartbeat::queue.eq(&queue))
        .first()
        .await;
    if let Ok(Some(beat)) = beat
        && let Err(error) = (Heartbeat { id: beat.id }).dispatch().await
    {
        tracing::error!(%error, "queue heartbeat resend");
    }
}

async fn measure(kind: &str, since: Timestamp, now: Timestamp, settings: &Settings) -> laravel::Result<u64> {
    match kind {
        kind::FAILED_JOBS => FailedJob::query().filter(FailedJob::failed_at.gt(since)).count().await,
        kind::QUEUE_STUCK => queue_stuck(now, settings).await,
        kind::BACKUP if !settings.feature("backup") => Ok(0),
        kind::BACKUP => match crate::services::backup::health_issue().await {
            Ok(None) => Ok(0),
            Ok(Some(issue)) => {
                tracing::warn!(issue, "backup unhealthy");
                Ok(1)
            }
            Err(error) => {
                tracing::error!(%error, "backup health check failed");
                Ok(1)
            }
        },
        _ => {
            let refused = [billing::outcome::AMOUNT, billing::outcome::SIGNATURE];
            PaymentEvent::query()
                .filter(PaymentEvent::created_at.gt(since) & PaymentEvent::outcome.is_in(refused))
                .count()
                .await
        }
    }
}

/// How many minutes the queue's test job has waited, once that is longer
/// than allowed. Sends a fresh one when the last has run: a test job tells
/// whether a worker takes jobs whatever the driver, where only some can
/// count their jobs or date the oldest.
async fn queue_stuck(now: Timestamp, settings: &Settings) -> laravel::Result<u64> {
    let Some((connection, queue)) = failed_jobs::default_queue() else {
        return Ok(0);
    };
    let beat = QueueHeartbeat::query()
        .filter(QueueHeartbeat::connection.eq(&connection) & QueueHeartbeat::queue.eq(&queue))
        .first()
        .await?;
    match beat {
        Some(beat) if beat.seen_at.is_none() => {
            let waited = (now - beat.sent_at).as_mins().max(0) as u64;
            let allowed = settings.int("alerts.queue_stuck_minutes") as u64;
            Ok(if waited >= allowed { waited } else { 0 })
        }
        Some(beat) => {
            update!(QueueHeartbeat::query().filter(QueueHeartbeat::id.eq(beat.id)) {
                sent_at: now,
                seen_at: None
            })
            .await?;
            Heartbeat { id: beat.id }.dispatch().await?;
            Ok(0)
        }
        None => {
            let beat = create!(QueueHeartbeat {
                connection: &connection,
                queue: &queue,
                sent_at: now
            })
            .await?;
            Heartbeat { id: beat.id }.dispatch().await?;
            Ok(0)
        }
    }
}

/// The queue's test job: running it is the proof a worker takes jobs.
#[derive(Queueable)]
pub struct Heartbeat {
    pub id: u64,
}

#[job(name = "app.queue_heartbeat")]
impl Heartbeat {
    async fn handle(self) -> laravel::Result<()> {
        update!(QueueHeartbeat::query().filter(QueueHeartbeat::id.eq(self.id)) {
            seen_at: laravel::now()
        })
        .await?;
        Ok(())
    }
}

/// Mails every active admin at once (through the queue, an alert about the
/// queue would never leave), then records the alert. It is dated `now`,
/// the end of what was counted, so the next count starts right after.
async fn raise(kind: &str, count: u64, now: Timestamp) {
    let link = crate::support::links::mailed(link(kind));
    let admins = Admin::query().filter(Admin::suspended_at.is_null()).get().await;
    for admin in admins.unwrap_or_else(|error| {
        tracing::error!(%error, kind, "admin alert recipients");
        Vec::new()
    }) {
        if !(admin.is_platform_operator() || (kind == kind::BACKUP && admin.access_role == "backup")) {
            continue;
        }
        if mail_suppressions::suppressed(&admin.email).await.unwrap_or(false) {
            continue;
        }
        let data = [("count", count.to_string()), ("link", link.clone())];
        if let Err(error) = mail::send_now(&format!("admin.alert_{kind}"), &admin.locale, &admin.email, &data).await {
            tracing::error!(%error, kind, "admin alert mail");
        }
    }
    let recorded = write_once(create!(AdminAlert {
        kind: kind,
        count: count,
        created_at: now
    }))
    .await;
    if let Err(error) = recorded {
        tracing::error!(%error, kind, "admin alert record");
    }
}

/// Where an admin goes to see the trouble.
pub fn link(kind: &str) -> &'static str {
    match kind {
        kind::PAYMENTS => "/admin/billing/invoices",
        kind::BACKUP => "/admin/backups",
        _ => "/admin/failed-jobs",
    }
}

/// The latest alert of each kind from the last day, for the dashboard.
pub async fn recent() -> laravel::Result<Vec<AdminAlert>> {
    let since = laravel::now().timestamp() - SignedDuration::from_hours(SHOWN_HOURS);
    let mut alerts = AdminAlert::query()
        .filter(AdminAlert::created_at.gt(since))
        .order_by(AdminAlert::id.desc())
        .get()
        .await?;
    let mut seen = Vec::new();
    alerts.retain(|alert| {
        let first = !seen.contains(&alert.kind);
        seen.push(alert.kind.clone());
        first
    });
    Ok(alerts)
}
