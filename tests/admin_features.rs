use app::models::{Admin, Setting, User};
use app::services::settings::Settings;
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
async fn the_features_page_lists_every_group_with_its_state(app: Application) -> laravel::Result<()> {
    let admin = root().await?;
    app.get("/admin/features")
        .acting_as(&admin)
        .await
        .assert_ok()
        .assert_see(r#"data-feature-group="team""#)
        .assert_see(r#"data-feature-group="admin""#)
        .assert_see(r#"id="feature-kyc""#)
        .assert_see(r#"data-feature-settings="kyc""#)
        .assert_see("This feature may be legally required")
        .assert_see("Identity verification (KYC)");
    Ok(())
}

#[laravel::test]
async fn only_high_impact_feature_changes_display_a_confirmation(app: Application) -> laravel::Result<()> {
    let admin = root().await?;
    for (feature, enabled, confirmation) in [
        ("mcp", "true", "Connected clients will lose access"),
        ("mcp", "false", "Clients with valid MCP tokens"),
        ("api", "true", "Team API requests will stop working"),
        ("banners", "false", r#"data-feature-confirm="""#),
    ] {
        app.patch(format!("/admin/features/{feature}"))
            .acting_as(&admin)
            .header("HX-Request", "true")
            .form([("enabled", enabled)])
            .await
            .assert_ok()
            .assert_see(confirmation);
    }
    Ok(())
}

#[laravel::test]
async fn switching_a_feature_off_closes_its_routes_and_logs_it(app: Application) -> laravel::Result<()> {
    let admin = root().await?;
    let member = create!(User {
        name: "Mia",
        email: "mia@example.com",
        locale: "en",
        terms_accepted_at: laravel::now()
    })
    .await?;
    app.get("/notifications").acting_as(&member).await.assert_ok();

    app.patch("/admin/features/notifications")
        .acting_as(&admin)
        .header("HX-Request", "true")
        .form([("enabled", "false")])
        .await
        .assert_ok()
        .assert_header(
            "HX-Trigger",
            r#"{"toast":{"type":"success","message":"Feature switched off."}}"#,
        )
        .assert_header("HX-Trigger-After-Swap", "admin-features-changed")
        .assert_see(r#"id="feature-notifications""#);
    assert!(!Settings::load().await?.feature("notifications"));
    app.assert_database_has(
        "activity_logs",
        json!({ "action": "admin.feature_toggled", "actor_id": admin.id }),
    )
    .await;
    app.get("/notifications").acting_as(&member).await.assert_not_found();

    app.patch("/admin/features/notifications")
        .acting_as(&admin)
        .form([("enabled", "true")])
        .await
        .assert_redirect_to("/admin/features")
        .assert_session_has("flash.success", "ui.features.enabled");
    app.get("/notifications").acting_as(&member).await.assert_ok();

    app.patch("/admin/features/nope")
        .acting_as(&admin)
        .form([("enabled", "true")])
        .await
        .assert_not_found();
    Ok(())
}

#[laravel::test]
async fn the_sidebar_refresh_reflects_a_feature_switch(app: Application) -> laravel::Result<()> {
    let admin = root().await?;
    app.get("/admin/features")
        .acting_as(&admin)
        .await
        .assert_ok()
        .assert_see(r#"hx-get="/admin/features/sidebar""#);

    for enabled in ["true", "false"] {
        app.patch("/admin/features/mcp")
            .acting_as(&admin)
            .header("HX-Request", "true")
            .form([("enabled", enabled)])
            .await
            .assert_ok()
            .assert_header("HX-Trigger-After-Swap", "admin-features-changed");
        let sidebar = app.get("/admin/features/sidebar").acting_as(&admin).await;
        sidebar
            .assert_ok()
            .assert_see(r#"href="/admin/features" aria-current="page""#);
        if enabled == "true" {
            sidebar.assert_see(r#"href="/admin/mcp""#);
        } else {
            sidebar.assert_dont_see(r#"href="/admin/mcp""#);
        }
    }
    Ok(())
}

#[laravel::test]
async fn feature_settings_are_validated_and_saved(app: Application) -> laravel::Result<()> {
    let admin = root().await?;
    app.get("/admin/features/kyc/settings")
        .acting_as(&admin)
        .header("HX-Request", "true")
        .await
        .assert_ok()
        .assert_see(r#"data-feature-settings-form="kyc""#)
        .assert_see(r#"name="settings[kyc__max_upload_mb]""#)
        .assert_dont_see("<html");
    app.get("/admin/features/email_change/settings")
        .acting_as(&admin)
        .await
        .assert_not_found();

    app.patch("/admin/features/kyc/settings")
        .acting_as(&admin)
        .header("HX-Request", "true")
        .form([("settings[kyc__max_upload_mb]", "9")])
        .await
        .assert_status(422)
        .assert_see("has-error");
    assert!(Setting::all().await?.is_empty());

    app.patch("/admin/features/turnstile/settings")
        .acting_as(&admin)
        .form([
            ("settings[turnstile__site_key]", "0x4AAA"),
            ("settings[turnstile__secret_key]", "0x4secret"),
        ])
        .await
        .assert_redirect_to("/admin/features")
        .assert_session_has("flash.success", "ui.features.settings_saved");
    let settings = Settings::load().await?;
    assert_eq!(settings.string("turnstile.site_key"), "0x4AAA");
    assert_eq!(settings.string("turnstile.secret_key"), "0x4secret");
    app.assert_database_has(
        "activity_logs",
        json!({ "action": "admin.feature_settings_changed", "actor_id": admin.id }),
    )
    .await;
    Ok(())
}
