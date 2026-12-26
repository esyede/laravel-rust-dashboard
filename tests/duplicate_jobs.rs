//! The queue can hold one job twice (see `support::once`): its work is
//! still done once.

use std::sync::atomic::{AtomicUsize, Ordering};

use app::models::{MailLog, User};
use app::services::mail_log;
use app::services::reminders::DeliverReminder;
use app::support::once::{Run, once};
use laravel::db;
use laravel::mail::{self, Message};
use laravel::model::create;
use laravel::testing::prelude::*;

fn queued_app() -> Application {
    app::testing::configure()
        .with_env("QUEUE_CONNECTION", "database")
        .create()
}

/// What a repeated insert leaves: every waiting job twice.
async fn double_the_jobs() -> laravel::Result<()> {
    db::query!(
        "INSERT INTO jobs (queue, payload, attempts, available_at, created_at) \
         SELECT queue, payload, attempts, available_at, created_at FROM jobs"
    )
    .statement()
    .await?;
    assert_eq!(db::table("jobs").count().await?, 2);
    Ok(())
}

#[laravel::test(app = queued_app)]
async fn a_mail_queued_twice_is_sent_once(app: Application) -> laravel::Result<()> {
    // Suppressed, so no mail server is needed: the log counts each delivery.
    app::services::mail_suppressions::add("taylor@example.com", "gone").await?;
    let log = mail_log::open("mail.test", "taylor@example.com", "Hello", mail_log::status::QUEUED)
        .await
        .expect("logged");
    let id = log.id;
    mail::mailer("smtp")
        .to("taylor@example.com")
        .queue(Message::new().subject("Hello").html("<p>Hi</p>").with(log))
        .await?;
    double_the_jobs().await?;

    app.command("queue:work --stop-when-empty").await.assert_successful();
    app.assert_database_empty("jobs").await;
    app.assert_database_empty("failed_jobs").await;
    assert_eq!(MailLog::find(id).await?.expect("row").attempts, 1);
    Ok(())
}

#[laravel::test(app = queued_app)]
async fn a_reminder_queued_twice_is_delivered_once(app: Application) -> laravel::Result<()> {
    let mut user = create!(User {
        name: "Taylor",
        email: "taylor@example.com",
        locale: "en"
    })
    .await?;
    let team = app::services::team::create_team(&mut user, "Acme")
        .await?
        .expect("team");
    let reminder = create!(app::models::Reminder {
        team_id: team.id,
        user_id: user.id,
        title: "Standup",
        audience: "me",
        frequency: "once",
        timezone: "UTC",
        starts_at: laravel::now()
    })
    .await?;
    DeliverReminder {
        reminder_id: reminder.id,
        user_id: user.id,
        token: app::support::once::token(),
    }
    .dispatch()
    .await?;
    double_the_jobs().await?;

    app.command("queue:work --stop-when-empty").await.assert_successful();
    app.assert_database_empty("failed_jobs").await;
    app.assert_database_count("notifications", 1).await;
    app.assert_database_count("mail_logs", 1).await;
    Ok(())
}

#[laravel::test]
async fn failed_work_runs_again_and_finished_work_does_not(_app: Application) -> laravel::Result<()> {
    let runs = AtomicUsize::new(0);
    let work = async |_: &Run| {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        match runs.fetch_add(1, Ordering::SeqCst) {
            0 => Err(laravel::Error::msg("first try fails")),
            _ => Ok(()),
        }
    };
    assert!(once("job", work).await.is_err());
    let (first, second) = tokio::join!(once("job", work), once("job", work));
    assert_eq!([first?, second?].iter().flatten().count(), 1);
    assert_eq!(runs.load(Ordering::SeqCst), 2);
    Ok(())
}

#[laravel::test]
async fn work_whose_worker_died_runs_again_unless_sealed(app: Application) -> laravel::Result<()> {
    // Dropped midway, as a killed worker leaves it.
    let dies = async |token: &str, seal: bool| {
        let work = once(token, async |run: &Run| {
            if seal {
                run.seal().await?;
            }
            std::future::pending::<laravel::Result<()>>().await
        });
        assert!(
            tokio::time::timeout(std::time::Duration::from_secs(2), work)
                .await
                .is_err()
        );
    };
    dies("open", false).await;
    dies("sealed", true).await;
    app.travel(2.minutes());
    assert!(once("open", async |_: &Run| Ok(())).await?.is_some());
    assert!(once("sealed", async |_: &Run| Ok(())).await?.is_none());
    Ok(())
}
