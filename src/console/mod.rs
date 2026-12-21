mod admin_alerts;
mod admin_create;
mod apps;
mod backups;
mod billing_run;
mod mail_preview;
mod news_notify;
mod prune;
mod rotate_key;

use laravel::config::Config;
use laravel::schedule::{self, Schedule};

use crate::config::site::Site;

#[schedule::tasks]
fn schedule(schedule: &mut Schedule, config: &Config) {
    // Each article is leased, so overlapping runs never notify twice.
    schedule
        .command("news:notify")
        .every_minute()
        .without_overlapping()
        .on_one_runner();
    // Each reminder is claimed by moving its next run, so runs never send twice.
    schedule
        .command("reminders:send")
        .every_minute()
        .without_overlapping()
        .on_one_runner();
    // Each task is claimed once through due_notified_at.
    schedule
        .command("tasks:notify-due")
        .every_five_minutes()
        .without_overlapping()
        .on_one_runner();
    // Renewal invoices, reminders and expiries; each claims its rows.
    schedule
        .command("billing:run")
        .every_five_minutes()
        .without_overlapping()
        .on_one_runner();
    // Each kind waits out its cooldown; one runner keeps the mail single.
    schedule
        .command("admin:alerts")
        .every_five_minutes()
        .without_overlapping()
        .on_one_runner();
    let site = config.section::<Site>();
    schedule
        .command("app:prune")
        .cron(&site.prune_schedule)
        .without_overlapping()
        .on_one_runner();
    schedule
        .command("app:backup")
        .cron(&site.backup_schedule)
        .without_overlapping()
        .on_one_runner();
}
