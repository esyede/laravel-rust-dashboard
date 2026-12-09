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
        .assert_see("Identity verification (KYC)");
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
