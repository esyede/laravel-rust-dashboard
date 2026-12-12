use app::models::{Admin, FailedJob, PaymentEvent};
use app::services::{admin_alerts, settings};
use laravel::db::{self, values};
use laravel::mail::{self, Message};
use laravel::model::create;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;

async fn admin(email: &str, suspended: bool) -> laravel::Result<Admin> {
    let admin = create!(Admin {
        name: "Root",
        email: email,
        locale: "en",
        totp_confirmed_at: laravel::now()
    })
    .await?;
    if suspended {
        db::table("admins")
            .filter(db::col("id").eq(admin.id))
            .update(values! { suspended_at: laravel::now() })
            .await?;
    }
    Ok(admin)
}

async fn fail(job_id: &str) -> laravel::Result<()> {
    create!(FailedJob {
        job_id: job_id,
        connection: "database",
        queue: "default",
        payload: r#"{"job":"app.send_mail"}"#,
        error: "SMTP refused",
        failed_at: laravel::now()
    })
    .await?;
    Ok(())
}

async fn refused(outcome: &str) -> laravel::Result<()> {
    create!(PaymentEvent {
        gateway: "tripay",
        source: "callback",
        outcome: outcome,
        created_at: laravel::now()
    })
    .await?;
    Ok(())
}

#[laravel::test]
async fn admins_hear_about_failures_once_per_cooldown(app: Application) -> laravel::Result<()> {
    let root = admin("root@example.com", false).await?;
    admin("gone@example.com", true).await?;
    let mail = mail::fake();
    fail("0199f3c2-5b8d-7f3e-9a16-2d4b8e0c7f01").await?;
    fail("0199f3c2-5b8d-7f3e-9a16-2d4b8e0c7f02").await?;
    refused("signature").await?;
    refused("paid").await?;

    let raised = admin_alerts::check().await?;
    assert_eq!(raised, [admin_alerts::kind::FAILED_JOBS, admin_alerts::kind::PAYMENTS]);
    mail.assert_sent_times::<Message>(2);
    mail.assert_sent_where::<Message>(|sent| {
        sent.has_to("root@example.com") && sent.subject().contains("2 background job(s)")
    });
    mail.assert_sent_where::<Message>(|sent| sent.html().is_some_and(|html| html.contains("/admin/billing/invoices")));
    app.get("/admin/dashboard")
        .acting_as(&root)
        .await
        .assert_see(r#"data-admin-alert="failed_jobs""#)
        .assert_see("2 jobs failed for good.")
        .assert_see(r#"data-admin-alert="payments_refused""#);

    // Inside the cooldown more failures wait; after it they come counted.
    fail("0199f3c2-5b8d-7f3e-9a16-2d4b8e0c7f03").await?;
    assert!(admin_alerts::check().await?.is_empty());
    mail.assert_sent_times::<Message>(2);
    app.travel(61.minutes());
    assert_eq!(admin_alerts::check().await?, [admin_alerts::kind::FAILED_JOBS]);
    mail.assert_sent_where::<Message>(|sent| sent.subject().contains("1 background job(s)"));

    app.travel(2.days());
    app.get("/admin/dashboard")
        .acting_as(&root)
        .await
        .assert_dont_see("data-admin-alert=");
    Ok(())
}

fn app_with_database_queue() -> Application {
    app::testing::configure()
        .with_env("QUEUE_CONNECTION", "database")
        .create()
}

#[laravel::test(app = app_with_database_queue)]
async fn a_queue_nobody_works_is_reported(app: Application) -> laravel::Result<()> {
    admin("root@example.com", false).await?;
    let mail = mail::fake();
    let now = laravel::now().timestamp();
    db::table("jobs")
        .insert(values! { queue: "default", payload: "{}", attempts: 0, available_at: now, created_at: now })
        .await?;
    assert!(admin_alerts::check().await?.is_empty(), "a fresh job is fine");

    app.travel(20.minutes());
    assert_eq!(admin_alerts::check().await?, [admin_alerts::kind::QUEUE_STUCK]);
    mail.assert_sent_where::<Message>(|sent| sent.subject().contains("not moving"));
    Ok(())
}

#[laravel::test]
async fn alerts_stay_quiet_when_switched_off(_app: Application) -> laravel::Result<()> {
    admin("root@example.com", false).await?;
    settings::update(&[("features.alerts".into(), "false".into())])
        .await?
        .expect("valid");
    let mail = mail::fake();
    fail("0199f3c2-5b8d-7f3e-9a16-2d4b8e0c7f09").await?;
    assert!(admin_alerts::check().await?.is_empty());
    mail.assert_nothing_sent();
    Ok(())
}
