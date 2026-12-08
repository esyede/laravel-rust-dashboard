mod admin_create;
mod backups;
mod billing_run;
mod news_notify;

use laravel::config::Config;
use laravel::schedule::{self, Schedule};

use crate::config::site::Site;

#[schedule::tasks]
fn schedule(schedule: &mut Schedule, config: &Config) {
    // Each article is leased, so overlapping runs never notify twice.
    schedule.command("news:notify").every_minute().without_overlapping();
    // Renewal invoices, reminders and expiries; each claims its rows.
    schedule
        .command("billing:run")
        .every_five_minutes()
        .without_overlapping();
    let backup_at = &config.section::<Site>().backup_schedule;
    schedule.command("app:backup").cron(backup_at).without_overlapping();
}
