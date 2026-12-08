mod admin_create;
mod billing_run;
mod news_notify;

use laravel::schedule::{self, Schedule};

#[schedule::tasks]
fn schedule(schedule: &mut Schedule) {
    // Each article is leased, so overlapping runs never notify twice.
    schedule.command("news:notify").every_minute().without_overlapping();
    // Renewal invoices, reminders and expiries; each claims its rows.
    schedule
        .command("billing:run")
        .every_five_minutes()
        .without_overlapping();
}
