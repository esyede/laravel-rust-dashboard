use app::models::{Admin, User};
use app::services::admin_auth;
use laravel::mail::{self, Message};
use laravel::model::{create, update};
use laravel::testing::prelude::*;

async fn admin(email: &str) -> laravel::Result<Admin> {
    create!(Admin {
        name: "Root",
        email: email,
        locale: "en",
        totp_confirmed_at: laravel::now()
    })
    .await
}

/// Signing in through a link alone: an armed admin would meet the 2FA
/// challenge, an unarmed one the required setup.
async fn single_factor_admin(email: &str) -> laravel::Result<Admin> {
    app::services::settings::update(&[("security.require_admin_2fa".into(), "false".into())])
        .await?
        .ok();
    create!(Admin {
        name: "Root",
        email: email,
        locale: "en"
    })
    .await
}

#[laravel::test]
async fn guests_of_the_panel_go_to_the_admin_login(app: Application) {
    app.get("/admin/dashboard").await.assert_redirect_to("/admin/login");
    app.get("/admin").await.assert_redirect_to("/admin/login");
    app.get("/admin/login")
        .await
        .assert_ok()
        .assert_see("/admin/login/magic-link");
}

#[laravel::test]
async fn a_signed_in_member_is_not_an_admin(app: Application) -> laravel::Result<()> {
    let member = create!(User {
        name: "Member",
        email: "member@example.com",
        locale: "en",
        terms_accepted_at: laravel::now()
    })
    .await?;

    app.get("/admin/dashboard")
        .acting_as(&member)
        .await
        .assert_redirect_to("/admin/login");
    Ok(())
}

#[laravel::test]
async fn only_admin_addresses_get_a_link(app: Application) -> laravel::Result<()> {
    admin("root@example.com").await?;
    let mail = mail::fake();

    for email in ["root@example.com", "stranger@example.com"] {
        app.post("/admin/login/magic-link")
            .form([("email", email)])
            .await
            .assert_redirect_to("/admin/login")
            .assert_session_has("login.sent", "admin.magic_link_sent");
    }

    mail.assert_queued_where::<Message>(|queued| {
        queued.has_to("root@example.com") && queued.html().is_some_and(|html| html.contains("/admin/login/magic/"))
    });
    assert_eq!(mail.queued::<Message>().len(), 1);
    app.assert_database_missing("admin_auth_tokens", json!({ "email": "stranger@example.com" }))
        .await;
    Ok(())
}

#[laravel::test]
async fn a_link_signs_the_admin_in_once(app: Application) -> laravel::Result<()> {
    let root = single_factor_admin("once@example.com").await?;
    let (_, raw) = admin_auth::request_magic_link("once@example.com")
        .await?
        .expect("admin link");

    app.get(format!("/admin/login/magic/{raw}"))
        .await
        .assert_ok()
        .assert_see("once@example.com");
    let response = app.post(format!("/admin/login/magic/{raw}")).await;
    response
        .assert_redirect_to("/admin/dashboard")
        .assert_session_has("admin_id", root.id);
    app.get("/admin/dashboard")
        .with_cookies_from(&response)
        .await
        .assert_ok()
        .assert_see("data-admin-dashboard");
    app.assert_database_has(
        "activity_logs",
        json!({ "action": "admin.login", "actor_type": "admin", "actor_id": root.id }),
    )
    .await;

    app.post(format!("/admin/login/magic/{raw}"))
        .await
        .assert_redirect_to("/admin/login")
        .assert_session_has("flash.error", "admin.invalid_link");
    Ok(())
}

#[laravel::test]
async fn suspended_admins_are_refused_and_signed_out(app: Application) -> laravel::Result<()> {
    let mut root = admin("frozen@example.com").await?;
    let (_, raw) = admin_auth::request_magic_link("frozen@example.com")
        .await?
        .expect("admin link");
    update!(root {
        suspended_at: laravel::now()
    })
    .await?;

    app.post(format!("/admin/login/magic/{raw}"))
        .await
        .assert_redirect_to("/admin/login")
        .assert_session_has("flash.error", "admin.suspended");
    app.get("/admin/dashboard")
        .with_session(json!({ "admin_id": root.id }))
        .await
        .assert_redirect_to("/admin/login")
        .assert_session_has("flash.error", "admin.suspended");
    Ok(())
}

