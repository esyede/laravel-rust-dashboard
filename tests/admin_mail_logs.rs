use app::models::{Admin, MailLog, User};
use app::services::{mail, mail_suppressions};
use laravel::mail::Message;
use laravel::model::create;
use laravel::testing::prelude::*;

async fn root() -> laravel::Result<Admin> {
    create!(Admin {
        name: "Root",
        email: "root@example.com",
        locale: "en",
        totp_confirmed_at: laravel::now()
    })
    .await
}

#[laravel::test]
async fn each_mail_is_logged_when_it_is_queued(_app: Application) -> laravel::Result<()> {
    let fake = laravel::mail::fake();
    mail_suppressions::add("gone@example.com", "550 5.1.1 User unknown").await?;
    mail::send("account.deleted", "en", "Taylor@Example.com", &[]).await?;
    mail::send("account.deleted", "en", "gone@example.com", &[]).await?;

    let rows = MailLog::query().order_by(MailLog::id).get().await?;
    let seen: Vec<(&str, &str)> = rows
        .iter()
        .map(|row| (row.recipient.as_str(), row.status.as_str()))
        .collect();
    assert_eq!(
        seen,
        [("taylor@example.com", "queued"), ("gone@example.com", "suppressed")]
    );
    assert_eq!(rows[0].template, "account.deleted");
    assert!(!rows[0].subject.is_empty());
    fake.assert_queued_times::<Message>(1);
    Ok(())
}

#[laravel::test]
async fn admins_search_the_mail_log(app: Application) -> laravel::Result<()> {
    let admin = root().await?;
    let user = create!(User {
        name: "Taylor",
        email: "taylor@example.com",
        locale: "en",
        terms_accepted_at: laravel::now()
    })
    .await?;
    for (recipient, template, status) in [
        ("taylor@example.com", "auth.magic_link", "sent"),
        ("jess@example.com", "invite.member", "refused"),
    ] {
        create!(MailLog {
            template: template,
            recipient: recipient,
            subject: format!("About {template}"),
            status: status,
            attempts: 1,
            error: (status == "refused").then_some("550 5.1.1 User unknown")
        })
        .await?;
    }

    app.get("/admin/mail-logs")
        .acting_as(&admin)
        .await
        .assert_ok()
        .assert_see("taylor@example.com")
        .assert_see("550 5.1.1 User unknown")
        .assert_see(r#"data-mail-status="refused""#);
    app.get("/admin/mail-logs?q=taylor")
        .acting_as(&admin)
        .await
        .assert_see("auth.magic_link")
        .assert_dont_see("jess@example.com");
    app.get("/admin/mail-logs?status=refused")
        .acting_as(&admin)
        .await
        .assert_see("jess@example.com")
        .assert_dont_see("auth.magic_link");
    app.get(format!("/admin/users/{}", user.id))
        .acting_as(&admin)
        .await
        .assert_see("/admin/mail-logs?q=taylor%40example.com");
    app.get("/admin/mail-logs").await.assert_redirect();
    Ok(())
}
