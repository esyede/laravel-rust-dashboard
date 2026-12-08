use app::models::{AuthToken, User};
use app::services::auth;
use laravel::mail::{self, Message};
use laravel::model::create;
use laravel::testing::prelude::*;

async fn member(email: &str) -> laravel::Result<User> {
    create!(User {
        name: "Taylor",
        email: email,
        locale: "en",
        terms_accepted_at: laravel::now()
    })
    .await
}

async fn signed_in(app: &Application, email: &str) -> laravel::Result<laravel::testing::TestResponse> {
    let link = auth::request_magic_link(email).await?;
    Ok(app.post(format!("/login/magic/{link}")).await)
}

#[laravel::test]
async fn the_new_address_gets_a_confirmation_link(app: Application) -> laravel::Result<()> {
    let user = member("old@example.com").await?;
    let mail = mail::fake();

    app.post("/settings/email")
        .acting_as(&user)
        .form([("email", "New@Example.com")])
        .await
        .assert_session_has("flash.success", "auth.email_change.sent");

    mail.assert_queued_where::<Message>(|m| m.has_to("new@example.com"));
    app.assert_database_has(
        "auth_tokens",
        json!({ "user_id": user.id, "email": "new@example.com", "purpose": "email_change" }),
    )
    .await;
    assert_eq!(User::find_or_fail(user.id).await?.email, "old@example.com");
    Ok(())
}

#[laravel::test]
async fn opening_the_link_in_the_same_browser_changes_the_email(app: Application) -> laravel::Result<()> {
    let user = member("old@example.com").await?;
    let login = signed_in(&app, "old@example.com").await?;
    let raw = auth::request_email_change(&user, "new@example.com").await?;
    let mail = mail::fake();

    app.get(format!("/login/magic/{raw}"))
        .with_cookies_from(&login)
        .await
        .assert_ok()
        .assert_see("Confirm your new email");
    app.post(format!("/login/magic/{raw}"))
        .with_cookies_from(&login)
        .await
        .assert_redirect_to("/settings/profile")
        .assert_session_has("flash.success", "auth.email_change.changed");

    assert_eq!(User::find_or_fail(user.id).await?.email, "new@example.com");
    mail.assert_queued_where::<Message>(|m| m.has_to("old@example.com"));
    app.assert_database_has(
        "notifications",
        json!({ "user_id": user.id, "type": "security.email_changed" }),
    )
    .await;
    Ok(())
}

#[laravel::test]
async fn another_browser_cannot_use_the_link(app: Application) -> laravel::Result<()> {
    let user = member("old@example.com").await?;
    let raw = auth::request_email_change(&user, "new@example.com").await?;

    app.post(format!("/login/magic/{raw}"))
        .await
        .assert_redirect_to("/login")
        .assert_session_has("flash.error", "auth.email_change.wrong_browser");

    assert_eq!(User::find_or_fail(user.id).await?.email, "old@example.com");
    assert!(
        AuthToken::first_where(AuthToken::purpose.eq("email_change"))
            .await?
            .unwrap()
            .used_at
            .is_none()
    );
    Ok(())
}

#[laravel::test]
async fn a_taken_address_is_refused(app: Application) -> laravel::Result<()> {
    let user = member("old@example.com").await?;
    member("taken@example.com").await?;

    app.post("/settings/email")
        .acting_as(&user)
        .form([("email", "taken@example.com")])
        .await
        .assert_session_has("flash.error", "auth.email_change.taken");
    app.assert_database_empty("auth_tokens").await;
    Ok(())
}

#[laravel::test]
async fn confirming_signs_out_other_devices(app: Application) -> laravel::Result<()> {
    let user = member("old@example.com").await?;
    let login = signed_in(&app, "old@example.com").await?;
    let other = signed_in(&app, "old@example.com").await?;
    let raw = auth::request_email_change(&user, "new@example.com").await?;

    app.post(format!("/login/magic/{raw}"))
        .with_cookies_from(&login)
        .await
        .assert_session_has("flash.success", "auth.email_change.changed");
    app.get("/settings/profile")
        .with_cookies_from(&other)
        .await
        .assert_redirect_to("/login");
    Ok(())
}

#[laravel::test]
async fn requests_share_the_login_link_limits(app: Application) -> laravel::Result<()> {
    let user = member("old@example.com").await?;
    let _mail = mail::fake();
    for _ in 0..5 {
        app.post("/settings/email")
            .acting_as(&user)
            .form([("email", "new@example.com")])
            .await
            .assert_redirect();
    }
    app.post("/settings/email")
        .acting_as(&user)
        .form([("email", "new@example.com")])
        .await
        .assert_status(429);
    Ok(())
}
