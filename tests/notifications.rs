use app::models::{Notification, User};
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

async fn notification(user: &User, title: &str, url: Option<&str>) -> laravel::Result<Notification> {
    let data = url.map(|url| json!({ "url": url }));
    create!(Notification {
        user_id: user.id,
        kind: "member.joined",
        title: title,
        body: "",
        data: data
    })
    .await
}

#[laravel::test]
async fn the_inbox_shows_only_my_notifications_and_the_bell_counts_them(app: Application) -> laravel::Result<()> {
    let me = member("me@example.com").await?;
    let other = member("other@example.com").await?;
    notification(&me, "Mine", None).await?;
    notification(&other, "Theirs", None).await?;

    app.get("/notifications")
        .acting_as(&me)
        .await
        .assert_ok()
        .assert_see("Mine")
        .assert_dont_see("Theirs")
        .assert_see("data-unread=\"1\"");
    // A click in the bell marks it read on the way to its page.
    let mine = Notification::first_where(Notification::user_id.eq(me.id))
        .await?
        .expect("mine");
    app.get("/settings/profile")
        .acting_as(&me)
        .await
        .assert_see(&format!(r#"hx-post="/notifications/{}/read""#, mine.id));
    Ok(())
}

#[laravel::test]
async fn reading_one_follows_its_local_link(app: Application) -> laravel::Result<()> {
    let me = member("me@example.com").await?;
    let local = notification(&me, "Local", Some("/teams/7/dashboard")).await?;
    let external = notification(&me, "External", Some("https://evil.example/")).await?;

    app.post(format!("/notifications/{}/read", local.id))
        .acting_as(&me)
        .await
        .assert_redirect_to("/teams/7/dashboard");
    app.post(format!("/notifications/{}/read", external.id))
        .acting_as(&me)
        .await
        .assert_redirect_to("/notifications");
    let sneaky = notification(&me, "Sneaky", Some("/\\evil.example/")).await?;
    app.post(format!("/notifications/{}/read", sneaky.id))
        .acting_as(&me)
        .await
        .assert_redirect_to("/notifications");

    assert!(Notification::find_or_fail(local.id).await?.read_at.is_some());
    Ok(())
}

#[laravel::test]
async fn others_notifications_cannot_be_read(app: Application) -> laravel::Result<()> {
    let me = member("me@example.com").await?;
    let other = member("other@example.com").await?;
    let theirs = notification(&other, "Theirs", None).await?;

    app.post(format!("/notifications/{}/read", theirs.id))
        .acting_as(&me)
        .await
        .assert_status(404);
    Ok(())
}

#[laravel::test]
async fn everything_can_be_marked_read(app: Application) -> laravel::Result<()> {
    let me = member("me@example.com").await?;
    notification(&me, "One", None).await?;
    notification(&me, "Two", None).await?;

    app.post("/notifications/read-all")
        .acting_as(&me)
        .await
        .assert_redirect_to("/notifications");

    app.assert_database_missing("notifications", json!({ "user_id": me.id, "read_at": null }))
        .await;
    app.get("/notifications?state=unread")
        .acting_as(&me)
        .await
        .assert_ok()
        .assert_see("No notifications yet.");
    Ok(())
}

#[laravel::test]
async fn the_inbox_filters_by_type_state_and_day(app: Application) -> laravel::Result<()> {
    let me = member("me@example.com").await?;
    notification(&me, "Someone joined", None).await?;
    create!(Notification {
        user_id: me.id,
        kind: "security.email_changed",
        title: "Your email changed",
        body: "",
        created_at: "2026-01-15T10:00:00Z"
            .parse::<laravel::time::Timestamp>()
            .expect("time")
    })
    .await?;

    app.get("/notifications?type=security")
        .acting_as(&me)
        .await
        .assert_see(r#"data-category="security""#)
        .assert_dont_see(r#"data-category="member""#)
        .assert_see(r#"<option value="security" selected>Security</option>"#);
    app.get("/notifications?from=2026-01-15&to=2026-01-15")
        .acting_as(&me)
        .await
        .assert_see(r#"data-category="security""#)
        .assert_dont_see(r#"data-category="member""#);
    app.get("/notifications?state=read")
        .acting_as(&me)
        .await
        .assert_dont_see(r#"data-category="member""#)
        .assert_see("No notifications");
    app.get("/notifications?state=bogus&type=nope&from=2026-13-45&to=yesterday")
        .acting_as(&me)
        .await
        .assert_ok()
        .assert_see(r#"data-category="security""#)
        .assert_see(r#"data-category="member""#);
    Ok(())
}

#[laravel::test]
async fn the_bell_hides_while_notifications_are_off(app: Application) -> laravel::Result<()> {
    let user = create!(User {
        name: "Taylor",
        email: "bell@example.com",
        locale: "en",
        terms_accepted_at: laravel::now()
    })
    .await?;
    app.get("/settings/profile")
        .acting_as(&user)
        .await
        .assert_see("notifications-menu");
    app::services::settings::update(&[("features.notifications".into(), "false".into())])
        .await?
        .ok();
    app.get("/settings/profile")
        .acting_as(&user)
        .await
        .assert_dont_see("notifications-menu");
    Ok(())
}
