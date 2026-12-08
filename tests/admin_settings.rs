use app::models::{Admin, Setting, User};
use app::services::settings::Settings;
use laravel::model::create;
use laravel::testing::prelude::*;

async fn root() -> laravel::Result<Admin> {
    create!(Admin {
        name: "Root",
        email: "root@example.com",
        locale: "en"
    })
    .await
}

fn form(overrides: &[(&'static str, &'static str)]) -> Vec<(&'static str, &'static str)> {
    let mut fields = vec![
        ("name", "Acme Cloud"),
        ("support_email", "help@acme.test"),
        ("default_locale", "en"),
        ("timezone", "Asia/Jakarta"),
        ("signup_enabled", "true"),
        ("login_limit_email_10m", "5"),
        ("login_limit_email_hour", "10"),
        ("login_limit_email_day", "20"),
        ("login_limit_ip_10m", "20"),
        ("login_limit_ip_day", "100"),
        ("login_daily_cap", "1000"),
        ("login_min_fill_seconds", "2"),
        ("login_check_mx", "true"),
    ];
    for (field, value) in overrides {
        fields.retain(|(f, _)| f != field);
        if !value.is_empty() {
            fields.push((field, value));
        }
    }
    fields
}

#[laravel::test]
async fn the_system_page_saves_valid_settings_and_logs_the_change(app: Application) -> laravel::Result<()> {
    let admin = root().await?;
    app.get("/admin/settings")
        .acting_as(&admin)
        .await
        .assert_ok()
        .assert_see("data-settings-form");

    app.patch("/admin/settings")
        .acting_as(&admin)
        .form(form(&[("maintenance", "true"), ("signup_enabled", "")]))
        .await
        .assert_redirect_to("/admin/settings")
        .assert_session_has("flash.success", "admin.settings.updated");

    let settings = Settings::load().await?;
    assert_eq!(settings.string("app.name"), "Acme Cloud");
    assert_eq!(settings.string("app.display_timezone"), "Asia/Jakarta");
    assert!(settings.bool("app.maintenance"));
    assert!(!settings.bool("auth.signup_enabled"));
    app.assert_database_has(
        "activity_logs",
        json!({ "action": "admin.settings_changed", "actor_id": admin.id }),
    )
    .await;

    app.get("/admin/dashboard")
        .acting_as(&admin)
        .await
        .assert_see(r#"data-status-maintenance="true""#)
        .assert_see(r#"data-status-signup="false""#)
        .assert_see("Acme Cloud");
    Ok(())
}

#[laravel::test]
async fn invalid_settings_are_refused_and_nothing_is_stored(app: Application) -> laravel::Result<()> {
    let admin = root().await?;
    app.patch("/admin/settings")
        .acting_as(&admin)
        .from("/admin/settings")
        .form(form(&[
            ("name", ""),
            ("support_email", "not-an-email"),
            ("default_locale", "fr"),
            ("login_min_fill_seconds", "61"),
        ]))
        .await
        .assert_redirect_to("/admin/settings")
        .assert_invalid(&["name", "support_email", "default_locale", "login_min_fill_seconds"]);
    assert!(Setting::all().await?.is_empty());
    Ok(())
}

#[laravel::test]
async fn admin_two_factor_needs_two_factor_available(app: Application) -> laravel::Result<()> {
    let admin = root().await?;
    app.patch("/admin/settings")
        .acting_as(&admin)
        .form(form(&[("require_admin_2fa", "true"), ("passkey_enabled", "true")]))
        .await
        .assert_redirect();
    let settings = Settings::load().await?;
    assert!(!settings.bool("security.require_admin_2fa"));
    assert!(!settings.bool("security.passkey_enabled"));
    Ok(())
}

async fn turn_on(key: &str) -> laravel::Result<()> {
    create!(Setting {
        key: key,
        value: json!("true"),
        group: "app"
    })
    .await?;
    Ok(())
}

#[laravel::test]
async fn maintenance_closes_the_member_app_but_not_the_panel(app: Application) -> laravel::Result<()> {
    let admin = root().await?;
    let member = create!(User {
        name: "Mia",
        email: "mia@example.com",
        locale: "en",
        terms_accepted_at: laravel::now()
    })
    .await?;
    turn_on("app.maintenance").await?;

    app.get("/login").await.assert_status(503);
    app.get("/dashboard").acting_as(&member).await.assert_status(503);
    app.get("/up").await.assert_ok();
    app.get("/admin/login").await.assert_ok();
    app.get("/admin/dashboard").acting_as(&admin).await.assert_ok();
    Ok(())
}

#[laravel::test]
async fn a_locked_locale_wins_over_the_visitors_choice(app: Application) -> laravel::Result<()> {
    create!(Setting {
        key: "app.default_locale",
        value: json!("id"),
        group: "app"
    })
    .await?;
    turn_on("app.lock_locale").await?;

    app.get("/locale/en").await;
    app.get("/login")
        .with_session(json!({ "locale": "en" }))
        .await
        .assert_ok()
        .assert_see(r#"lang="id""#)
        .assert_dont_see(r#"href="/locale/en""#);
    Ok(())
}
