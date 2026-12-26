//! The Reminders app: messages a team schedules once or on repeat, sent
//! in the app and by email to their author or to the whole team.
//!
//! `reminders:send` claims each due reminder by moving its `next_run_at`
//! on (so overlapping runs never send twice), then queues one delivery per
//! recipient (so a retried job never repeats the others).

use laravel::db::{col, values};
use laravel::model::{create, update};
use laravel::queue::{Queueable, job};
use laravel::time::{Timestamp, ToSpan, Unit, ZonedDateTime};
use serde_json::json;

use crate::models::{Reminder, Team, TeamUser, User};
use crate::services::applications::{self, LimitReached, REMINDERS};
use crate::services::notifications::try_notify;
use crate::services::{mail, team};
use crate::support::once;
use crate::support::sql::write_once;

pub const ONCE: &str = "once";
pub const FREQUENCIES: [&str; 4] = [ONCE, "daily", "weekly", "monthly"];

pub const AUDIENCE_ME: &str = "me";
pub const AUDIENCES: [&str; 2] = [AUDIENCE_ME, "team"];

/// Due reminders one run claims; the rest wait for the next minute.
const BATCH: u64 = 200;

/// What a member fills in. `starts_at` is the first occurrence, read in
/// `timezone`.
pub struct ReminderInput {
    pub title: String,
    pub note: Option<String>,
    pub audience: &'static str,
    pub frequency: &'static str,
    pub timezone: String,
    pub starts_at: Timestamp,
}

/// The reminders still scheduled; they count against the limit.
pub async fn active_count(team: &Team) -> laravel::Result<i64> {
    Ok(Reminder::query()
        .filter(Reminder::team_id.eq(team.id) & Reminder::next_run_at.is_not_null())
        .count()
        .await? as i64)
}

pub async fn create(
    team: &Team,
    author: &User,
    input: ReminderInput,
) -> laravel::Result<Result<Reminder, LimitReached>> {
    let limit = active_limit(team).await?;
    let next = next_run(&input, laravel::now().timestamp())?;
    let reminder = laravel::db::transaction(async |_| {
        applications::lock_team(team.id).await?;
        if active_count(team).await? >= limit {
            return Ok(None);
        }
        Ok(Some(
            create!(Reminder {
                team_id: team.id,
                user_id: author.id,
                title: input.title.trim(),
                note: input.note.clone(),
                audience: input.audience,
                frequency: input.frequency,
                timezone: &input.timezone,
                starts_at: input.starts_at,
                next_run_at: next
            })
            .await?,
        ))
    })
    .await?;
    Ok(reminder.ok_or(LimitReached(limit)))
}

/// Saves the changes and schedules the next occurrence from them; one that
/// had stopped counts against the limit again.
pub async fn save(
    team: &Team,
    reminder: &mut Reminder,
    input: ReminderInput,
) -> laravel::Result<Result<(), LimitReached>> {
    let limit = active_limit(team).await?;
    let next = next_run(&input, laravel::now().timestamp())?;
    let id = reminder.id;
    let saved = laravel::db::transaction(async |_| {
        applications::lock_team(team.id).await?;
        let stopped = Reminder::query()
            .filter(Reminder::id.eq(id) & Reminder::next_run_at.is_null())
            .exists()
            .await?;
        if stopped && next.is_some() && active_count(team).await? >= limit {
            return Ok(false);
        }
        update!(Reminder::query().filter(Reminder::id.eq(id)) {
            title: input.title.trim(),
            note: input.note.clone(),
            audience: input.audience,
            frequency: input.frequency,
            timezone: &input.timezone,
            starts_at: input.starts_at,
            next_run_at: next
        })
        .await?;
        Ok(true)
    })
    .await?;
    if !saved {
        return Ok(Err(LimitReached(limit)));
    }
    // Deleted meanwhile: 404, not "saved".
    *reminder = Reminder::find_or_fail(id).await?;
    Ok(Ok(()))
}

/// Stops the member's own reminders in the team (they left it).
pub async fn stop_personal(team_id: u64, user_id: u64) -> laravel::Result<()> {
    update!(Reminder::query().filter(
        Reminder::team_id.eq(team_id) & Reminder::user_id.eq(user_id) & Reminder::audience.eq(AUDIENCE_ME)
    ) {
        next_run_at: None::<Timestamp>,
    })
    .await?;
    Ok(())
}

/// The first occurrence after `after`, or `None` when a one-off reminder
/// is past. Repeats count from `starts_at` in its zone, so a monthly one
/// on the 31st comes back on the 31st after a short month, and occurrences
/// missed while nothing ran are skipped rather than sent in a burst.
pub fn next_run(input: &ReminderInput, after: Timestamp) -> laravel::Result<Option<Timestamp>> {
    next_occurrence(input.starts_at, &input.timezone, input.frequency, after)
}

pub fn next_occurrence(
    starts_at: Timestamp,
    timezone: &str,
    frequency: &str,
    after: Timestamp,
) -> laravel::Result<Option<Timestamp>> {
    if starts_at > after {
        return Ok(Some(starts_at));
    }
    let unit = match frequency {
        "daily" => Unit::Day,
        "weekly" => Unit::Week,
        "monthly" => Unit::Month,
        _ => return Ok(None),
    };
    let start = starts_at.in_tz(timezone)?;
    let elapsed = start.until((unit, &after.in_tz(timezone)?))?;
    let mut steps = match unit {
        Unit::Day => elapsed.get_days() as i64,
        Unit::Week => elapsed.get_weeks() as i64,
        _ => elapsed.get_months() as i64,
    };
    loop {
        let candidate = step(&start, unit, steps)?.timestamp();
        if candidate > after {
            return Ok(Some(candidate));
        }
        steps += 1;
    }
}

