//! A row per mail the app sends: written when the mail is queued, moved on
//! by the app's mailers (`dev`, `smtp`) as each delivery attempt ends.
//! Logging never stops a mail: its own errors are only logged.

use laravel::mail::{Email, TransportOption};
use laravel::model::{create, update};
use serde::{Deserialize, Serialize};

use crate::models::MailLog;
use crate::support::sql::write_once;

pub mod status {
    /// Waiting for the queue worker.
    pub const QUEUED: &str = "queued";
    pub const SENT: &str = "sent";
    /// The last attempt failed; the queue may try again.
    pub const FAILED: &str = "failed";
    /// Not sent: the address is on the suppression list.
    pub const SUPPRESSED: &str = "suppressed";
    /// The mail server refused the address for good.
    pub const REFUSED: &str = "refused";

    pub const ALL: [&str; 5] = [QUEUED, SENT, FAILED, SUPPRESSED, REFUSED];
}

/// How much of a mail server's answer is kept.
const ERROR_MAX: usize = 500;

/// Carries a mail's log row to the mailer that delivers it.
#[derive(Serialize, Deserialize)]
pub struct Logged {
    pub id: u64,
}

impl TransportOption for Logged {
    const NAME: &'static str = "app.mail_log";
}

/// What one delivery attempt came to.
pub enum Outcome<'a> {
    Sent,
    Suppressed,
    Refused(&'a str),
    Failed(&'a str),
}

/// Starts a mail's row; `None` when it could not be written.
pub async fn open(template: &str, recipient: &str, subject: &str, status: &str) -> Option<Logged> {
    let row = write_once(create!(MailLog {
        template: template,
        recipient: recipient.to_lowercase(),
        subject: clip(subject, 255),
        status: status
    }))
    .await;
    match row {
        Ok(row) => Some(Logged { id: row.id }),
        Err(error) => {
            tracing::error!(%error, template, "mail log");
            None
        }
    }
}

/// Marks a mail failed that never reached a mailer (the queue refused it).
/// Only a row still queued: a job run in place has recorded its own end.
pub async fn fail(log: Option<&Logged>, error: &str) {
    let Some(Logged { id }) = log else {
        return;
    };
    let written = update!(MailLog::query().filter(MailLog::id.eq(*id) & MailLog::status.eq(status::QUEUED)) {
        status: status::FAILED,
        error: clip(error, ERROR_MAX)
    })
    .await;
    if let Err(error) = written {
        tracing::error!(%error, "mail log");
    }
}

/// Records how a delivery attempt of a logged mail ended.
pub async fn record(email: &Email, outcome: Outcome<'_>) {
    let Ok(Some(Logged { id })) = email.option::<Logged>() else {
        return;
    };
    let now = laravel::now();
    let query = MailLog::query().filter(MailLog::id.eq(id));
    let written = match outcome {
        Outcome::Sent => {
            update!(query {
                status: status::SENT,
                error: None::<String>,
                sent_at: now
            })
            .await
        }
        Outcome::Suppressed => {
            update!(query {
                status: status::SUPPRESSED
            })
            .await
        }
        Outcome::Refused(reason) => {
            update!(query {
                status: status::REFUSED,
                error: clip(reason, ERROR_MAX)
            })
            .await
        }
        Outcome::Failed(error) => {
            update!(query {
                status: status::FAILED,
                error: clip(error, ERROR_MAX)
            })
            .await
        }
    };
    let counted = write_once(
        MailLog::query()
            .filter(MailLog::id.eq(id))
            .increment(MailLog::attempts, 1),
    )
    .await;
    if let Err(error) = written.and(counted.map(|_| 0)) {
        tracing::error!(%error, id, "mail log");
    }
}

/// Written before the content goes to the mail server: what the row says if
/// the process dies before the answer is recorded.
pub async fn handing_over(email: &Email, note: &str) {
    let Ok(Some(Logged { id })) = email.option::<Logged>() else {
        return;
    };
    let written = update!(MailLog::query().filter(MailLog::id.eq(id)) {
        status: status::FAILED,
        error: clip(note, ERROR_MAX)
    })
    .await;
    if let Err(error) = written {
        tracing::error!(%error, id, "mail log");
    }
}

/// Drops the row of a mail not sent because a copy of it was. A copy that
/// shares its row with the one sent finds it moved on, and leaves it.
pub async fn drop_copy(email: &Email) {
    let Ok(Some(Logged { id })) = email.option::<Logged>() else {
        return;
    };
    let copy = MailLog::query().filter(MailLog::id.eq(id) & MailLog::status.eq(status::QUEUED));
    if let Err(error) = copy.delete().await {
        tracing::error!(%error, id, "mail log");
    }
}

fn clip(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}
