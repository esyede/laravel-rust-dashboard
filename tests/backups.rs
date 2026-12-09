use app::models::{Admin, Banner, User};
use app::services::{backup, instances, settings};
use laravel::model::create;
use laravel::storage;
use laravel::testing::prelude::*;

async fn admin() -> laravel::Result<Admin> {
    create!(Admin {
        name: "Root",
        email: "root@example.com",
        locale: "en",
        totp_confirmed_at: laravel::now()
    })
    .await
}

async fn enable() -> laravel::Result<()> {
    settings::update(&[
        ("features.backup".into(), "true".into()),
        ("backup.keep".into(), "2".into()),
    ])
    .await?
    .ok();
    Ok(())
}

#[laravel::test]
async fn a_backup_restores_the_database_and_uploads(_app: Application) -> laravel::Result<()> {
    storage::fake("local")?;
    enable().await?;
    let user = create!(User {
        name: "Taylor",
        email: "taylor@example.com",
        locale: "en",
        terms_accepted_at: laravel::now()
    })
    .await?;
    storage::put("banners/aa.img", b"banner-bytes".to_vec()).await?;
    create!(Banner {
        title: "Hello",
        image_file: "aa.img",
        image_mime: "image/png",
        is_active: true
    })
    .await?;

    let result = backup::run().await?.expect("ran");
    assert_eq!((result.uploads, result.stored, result.missing), (1, 1, 0));
    let archives = backup::list().await?;
    assert_eq!(archives.len(), 1);
    assert!(storage::exists(&format!("backups/{}", result.name)).await?);

    let work = backup::WorkDir::new("test-export")?;
    let zip = work.path().join(&result.name);
    backup::export(&result.name, &zip).await?.expect("exported");
    User::query().filter(User::id.eq(user.id)).delete().await?;
    storage::delete("banners/aa.img").await?;

    let restored = backup::restore(&zip).await?.expect("restored");
    assert_eq!(restored.uploads, 1);
    assert_eq!(restored.tables.get("users"), Some(&1));
    let back = User::find(user.id).await?.expect("user is back");
    assert_eq!(back.email, "taylor@example.com");
    assert_eq!(
        back.terms_accepted_at.map(|at| at.as_second()),
        user.terms_accepted_at.map(|at| at.as_second())
    );
    assert_eq!(storage::get("banners/aa.img").await?.to_vec(), b"banner-bytes".to_vec());
    Ok(())
}

