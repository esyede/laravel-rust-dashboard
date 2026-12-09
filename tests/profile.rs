use app::models::User;
use laravel::model::create;
use laravel::testing::prelude::*;

async fn member() -> laravel::Result<User> {
    create!(User {
        name: "Taylor",
        email: "t@example.com",
        locale: "en",
        terms_accepted_at: laravel::now()
    })
    .await
}

#[laravel::test]
async fn members_update_their_profile(app: Application) -> laravel::Result<()> {
    let user = member().await?;

    app.get("/settings/profile")
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_see("Asia/Jakarta");
    app.patch("/settings/profile")
        .acting_as(&user)
        .form([("name", " Budi "), ("locale", "id"), ("timezone", "Asia/Jakarta")])
        .await
        .assert_redirect_to("/settings/profile")
        .assert_session_has("flash.success", "settings.profile.updated");

    let user = User::find_or_fail(user.id).await?;
    assert_eq!(
        (user.name.as_str(), user.locale.as_str(), user.timezone.as_str()),
        ("Budi", "id", "Asia/Jakarta")
    );

    app.patch("/settings/profile")
        .acting_as(&user)
        .form([("name", "Budi"), ("locale", "en")])
        .await
        .assert_redirect_to("/settings/profile");
    assert_eq!(User::find_or_fail(user.id).await?.timezone, "Asia/Jakarta");
    app.patch("/settings/profile")
        .acting_as(&user)
        .form([("name", "Budi"), ("locale", "en"), ("timezone", "")])
        .await
        .assert_redirect_to("/settings/profile");
    assert_eq!(User::find_or_fail(user.id).await?.timezone, "");
    Ok(())
}

#[laravel::test]
async fn unknown_timezones_and_locales_are_refused(app: Application) -> laravel::Result<()> {
    let user = member().await?;

    app.patch("/settings/profile")
        .acting_as(&user)
        .from("/settings/profile")
        .form([("name", "Taylor"), ("locale", "fr"), ("timezone", "Mars/Olympus")])
        .await
        .assert_redirect_back_with_errors(&["locale"]);
    app.patch("/settings/profile")
        .acting_as(&user)
        .from("/settings/profile")
        .form([("name", "Taylor"), ("locale", "en"), ("timezone", "Mars/Olympus")])
        .await
        .assert_redirect_back_with_errors(&["timezone"]);
    assert_eq!(User::find_or_fail(user.id).await?.timezone, "");
    Ok(())
}

#[laravel::test]
async fn an_htmx_save_navigates_with_hx_location(app: Application) -> laravel::Result<()> {
    let user = member().await?;
    app.patch("/settings/profile")
        .acting_as(&user)
        .header("HX-Request", "true")
        .form([("name", "Budi"), ("locale", "en"), ("timezone", "Asia/Jakarta")])
        .await
        .assert_ok()
        .assert_header("HX-Location", "/settings/profile")
        .assert_session_has("flash.success", "settings.profile.updated");
    Ok(())
}

#[laravel::test]
async fn the_zone_select_shows_offsets_and_a_locked_locale_hides_the_language(app: Application) -> laravel::Result<()> {
    let user = member().await?;
    app.get("/settings/profile")
        .acting_as(&user)
        .await
        .assert_see(r#"x-data="zoneField""#)
        .assert_see("Asia/Jakarta (UTC+07:00)")
        .assert_see(r#"<select id="locale""#);
    app::services::settings::update(&[("app.lock_locale".into(), "true".into())])
        .await?
        .ok();
    app.get("/settings/profile")
        .acting_as(&user)
        .await
        .assert_dont_see(r#"<select id="locale""#)
        .assert_see(r#"type="hidden" name="locale""#);
    Ok(())
}

#[laravel::test]
async fn a_locked_timezone_wins_over_the_members_own(app: Application) -> laravel::Result<()> {
    let user = member().await?;
    laravel::model::update!(User::query().filter(User::id.eq(user.id)) { timezone: "Asia/Jakarta" }).await?;
    let user = User::find_or_fail(user.id).await?;
    app::services::settings::update(&[
        ("app.display_timezone".into(), "Asia/Tokyo".into()),
        ("app.lock_timezone".into(), "true".into()),
    ])
    .await?
    .expect("saved");

    app.get("/settings/profile")
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_see(r#"data-timezone="Asia/Tokyo""#)
        .assert_see("data-timezone-locked")
        .assert_dont_see(r#"x-data="zoneField""#);
    app.patch("/settings/profile")
        .acting_as(&user)
        .form([("name", "Taylor"), ("locale", "en"), ("timezone", "Europe/London")])
        .await
        .assert_redirect_to("/settings/profile");
    assert_eq!(User::find_or_fail(user.id).await?.timezone, "Asia/Jakarta");

    app::services::settings::update(&[("app.lock_timezone".into(), "false".into())])
        .await?
        .expect("saved");
    app.get("/settings/profile")
        .acting_as(&user)
        .await
        .assert_see(r#"data-timezone="Asia/Jakarta""#);
    Ok(())
}
