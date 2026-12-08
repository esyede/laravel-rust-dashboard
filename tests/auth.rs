use app::models::{AuthToken, Team, TeamUser, User};
use app::services::auth;
use laravel::mail::{self, Message};
use laravel::model::create;
use laravel::testing::prelude::*;

#[laravel::test]
async fn the_login_page_renders_in_both_languages(app: Application) {
    app.get("/login").await.assert_ok().assert_see("Email me a login link");
    app.get("/locale/id").from("/login").await.assert_redirect_to("/login");
    app.get("/login")
        .with_session(json!({ "locale": "id" }))
        .await
        .assert_ok()
        .assert_see("Kirim tautan masuk");
}

#[laravel::test]
async fn guests_are_sent_to_the_login_page(app: Application) {
    app.get("/dashboard").await.assert_redirect_to("/login");
}

#[laravel::test]
async fn requesting_a_link_mails_it_without_revealing_the_account(app: Application) {
    let mail = mail::fake();

    app.post("/login/magic-link")
        .form([("email", "  New@Example.com ")])
        .await
        .assert_redirect_to("/login")
        .assert_session_has("login.sent", "auth.magic_link_sent");

    mail.assert_queued_where::<Message>(|queued| {
        queued.has_to("new@example.com") && queued.html().is_some_and(|html| html.contains("/login/magic/"))
    });
    app.assert_database_has("auth_tokens", json!({ "email": "new@example.com", "purpose": "login" }))
        .await;
}

#[laravel::test]
async fn an_invalid_email_is_rejected(app: Application) {
    app.post("/login/magic-link")
        .from("/login")
        .form([("email", "not-an-email")])
        .await
        .assert_redirect_back_with_errors(&["email"]);
}

#[laravel::test]
async fn opening_a_link_only_asks_for_confirmation(app: Application) -> laravel::Result<()> {
    let raw = auth::request_magic_link("taylor@example.com").await?;

    app.get(format!("/login/magic/{raw}"))
        .await
        .assert_ok()
        .assert_see("taylor@example.com");
    app.assert_database_has("auth_tokens", json!({ "email": "taylor@example.com", "used_at": null }))
        .await;
    Ok(())
}

#[laravel::test]
async fn a_first_login_registers_and_goes_to_onboarding(app: Application) -> laravel::Result<()> {
    let raw = auth::request_magic_link("fresh@example.com").await?;

    app.post(format!("/login/magic/{raw}"))
        .await
        .assert_redirect_to("/onboarding")
        .assert_authenticated();

    let user = User::first_where(User::email.eq("fresh@example.com"))
        .await?
        .expect("user registered");
    assert!(user.email_verified_at.is_some());
    Ok(())
}

#[laravel::test]
async fn a_link_works_only_once(app: Application) -> laravel::Result<()> {
    let raw = auth::request_magic_link("once@example.com").await?;

    app.post(format!("/login/magic/{raw}"))
        .await
        .assert_redirect_to("/onboarding");
    app.post(format!("/login/magic/{raw}"))
        .await
        .assert_redirect_to("/login")
        .assert_session_has("flash.error", "auth.invalid_link");
    Ok(())
}

#[laravel::test]
async fn an_expired_link_is_refused(app: Application) -> laravel::Result<()> {
    let raw = auth::request_magic_link("late@example.com").await?;
    AuthToken::query()
        .update()
        .expires_at(laravel::now() - std::time::Duration::from_secs(60))
        .await?;

    app.post(format!("/login/magic/{raw}"))
        .await
        .assert_redirect_to("/login")
        .assert_guest();
    Ok(())
}

#[laravel::test]
async fn suspended_members_cannot_sign_in(app: Application) -> laravel::Result<()> {
    create!(User {
        email: "banned@example.com",
        locale: "en",
        suspended_at: laravel::now()
    })
    .await?;
    let raw = auth::request_magic_link("banned@example.com").await?;

    app.post(format!("/login/magic/{raw}"))
        .await
        .assert_redirect_to("/login")
        .assert_session_has("flash.error", "auth.suspended")
        .assert_guest();
    Ok(())
}

#[laravel::test]
async fn onboarding_requires_a_name_and_the_terms(app: Application) -> laravel::Result<()> {
    let user = create!(User {
        email: "new@example.com",
        locale: "en"
    })
    .await?;

    app.post("/onboarding")
        .acting_as(&user)
        .from("/onboarding")
        .form([("name", ""), ("locale", "en")])
        .await
        .assert_redirect_back_with_errors(&["name", "terms"]);
    Ok(())
}

