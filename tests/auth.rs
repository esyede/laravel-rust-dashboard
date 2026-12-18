use app::models::{AuthToken, Team, TeamUser, User};
use app::services::auth;
use laravel::mail::{self, Message};
use laravel::model::{create, update};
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
async fn requesting_a_link_mails_it_without_revealing_the_account(app: Application) -> laravel::Result<()> {
    create!(User {
        email: "member@example.com",
        locale: "en"
    })
    .await?;
    let mail = mail::fake();

    app.post("/login/magic-link")
        .form([("email", "  Member@Example.com ")])
        .await
        .assert_redirect_to("/login")
        .assert_session_has("login.sent", "auth.magic_link_sent");
    app.post("/login/magic-link")
        .form([("email", "new@example.com")])
        .await
        .assert_redirect_to("/login")
        .assert_session_has("login.sent", "auth.magic_link_sent");

    mail.assert_queued_where::<Message>(|queued| {
        queued.has_to("member@example.com") && queued.html().is_some_and(|html| html.contains("/login/magic/"))
    });
    assert_eq!(mail.queued::<Message>().len(), 1);
    app.assert_database_has(
        "auth_tokens",
        json!({ "email": "member@example.com", "purpose": "login" }),
    )
    .await;
    app.assert_database_missing("auth_tokens", json!({ "email": "new@example.com" }))
        .await;
    Ok(())
}

