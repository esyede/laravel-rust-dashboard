use app::models::{Admin, Setting, User};
use app::services::settings::Settings;
use laravel::mail::{self, Message};
use laravel::model::create;
use laravel::testing::prelude::*;

/// The settings as the next request reads them: they are kept for the rest
/// of a scope, and a test is one scope.
async fn saved(app: &Application) -> laravel::Result<Settings> {
    app.scope(Settings::load).await
}

async fn root() -> laravel::Result<Admin> {
    create!(Admin {
        name: "Root",
        email: "root@example.com",
        locale: "en",
        totp_confirmed_at: laravel::now()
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
        ("settings[login__limit_email_10m]", "5"),
        ("settings[login__limit_email_hour]", "10"),
        ("settings[login__limit_email_day]", "20"),
        ("settings[login__limit_ip_10m]", "20"),
        ("settings[login__limit_ip_day]", "100"),
        ("settings[login__daily_cap]", "1000"),
        ("settings[login__min_fill_seconds]", "2"),
        ("settings[login__check_mx]", "true"),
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
        .assert_see("data-settings-form")
        .assert_see(r#"name="lock_timezone""#);

    app.patch("/admin/settings")
        .acting_as(&admin)
        .form(form(&[
            ("maintenance", "true"),
            ("signup_enabled", ""),
            ("lock_timezone", "true"),
        ]))
        .await
        .assert_redirect_to("/admin/settings")
        .assert_session_has("flash.success", "admin.settings.updated");

    let settings = Settings::load().await?;
    assert_eq!(settings.string("app.name"), "Acme Cloud");
    assert_eq!(settings.string("app.display_timezone"), "Asia/Jakarta");
    assert!(settings.bool("app.maintenance"));
    assert!(settings.bool("app.lock_timezone"));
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
async fn each_card_saves_only_its_own_settings(app: Application) -> laravel::Result<()> {
    let admin = root().await?;
    turn_on("app.lock_locale").await?;
    turn_on("login.check_mx").await?;
    app.get("/admin/settings")
        .acting_as(&admin)
        .await
        .assert_see(r#"data-settings-form="maintenance""#)
        .assert_see(r#"name="card" value="login_guard""#);

    // The maintenance card posts its switch alone: the switches of the
    // other cards are absent, yet stay on.
    app.patch("/admin/settings")
        .acting_as(&admin)
        .form(vec![("card", "maintenance"), ("maintenance", "true")])
        .await
        .assert_redirect_to("/admin/settings");
    let settings = saved(&app).await?;
    assert!(settings.bool("app.maintenance"));
    assert!(settings.bool("app.lock_locale"));
    assert!(settings.bool("login.check_mx"));

    // A registry card with its switch off turns it off.
    app.patch("/admin/settings")
        .acting_as(&admin)
        .form(form(&[("card", "login_guard"), ("settings[login__check_mx]", "")]))
        .await
        .assert_redirect_to("/admin/settings");
    let settings = saved(&app).await?;
    assert!(!settings.bool("login.check_mx"));
    assert!(settings.bool("app.maintenance"));
    assert!(settings.bool("app.lock_locale"));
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
            ("settings[login__min_fill_seconds]", "61"),
        ]))
        .await
        .assert_redirect_to("/admin/settings")
        .assert_invalid(&[
            "name",
            "support_email",
            "default_locale",
            "settings.login__min_fill_seconds",
        ]);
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
    // kind:id:deadline:wrong answers allowed
    let deadline = laravel::now().timestamp().as_second() + 600;
    app.get("/login/2fa")
        .with_session(json!({ "pending_2fa": format!("admin:{}:{deadline}:5", admin.id) }))
        .await
        .assert_ok();
    app.get("/login/2fa")
        .with_session(json!({ "pending_2fa": format!("user:{}:{deadline}:5", member.id) }))
        .await
        .assert_status(503);
    // Its passkey steps too: 422 or a redirect, never the maintenance page.
    for path in ["/login/2fa/passkey/options", "/login/2fa/passkey"] {
        let status = |kind: &str, id: u64| {
            app.post(path)
                .with_session(json!({ "pending_2fa": format!("{kind}:{id}:{deadline}:5") }))
        };
        assert_ne!(status("admin", admin.id).await.status(), 503, "{path}");
        assert_eq!(status("user", member.id).await.status(), 503, "{path}");
    }
    // Payment callbacks still reach the app: only the signature check answers.
    app.post("/api/webhooks/tripay").body("{}").await.assert_status(401);
    app.get("/ready").await.assert_ok();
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

#[laravel::test]
async fn the_mail_card_stores_its_secret_encrypted_and_keeps_it_when_left_empty(
    app: Application,
) -> laravel::Result<()> {
    let admin = root().await?;
    app.patch("/admin/settings")
        .acting_as(&admin)
        .form(form(&[
            ("settings[mail__host]", "smtp.acme.test"),
            ("settings[mail__port]", "587"),
            ("settings[mail__password]", "hunter22"),
            ("settings[prune__activity_logs_days]", "30"),
        ]))
        .await
        .assert_redirect_to("/admin/settings");
    let settings = saved(&app).await?;
    assert_eq!(settings.string("mail.host"), "smtp.acme.test");
    assert_eq!(settings.int("mail.port"), 587);
    assert_eq!(settings.string("mail.password"), "hunter22");
    assert_eq!(settings.int("prune.activity_logs_days"), 30);
    let row = Setting::first_where(Setting::key.eq("mail.password")).await?.unwrap();
    assert!(!row.value.unwrap().to_string().contains("hunter22"));

    app.get("/admin/settings")
        .acting_as(&admin)
        .await
        .assert_see("••••er22")
        .assert_dont_see("hunter22");

    app.patch("/admin/settings")
        .acting_as(&admin)
        .form(form(&[("settings[mail__password]", "")]))
        .await
        .assert_redirect();
    assert_eq!(saved(&app).await?.string("mail.password"), "hunter22");

    app.patch("/admin/settings")
        .acting_as(&admin)
        .form(form(&[("clear[mail__password]", "1")]))
        .await
        .assert_redirect();
    assert_eq!(saved(&app).await?.string("mail.password"), "");
    Ok(())
}

#[laravel::test]
async fn a_card_value_out_of_range_is_refused(app: Application) -> laravel::Result<()> {
    let admin = root().await?;
    app.patch("/admin/settings")
        .acting_as(&admin)
        .from("/admin/settings")
        .form(form(&[("settings[mail__port]", "70000")]))
        .await
        .assert_invalid(&["settings.mail__port"]);
    Ok(())
}

#[laravel::test]
async fn the_test_mail_goes_to_the_admin_at_once(app: Application) -> laravel::Result<()> {
    let admin = root().await?;
    let mail = mail::fake();
    app.post("/admin/settings/mail/test")
        .acting_as(&admin)
        .await
        .assert_ok()
        .assert_see(r#"data-test-result="ok""#)
        .assert_see("root@example.com");
    mail.assert_sent_where::<Message>(|sent| sent.has_to("root@example.com"));
    app.assert_database_has(
        "activity_logs",
        json!({ "action": "admin.mail_tested", "actor_id": admin.id }),
    )
    .await;
    Ok(())
}

#[laravel::test]
async fn settings_are_read_through_the_cache_until_they_change(_app: Application) -> laravel::Result<()> {
    assert_eq!(
        Settings::load().await?.string("app.name"),
        Settings::default().string("app.name")
    );

    // Written behind the service's back: the cached rows still answer.
    create!(Setting {
        key: "app.name",
        value: json!("Sneaky"),
        group: "app"
    })
    .await?;
    assert_ne!(Settings::load().await?.string("app.name"), "Sneaky");

    app::services::settings::update(&[("app.name".into(), "Acme".into())])
        .await?
        .ok();
    assert_eq!(Settings::load().await?.string("app.name"), "Acme");
    Ok(())
}

#[laravel::test]
async fn a_cleared_setting_stays_empty_without_an_environment_value(app: Application) -> laravel::Result<()> {
    assert_eq!(Settings::load().await?.string("mail.host"), "127.0.0.1");
    app::services::settings::update(&[
        ("mail.host".into(), "".into()),
        ("tripay.mode".into(), "production".into()),
    ])
    .await?
    .ok();
    let settings = Settings::load().await?;
    assert_eq!(settings.string("mail.host"), "");
    assert!(!settings.stored("mail.host"));
    app.assert_database_has("settings", json!({ "key": "tripay.mode", "group": "gateway:tripay" }))
        .await;
    Ok(())
}