#[laravel::test]
async fn admins_run_download_and_delete_backups(app: Application) -> laravel::Result<()> {
    storage::fake("local")?;
    enable().await?;
    backup::INLINE.store(true, std::sync::atomic::Ordering::Relaxed);
    let admin = admin().await?;
    app.get("/admin/backups")
        .acting_as(&admin)
        .await
        .assert_ok()
        .assert_see("data-backup-key")
        .assert_see(r#"data-backup-disk="local""#);

    app.post("/admin/backups")
        .acting_as(&admin)
        .await
        .assert_redirect_to("/admin/backups")
        .assert_session_has("flash.success", "admin.backups.started");
    let name = backup::list().await?.remove(0).name;
    app.get("/admin/backups")
        .acting_as(&admin)
        .await
        .assert_see(&format!(r#"data-backup="{name}""#));
    app.assert_database_has("activity_logs", serde_json::json!({ "action": "admin.backup_started" }))
        .await;

    let download = app
        .get(format!("/admin/backups/{name}/download"))
        .acting_as(&admin)
        .await;
    download.assert_ok().assert_download(&name).assert_nothing_reported();
    let zip = download.text();
    assert!(zip.starts_with("PK") && zip.contains("manifest.json"));
    app.get("/admin/backups/backup-20200101-000000.zip/download")
        .acting_as(&admin)
        .await
        .assert_not_found();

    app.delete(format!("/admin/backups/{name}"))
        .acting_as(&admin)
        .await
        .assert_redirect_to("/admin/backups")
        .assert_session_has("flash.success", "admin.backups.deleted");
    assert!(backup::list().await?.is_empty());
    app.delete(format!("/admin/backups/{name}"))
        .acting_as(&admin)
        .await
        .assert_not_found();
    Ok(())
}

#[laravel::test]
async fn the_backup_lock_is_held_in_the_database(_app: Application) -> laravel::Result<()> {
    storage::fake("local")?;
    enable().await?;
    let held = laravel::cache::store("database")?.lock("backup:running", 1.minutes());
    assert!(held.acquire().await?);
    assert!(backup::running().await?);
    assert!(matches!(backup::run().await?, Err(backup::Error::Running)));
    held.release().await?;
    assert!(!backup::running().await?);
    Ok(())
}

#[laravel::test]
async fn a_server_announces_itself_until_it_stops(app: Application) -> laravel::Result<()> {
    assert!(instances::running().await?.is_empty());
    app.tick("instances:beat").await?;
    app.tick("instances:beat").await?;
    assert_eq!(instances::running().await?.len(), 1);
    app.tick("instances:withdraw").await?;
    assert!(instances::running().await?.is_empty());
    Ok(())
}

#[laravel::test]
async fn backups_need_the_feature(app: Application) -> laravel::Result<()> {
    let admin = admin().await?;
    app.get("/admin/backups").acting_as(&admin).await.assert_not_found();
    Ok(())
}

#[laravel::test]
async fn the_backup_wizard_tests_disks_and_saves(app: Application) -> laravel::Result<()> {
    storage::fake("local")?;
    let admin = admin().await?;
    app.get("/admin/features/backup/settings")
        .acting_as(&admin)
        .header("HX-Request", "true")
        .await
        .assert_ok()
        .assert_see("backup-wizard")
        .assert_see(r#"data-disk-choice="gdrive""#)
        .assert_see("data-gdrive-setup");

    app.post("/admin/features/backup/test/local")
        .acting_as(&admin)
        .await
        .assert_ok()
        .assert_see(r#"data-test-result="ok""#);
    app.post("/admin/features/backup/test/s3")
        .acting_as(&admin)
        .await
        .assert_see("Fill in the access key, secret and bucket first.");
    app.post("/admin/features/backup/test/gdrive")
        .acting_as(&admin)
        .await
        .assert_see("Connect Google Drive first.");
    app.post("/admin/features/backup/test/ftp")
        .acting_as(&admin)
        .await
        .assert_not_found();

    app.post("/admin/features/backup/gdrive-client")
        .acting_as(&admin)
        .header("HX-Request", "true")
        .form([("settings[gdrive__oauth_client_id]", "id.apps.googleusercontent.com")])
        .await
        .assert_ok()
        .assert_see("data-gdrive-client-saved")
        .assert_see("data-gdrive-open");

    let connect = app.get("/admin/settings/gdrive/connect").acting_as(&admin).await;
    connect
        .assert_status(302)
        .assert_header_contains("location", "accounts.google.com");
    let pasted = "http://127.0.0.1/?state=wrong&code=abc&scope=x";
    app.post("/admin/settings/gdrive/verify")
        .acting_as(&admin)
        .header("HX-Request", "true")
        .form([("gdrive_url", pasted)])
        .await
        .assert_status(422)
        .assert_see("data-gdrive-error");

    app.patch("/admin/features/backup/settings")
        .acting_as(&admin)
        .form([("settings[backup__disk]", "local"), ("settings[backup__keep]", "3")])
        .await
        .assert_redirect_to("/admin/features")
        .assert_session_has("flash.success", "ui.features.settings_saved");
    assert_eq!(app::services::settings::Settings::load().await?.int("backup.keep"), 3);
    Ok(())
}

#[laravel::test]
async fn admins_connect_google_drive_with_the_pasted_address(app: Application) -> laravel::Result<()> {
    use laravel::http::client;
    let admin = admin().await?;
    settings::update(&[("gdrive.oauth_client_id".into(), "id.apps.googleusercontent.com".into())])
        .await?
        .ok();
    let _http = client::fake()
        .with(
            "oauth2.googleapis.com/token",
            serde_json::json!({ "access_token": "at", "refresh_token": "rt", "expires_in": 3600 }),
        )
        .with(
            "www.googleapis.com/drive/v3/files*",
            serde_json::json!({ "files": [{ "id": "F1", "name": "x" }] }),
        );

    app.get("/admin/settings/gdrive/connect")
        .acting_as(&admin)
        .await
        .assert_status(302);
    let state = "s1";
    app.post("/admin/settings/gdrive/verify")
        .acting_as(&admin)
        .with_session(serde_json::json!({ "gdrive_state": state, "gdrive_verifier": "v1" }))
        .form([(
            "gdrive_url",
            format!("http://127.0.0.1/?state={state}&code=abc&scope=x"),
        )])
        .await
        .assert_redirect_to("/admin/features")
        .assert_session_has("flash.success", "ui.features.gdrive_done");
    let saved = app::services::settings::Settings::load().await?;
    assert_eq!(saved.string("gdrive.folder_id"), "F1");
    assert_eq!(saved.string("backup.disk"), "gdrive");
    assert!(saved.feature("backup"));

    app.post("/admin/settings/gdrive/disconnect")
        .acting_as(&admin)
        .await
        .assert_session_has("flash.success", "ui.features.gdrive_disconnected");
    assert!(
        app::services::settings::Settings::load()
            .await?
            .string("gdrive.refresh_token")
            .is_empty()
    );
    Ok(())
}