#[laravel::test]
async fn admin_logout_ends_the_whole_session(app: Application) -> laravel::Result<()> {
    let admin = single_factor_admin("both@example.com").await?;
    create!(User {
        name: "Member",
        email: "both-member@example.com",
        locale: "en",
        terms_accepted_at: laravel::now()
    })
    .await?;
    let member_link = app::services::auth::request_magic_link("both-member@example.com").await?;
    let (_, admin_link) = admin_auth::request_magic_link("both@example.com")
        .await?
        .expect("admin link");

    let member = app.post(format!("/login/magic/{member_link}")).await;
    let both = app
        .post(format!("/admin/login/magic/{admin_link}"))
        .with_cookies_from(&member)
        .await;
    let after = app.post("/admin/logout").with_cookies_from(&both).await;
    after.assert_redirect_to("/admin/login");
    app.assert_database_has(
        "activity_logs",
        json!({ "action": "admin.logout", "actor_type": "admin", "actor_id": admin.id }),
    )
    .await;

    app.get("/admin/dashboard")
        .with_cookies_from(&after)
        .await
        .assert_redirect_to("/admin/login");
    app.get("/dashboard")
        .with_cookies_from(&after)
        .await
        .assert_redirect_to("/login");
    Ok(())
}

#[laravel::test]
async fn the_dashboard_counts_users_and_signups(app: Application) -> laravel::Result<()> {
    let root = admin("counts@example.com").await?;
    for email in ["a@example.com", "b@example.com"] {
        create!(User {
            email: email,
            locale: "en"
        })
        .await?;
    }
    create!(User {
        email: "c@example.com",
        locale: "en",
        suspended_at: laravel::now()
    })
    .await?;

    app.get("/admin/dashboard")
        .acting_as(&root)
        .await
        .assert_ok()
        .assert_see(r#"data-new-users="3""#)
        .assert_see(r#"data-new-users-delta="null""#)
        .assert_see("data-signup-chart")
        .assert_see(r#"data-stat="total_users">3<"#)
        .assert_see(r#"data-stat="suspended_users">"#)
        .assert_see(r#"data-line-chart="#)
        .assert_see(r#"<td class="text-right">3</td>"#)
        .assert_see("/admin/logout")
        .assert_dont_see("/settings/profile");
    Ok(())
}

#[laravel::test]
async fn admin_create_makes_an_admin(app: Application) -> laravel::Result<()> {
    app.command("admin:create New@Example.com Ops")
        .await
        .assert_successful();
    app.assert_database_has("admins", json!({ "email": "new@example.com", "name": "Ops" }))
        .await;
    app.command("admin:create new@example.com Ops").await.assert_failed();
    Ok(())
}

#[laravel::test]
async fn member_logout_ends_the_whole_session(app: Application) -> laravel::Result<()> {
    let root = admin("stay@example.com").await?;
    let member = create!(User {
        name: "Member",
        email: "stay-member@example.com",
        locale: "en",
        terms_accepted_at: laravel::now()
    })
    .await?;

    app.post("/logout")
        .acting_as(&member)
        .with_session(json!({ "admin_id": root.id }))
        .await
        .assert_redirect_to("/login")
        .assert_session_missing("admin_id");
    Ok(())
}

#[laravel::test]
async fn the_admin_login_has_its_own_limits(app: Application) -> laravel::Result<()> {
    admin("limits@example.com").await?;
    let _mail = laravel::mail::fake();
    for _ in 0..5 {
        app.post("/admin/login/magic-link")
            .form([("email", "limits@example.com")])
            .await
            .assert_redirect_to("/admin/login");
    }
    app.post("/admin/login/magic-link")
        .form([("email", "limits@example.com")])
        .await
        .assert_status(429);
    Ok(())
}

#[laravel::test]
async fn each_login_page_sends_whoever_is_signed_in_home(app: Application) -> laravel::Result<()> {
    let member = create!(User {
        name: "Member",
        email: "home@example.com",
        locale: "en",
        terms_accepted_at: laravel::now()
    })
    .await?;
    let root = admin("home-root@example.com").await?;

    app.get("/admin/login")
        .acting_as(&member)
        .await
        .assert_redirect_to("/dashboard");
    app.get("/login")
        .with_session(json!({ "admin_id": root.id }))
        .await
        .assert_redirect_to("/admin/dashboard");
    Ok(())
}

#[laravel::test]
async fn the_admin_login_limits_follow_login_protection(app: Application) -> laravel::Result<()> {
    admin("limits@example.com").await?;
    app::services::settings::update(&[("login.admin_email_ip_10m".into(), "2".into())])
        .await?
        .ok();
    let _mail = laravel::mail::fake();
    for _ in 0..2 {
        app.post("/admin/login/magic-link")
            .form([("email", "limits@example.com")])
            .await
            .assert_redirect_to("/admin/login");
    }
    app.post("/admin/login/magic-link")
        .form([("email", "limits@example.com")])
        .await
        .assert_status(429);
    Ok(())
}
