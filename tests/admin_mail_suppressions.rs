use app::models::{Admin, MailSuppression};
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
async fn suppressed_addresses_are_listed_searched_and_removed(app: Application) -> laravel::Result<()> {
    let admin = root().await?;
    for (email, reason) in [
        ("gone@example.com", "550 no such user"),
        ("full@example.com", "552 mailbox full"),
    ] {
        create!(MailSuppression {
            email: email,
            reason: reason
        })
        .await?;
    }

    app.get("/admin/mail-suppressions")
        .acting_as(&admin)
        .await
        .assert_ok()
        .assert_see("gone@example.com")
        .assert_see("full@example.com")
        .assert_see("1–2 of 2 results");
    app.get("/admin/mail-suppressions?q=no+such")
        .acting_as(&admin)
        .await
        .assert_see("gone@example.com")
        .assert_dont_see("full@example.com");
    app.get("/admin/mail-suppressions?q=MAILBOX+Full")
        .acting_as(&admin)
        .await
        .assert_see("full@example.com")
        .assert_dont_see("gone@example.com");

    let gone = MailSuppression::first_where(MailSuppression::email.eq("gone@example.com"))
        .await?
        .unwrap();
    app.delete(format!("/admin/mail-suppressions/{}", gone.id))
        .acting_as(&admin)
        .header("HX-Request", "true")
        .await
        .assert_ok()
        .assert_header("HX-Location", "/admin/mail-suppressions");
    app.assert_database_missing("mail_suppressions", json!({ "email": "gone@example.com" }))
        .await;
    app.assert_database_has(
        "activity_logs",
        json!({ "action": "admin.mail_suppression_removed", "actor_id": admin.id }),
    )
    .await;
    app.delete(format!("/admin/mail-suppressions/{}", gone.id))
        .acting_as(&admin)
        .await
        .assert_not_found();
    Ok(())
}