fn step(start: &ZonedDateTime, unit: Unit, steps: i64) -> laravel::Result<ZonedDateTime> {
    let span = match unit {
        Unit::Day => steps.days(),
        Unit::Week => steps.weeks(),
        _ => steps.months(),
    };
    Ok(start.checked_add(span)?)
}

/// Claims the due reminders and queues their deliveries. Answers how many
/// reminders went out.
pub async fn send_due() -> laravel::Result<u64> {
    let now = laravel::now().timestamp();
    let due = Reminder::query()
        .filter(Reminder::next_run_at.le(now))
        .order_by(Reminder::next_run_at)
        .limit(BATCH)
        .get()
        .await?;
    let mut sent = 0;
    let mut failed = None;
    for reminder in due {
        let Some(occurrence) = reminder.next_run_at else {
            continue;
        };
        let next =
            next_occurrence(reminder.starts_at, &reminder.timezone, &reminder.frequency, now).unwrap_or_else(|error| {
                tracing::error!(%error, reminder = reminder.id, "reminder schedule");
                None
            });
        // Read before the claim: once claimed, this occurrence is not retried.
        let team = Team::find(reminder.team_id).await?;
        let recipients = match &team {
            // Switched off meanwhile: the occurrence passes unsent.
            Some(team) if applications::is_enabled(team, REMINDERS).await? => Some(recipients(team, &reminder).await?),
            _ => None,
        };
        let claimed = write_once(
            laravel::db::table("reminders")
                .filter(col("id").eq(reminder.id) & col("next_run_at").eq(occurrence))
                .update(values! { next_run_at: next, last_sent_at: now }),
        )
        .await?;
        if claimed == 0 {
            continue;
        }
        let Some(recipients) = recipients else {
            continue;
        };
        for user_id in recipients {
            let delivery = DeliverReminder {
                reminder_id: reminder.id,
                user_id,
                token: once::token(),
            };
            // The others still get theirs.
            if let Err(error) = delivery.dispatch().await {
                tracing::error!(%error, reminder = reminder.id, user = user_id, "queue reminder");
                failed.get_or_insert(error);
            }
        }
        sent += 1;
    }
    failed.map_or(Ok(sent), Err)
}

/// Who a reminder goes to now: its author while still in the team, or
/// every member.
async fn recipients(team: &Team, reminder: &Reminder) -> laravel::Result<Vec<u64>> {
    if reminder.audience == AUDIENCE_ME {
        let Some(author) = reminder.user_id else {
            return Ok(Vec::new());
        };
        return Ok(match team::role_in(team, author).await? {
            Some(_) => vec![author],
            None => Vec::new(),
        });
    }
    TeamUser::query()
        .filter(TeamUser::team_id.eq(team.id))
        .order_by(TeamUser::user_id)
        .pluck(TeamUser::user_id)
        .await
}

/// One recipient's copy of a reminder: in the app and by email.
#[derive(Queueable)]
pub struct DeliverReminder {
    pub reminder_id: u64,
    pub user_id: u64,
    /// Keeps a delivery queued twice from being made twice.
    #[serde(default)]
    pub token: String,
}

#[job(name = "apps.deliver_reminder", tries = 3, backoff = [30.seconds()])]
impl DeliverReminder {
    async fn handle(self) -> laravel::Result<()> {
        once::once(&self.token, async |run| self.deliver(run).await)
            .await
            .map(drop)
    }
}

impl DeliverReminder {
    async fn deliver(&self, run: &once::Run) -> laravel::Result<()> {
        // Deleted since it was claimed: nothing to say.
        let Some(reminder) = Reminder::find(self.reminder_id).await? else {
            return Ok(());
        };
        let (Some(team), Some(user)) = (Team::find(reminder.team_id).await?, User::find(self.user_id).await?) else {
            return Ok(());
        };
        if user.suspended_at.is_some() {
            return Ok(());
        }
        let url = format!("/teams/{}/reminders", team.id);
        let note = reminder.note.clone().unwrap_or_default();
        // Dying after this queues the mail again, under the same key.
        let mail_key = if self.token.is_empty() {
            once::token()
        } else {
            format!("mail:{}", self.token)
        };
        mail::send_once(
            mail_key,
            "apps.reminder",
            &user.locale,
            &user.email,
            &[
                ("team", team.name.clone()),
                ("title", reminder.title.clone()),
                ("note", note),
                ("link", crate::support::links::mailed(&url)),
            ],
        )
        .await?;
        // Together, so a retry never notifies twice.
        laravel::db::transaction(async |_| {
            try_notify(
                &user,
                "apps.reminder",
                &[("title", reminder.title.clone()), ("team", team.name.clone())],
                Some(json!({ "url": url })),
            )
            .await?;
            run.seal().await
        })
        .await
    }
}

async fn active_limit(team: &Team) -> laravel::Result<i64> {
    let app = applications::spec(REMINDERS).expect("reminders is registered");
    applications::limit(team, app).await
}