#[laravel::test]
async fn the_login_page_links_to_the_register_form(app: Application) {
    app.get("/login").await.assert_ok().assert_see(r#"href="/register""#);
    app.get("/register")
        .await
        .assert_ok()
        .assert_see("Create an account")
        .assert_see(r#"name="terms""#);
}

#[laravel::test]
async fn registering_mails_a_signup_link(app: Application) {
    let mail = mail::fake();

    app.post("/register")
        .form([("name", " Taylor "), ("email", "Fresh@Example.com"), ("terms", "1")])
        .await
        .assert_redirect_to("/register")
        .assert_session_has("register.sent", "auth.magic_link_sent");

    mail.assert_queued_where::<Message>(|queued| {
        queued.has_to("fresh@example.com") && queued.html().is_some_and(|html| html.contains("/login/magic/"))
    });
    app.assert_database_has(
        "auth_tokens",
        json!({ "email": "fresh@example.com", "purpose": "signup", "name": "Taylor" }),
    )
    .await;
    app.assert_database_missing("users", json!({ "email": "fresh@example.com" }))
        .await;
}

#[laravel::test]
async fn registering_a_taken_address_mails_a_login_link(app: Application) -> laravel::Result<()> {
    create!(User {
        email: "taken@example.com",
        locale: "en"
    })
    .await?;
    let mail = mail::fake();

    app.post("/register")
        .form([("name", "Someone"), ("email", "taken@example.com"), ("terms", "1")])
        .await
        .assert_redirect_to("/register")
        .assert_session_has("register.sent", "auth.magic_link_sent");

    mail.assert_queued_where::<Message>(|queued| queued.has_to("taken@example.com"));
    app.assert_database_has(
        "auth_tokens",
        json!({ "email": "taken@example.com", "purpose": "login" }),
    )
    .await;
    app.assert_database_missing("auth_tokens", json!({ "purpose": "signup" }))
        .await;
    Ok(())
}

#[laravel::test]
async fn registering_needs_a_name_and_the_terms(app: Application) {
    app.post("/register")
        .from("/register")
        .form([("name", ""), ("email", "fresh@example.com")])
        .await
        .assert_redirect_back_with_errors(&["name", "terms"]);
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
async fn a_login_link_never_makes_an_account(app: Application) -> laravel::Result<()> {
    let raw = auth::request_magic_link("stranger@example.com").await?;

    app.post(format!("/login/magic/{raw}"))
        .await
        .assert_redirect_to("/login")
        .assert_session_has("flash.error", "auth.invalid_link")
        .assert_guest();
    app.assert_database_missing("users", json!({ "email": "stranger@example.com" }))
        .await;
    Ok(())
}

#[laravel::test]
async fn a_signup_link_makes_the_account_and_skips_onboarding(app: Application) -> laravel::Result<()> {
    let raw = auth::request_signup_link("fresh@example.com", "Taylor").await?;

    app.get(format!("/login/magic/{raw}"))
        .await
        .assert_ok()
        .assert_see("Create account");
    app.post(format!("/login/magic/{raw}"))
        .await
        .assert_redirect_to("/dashboard")
        .assert_authenticated();

    let user = User::first_where(User::email.eq("fresh@example.com"))
        .await?
        .expect("user registered");
    assert_eq!(user.name, "Taylor");
    assert!(user.email_verified_at.is_some());
    assert!(user.terms_accepted_at.is_some());
    let membership = TeamUser::first_where(TeamUser::user_id.eq(user.id))
        .await?
        .expect("own team");
    assert_eq!(Team::find_or_fail(membership.team_id).await?.owner_id, user.id);
    app.assert_database_has(
        "activity_logs",
        json!({ "action": "user.registered", "subject_id": user.id }),
    )
    .await;
    Ok(())
}

#[laravel::test]
async fn a_link_works_only_once(app: Application) -> laravel::Result<()> {
    let raw = auth::request_signup_link("once@example.com", "Once").await?;

    app.post(format!("/login/magic/{raw}"))
        .await
        .assert_redirect_to("/dashboard");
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
        locale: "en",
        totp_confirmed_at: laravel::now()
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

#[laravel::test]
async fn link_lifetimes_follow_the_login_protection_settings(app: Application) -> laravel::Result<()> {
    for (key, value) in [("login.link_minutes", "45"), ("login.email_change_minutes", "90")] {
        create!(app::models::Setting {
            key: key,
            value: json!(value),
            group: "login_guard"
        })
        .await?;
    }
    let user = create!(User {
        email: "member@example.com",
        locale: "en"
    })
    .await?;
    let mail = mail::fake();

    let sent = app
        .post("/login/magic-link")
        .form([("email", "member@example.com")])
        .await;
    mail.assert_queued_where::<Message>(|queued| {
        queued.has_to("member@example.com") && queued.html().is_some_and(|html| html.contains("expires in 45 minutes"))
    });
    app.get("/login")
        .with_cookies_from(&sent)
        .await
        .assert_see("expires in 45 minutes.");

    let token = AuthToken::first_where(AuthToken::user_id.eq(user.id))
        .await?
        .expect("login token");
    let left =
        token.expires_at.expect("expiry").as_second() - laravel::time::Timestamp::from(laravel::now()).as_second();
    assert!((44 * 60..=46 * 60).contains(&left), "{left} seconds left");

    auth::request_email_change(&user, "new@example.com").await?;
    let change = AuthToken::first_where(AuthToken::purpose.eq(auth::PURPOSE_EMAIL_CHANGE))
        .await?
        .expect("email change token");
    let left =
        change.expires_at.expect("expiry").as_second() - laravel::time::Timestamp::from(laravel::now()).as_second();
    assert!((89 * 60..=91 * 60).contains(&left), "{left} seconds left");
    Ok(())
}

#[laravel::test]
async fn a_login_link_cannot_follow_an_email_to_another_account(_app: Application) -> laravel::Result<()> {
    let mut original = create!(User {
        email: "member@saas.test",
        locale: "en"
    })
    .await?;
    let raw = auth::request_magic_link(&original.email).await?;
    update!(original {
        email: "moved@saas.test"
    })
    .await?;
    create!(User {
        email: "member@saas.test",
        locale: "en"
    })
    .await?;

    assert!(matches!(
        auth::consume_magic_link(&raw, true, "en").await?,
        Err(auth::AuthError::InvalidLink)
    ));
    Ok(())
}

#[laravel::test]
async fn mailed_links_ignore_a_forged_host(app: Application) -> laravel::Result<()> {
    create!(User {
        email: "member@example.com",
        locale: "en"
    })
    .await?;
    let mail = mail::fake();
    let home = format!("{}/login/magic/", laravel::config().app.url.trim_end_matches('/'));

    app.post("/login/magic-link")
        .header("Host", "attacker.localhost")
        .header("X-Forwarded-Host", "attacker.localhost")
        .form([("email", "member@example.com")])
        .await;

    mail.assert_queued_where::<Message>(|queued| {
        queued
            .html()
            .is_some_and(|html| html.contains(&home) && !html.contains("attacker"))
    });
    Ok(())
}