#[laravel::test]
async fn completing_onboarding_opens_the_dashboard(app: Application) -> laravel::Result<()> {
    let user = create!(User {
        email: "new@example.com",
        locale: "en"
    })
    .await?;

    app.post("/onboarding")
        .acting_as(&user)
        .form([("name", "Taylor"), ("locale", "id"), ("terms", "1")])
        .await
        .assert_redirect_to("/dashboard");

    let user = User::find_or_fail(user.id).await?;
    assert_eq!(user.name, "Taylor");
    assert_eq!(user.locale, "id");
    assert!(user.terms_accepted_at.is_some());

    let membership = TeamUser::first_where(TeamUser::user_id.eq(user.id))
        .await?
        .expect("own team");
    let team = Team::find_or_fail(membership.team_id).await?;
    assert_eq!(team.name, "Tim Taylor");
    assert_eq!(team.owner_id, user.id);
    app.assert_database_has("activity_logs", json!({ "action": "team.create", "team_id": team.id }))
        .await;
    Ok(())
}

#[laravel::test]
async fn the_legal_pages_are_public(app: Application) {
    app.get("/terms").await.assert_ok().assert_see("Terms of Service");
    app.get("/privacy").await.assert_ok();
}

#[laravel::test]
async fn the_shell_follows_the_members_locale(app: Application) -> laravel::Result<()> {
    let user = create!(User {
        name: "Budi",
        email: "budi@example.com",
        locale: "id",
        terms_accepted_at: laravel::now()
    })
    .await?;

    app.get("/teams/create")
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_see("Budi")
        .assert_see("lang=\"id\"");
    Ok(())
}

#[laravel::test]
async fn a_suspension_ends_the_session(app: Application) -> laravel::Result<()> {
    let user = create!(User {
        name: "Eve",
        email: "eve@example.com",
        locale: "en",
        terms_accepted_at: laravel::now()
    })
    .await?;
    let raw = auth::request_magic_link("eve@example.com").await?;
    let login = app.post(format!("/login/magic/{raw}")).await;
    login.assert_redirect_to("/dashboard");

    let mut suspended = user.clone();
    laravel::model::update!(suspended {
        suspended_at: laravel::now()
    })
    .await?;

    app.get("/teams/create")
        .with_cookies_from(&login)
        .await
        .assert_redirect_to("/login");
    Ok(())
}

#[laravel::test]
async fn signing_out_ends_the_session(app: Application) -> laravel::Result<()> {
    create!(User {
        name: "Out",
        email: "out@example.com",
        locale: "en",
        terms_accepted_at: laravel::now()
    })
    .await?;
    let raw = auth::request_magic_link("out@example.com").await?;
    let login = app.post(format!("/login/magic/{raw}")).await;

    app.assert_database_has("activity_logs", json!({ "action": "auth.login", "category": "auth" }))
        .await;
    let logout = app.post("/logout").with_cookies_from(&login).await;
    logout.assert_redirect_to("/login").assert_guest();
    app.get("/teams/create")
        .with_cookies_from(&logout)
        .await
        .assert_redirect_to("/login");
    Ok(())
}

#[laravel::test]
async fn member_pages_wait_for_onboarding(app: Application) -> laravel::Result<()> {
    let user = create!(User {
        email: "fresh@example.com",
        locale: "en"
    })
    .await?;

    for path in ["/teams/create", "/settings/profile", "/notifications"] {
        app.get(path).acting_as(&user).await.assert_redirect_to("/onboarding");
    }
    app.get("/onboarding").acting_as(&user).await.assert_ok();
    Ok(())
}

#[laravel::test]
async fn an_unknown_locale_goes_home_and_admins_keep_their_choice(app: Application) -> laravel::Result<()> {
    app.get("/locale/fr").await.assert_redirect_to("/");
    let admin = create!(app::models::Admin {
        name: "Root",
        email: "root@example.com",
        locale: "en"
    })
    .await?;
    app.get("/locale/id")
        .with_session(json!({ "admin_id": admin.id }))
        .from("/admin/dashboard")
        .await
        .assert_redirect_to("/admin/dashboard");
    assert_eq!(app::models::Admin::find_or_fail(admin.id).await?.locale, "id");
    Ok(())
}

#[laravel::test]
async fn the_admin_login_has_no_honeypot(app: Application) {
    app.get("/admin/login").await.assert_ok().assert_dont_see("login-trap");
    app.get("/login").await.assert_ok().assert_see("login-trap");
}

#[laravel::test]
async fn the_locale_switch_never_leaves_the_site(app: Application) {
    app.get("/locale/en")
        .header("Referer", "https://evil.example/phish")
        .await
        .assert_redirect_to("/");
}
