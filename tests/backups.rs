use std::io::Write;
use std::path::{Path, PathBuf};

use app::models::{Admin, Banner, User};
use app::services::{backup, backup_crypt, instances, settings};
use laravel::crypt::Encrypter;
use laravel::model::create;
use laravel::storage;
use laravel::testing::prelude::*;

const PREVIOUS_KEY: &str = "base64:AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=";

fn with_a_previous_key() -> Application {
    app::testing::configure()
        .with_env("APP_PREVIOUS_KEYS", PREVIOUS_KEY)
        .create()
}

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

async fn member(email: &str) -> laravel::Result<User> {
    create!(User {
        name: "Taylor",
        email: email,
        locale: "en",
        terms_accepted_at: laravel::now()
    })
    .await
}

/// Runs a backup and copies the archive as stored into `dir`.
async fn stored_backup(dir: &Path) -> laravel::Result<PathBuf> {
    let name = backup::run().await?.expect("ran").name;
    Ok(backup::fetch(&name, dir).await?.expect("stored"))
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|window| window == needle)
}

/// The archive as it was stored before archives were sealed: a plain zip
/// whose manifest says format 3.
fn legacy_zip(sealed: &Path, dir: &Path) -> laravel::Result<PathBuf> {
    let zip = backup::open(sealed, dir, false)?;
    let mut source = zip::ZipArchive::new(std::fs::File::open(&zip)?).expect("a zip");
    let mut manifest: serde_json::Value =
        serde_json::from_reader(source.by_name("manifest.json").expect("a manifest"))?;
    manifest["format"] = 3.into();
    let path = dir.join("legacy.zip");
    let mut legacy = zip::ZipWriter::new(std::fs::File::create(&path)?);
    for i in 0..source.len() {
        let entry = source.by_index_raw(i).expect("an entry");
        if entry.name().is_ok_and(|name| name != "manifest.json") {
            legacy.raw_copy_file(entry).expect("copied");
        }
    }
    legacy
        .start_file("manifest.json", zip::write::SimpleFileOptions::default())
        .expect("started");
    legacy.write_all(manifest.to_string().as_bytes())?;
    legacy.finish().expect("finished");
    Ok(path)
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

    let restored = backup::restore(&zip, true).await?.expect("restored");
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
    assert!(zip.starts_with("PK\u{3}\u{4}") && zip.contains("manifest.json") && zip.contains("PK\u{5}\u{6}"));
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
async fn the_stored_archive_is_sealed_and_restores(_app: Application) -> laravel::Result<()> {
    storage::fake("local")?;
    enable().await?;
    let user = member("sealed@example.com").await?;
    let result = backup::run().await?.expect("ran");

    let stored = storage::get(&format!("backups/{}", result.name)).await?.to_vec();
    assert!(stored.starts_with(backup_crypt::MAGIC));
    assert!(!contains(&stored, b"sealed@example.com"));
    assert!(!contains(&stored, b"manifest.json"));

    let work = backup::WorkDir::new("test-sealed")?;
    let copy = backup::fetch(&result.name, work.path()).await?.expect("stored");
    User::query().filter(User::id.eq(user.id)).delete().await?;
    let restored = backup::restore(&copy, false).await?.expect("restored");
    assert_eq!(restored.tables.get("users"), Some(&1));
    assert_eq!(
        User::find(user.id).await?.expect("user is back").email,
        "sealed@example.com"
    );
    Ok(())
}

#[laravel::test]
async fn a_changed_or_cut_archive_is_refused_before_the_database(_app: Application) -> laravel::Result<()> {
    storage::fake("local")?;
    enable().await?;
    let user = member("tamper@example.com").await?;
    let work = backup::WorkDir::new("test-tamper")?;
    let stored = stored_backup(work.path()).await?;
    User::query().filter(User::id.eq(user.id)).delete().await?;
    let bytes = std::fs::read(&stored)?;

    let mut flipped = bytes.clone();
    flipped[bytes.len() / 2] ^= 1;
    std::fs::write(&stored, &flipped)?;
    assert!(backup::restore(&stored, false).await.is_err());
    assert!(User::find(user.id).await?.is_none(), "nothing was restored");

    std::fs::write(&stored, &bytes[..bytes.len() - 10])?;
    assert!(backup::restore(&stored, true).await.is_err());
    std::fs::write(&stored, &bytes[..15])?;
    assert!(backup::restore(&stored, true).await.is_err());
    assert!(User::find(user.id).await?.is_none(), "nothing was restored");
    Ok(())
}

#[laravel::test]
async fn chunks_open_whole_and_in_order_only(_app: Application) -> laravel::Result<()> {
    const CHUNK: usize = 64 * 1024;
    let work = backup::WorkDir::new("test-chunks")?;
    let (plain, sealed, opened) = (
        work.path().join("plain"),
        work.path().join("sealed"),
        work.path().join("opened"),
    );
    let data: Vec<u8> = (0..2 * CHUNK).map(|i| (i % 251) as u8).collect();
    std::fs::write(&plain, &data)?;
    backup_crypt::seal(&plain, &sealed, &backup_crypt::current_key()?)?;
    let bytes = std::fs::read(&sealed)?;
    assert_eq!(bytes.len(), 15 + 2 * (CHUNK + 16) + 16, "an empty final chunk");
    backup_crypt::open(&sealed, &opened)?;
    assert_eq!(std::fs::read(&opened)?, data);

    let first = 15..15 + CHUNK + 16;
    let second = first.end..first.end + CHUNK + 16;
    let mut swapped = bytes[..15].to_vec();
    swapped.extend_from_slice(&bytes[second.clone()]);
    swapped.extend_from_slice(&bytes[first]);
    swapped.extend_from_slice(&bytes[second.end..]);
    std::fs::write(&sealed, &swapped)?;
    assert!(backup_crypt::open(&sealed, &opened).is_err(), "reordered");

    std::fs::write(&sealed, &bytes[..second.end])?;
    assert!(backup_crypt::open(&sealed, &opened).is_err(), "the final chunk is gone");
    Ok(())
}

#[laravel::test]
async fn a_plain_zip_restores_only_when_allowed_and_still_downloads(app: Application) -> laravel::Result<()> {
    storage::fake("local")?;
    enable().await?;
    let user = member("legacy@example.com").await?;
    let work = backup::WorkDir::new("test-legacy")?;
    let legacy = legacy_zip(&stored_backup(work.path()).await?, work.path())?;
    User::query().filter(User::id.eq(user.id)).delete().await?;

    assert!(backup::restore(&legacy, false).await.is_err());
    assert!(User::find(user.id).await?.is_none());
    backup::restore(&legacy, true).await?.expect("restored");
    assert!(User::find(user.id).await?.is_some());

    let name = "backup-20200101-000000.zip";
    storage::put(&format!("backups/{name}"), std::fs::read(&legacy)?).await?;
    let download = app
        .get(format!("/admin/backups/{name}/download"))
        .acting_as(&admin().await?)
        .await;
    download.assert_ok().assert_download(name);
    let zip = download.text();
    assert!(zip.starts_with("PK\u{3}\u{4}") && zip.contains("manifest.json") && zip.contains("PK\u{5}\u{6}"));
    Ok(())
}

#[laravel::test(app = with_a_previous_key)]
async fn an_archive_sealed_with_a_previous_key_restores(_app: Application) -> laravel::Result<()> {
    storage::fake("local")?;
    enable().await?;
    let user = member("rotated@example.com").await?;
    let work = backup::WorkDir::new("test-rotated")?;
    let zip = backup::open(&stored_backup(work.path()).await?, work.path(), false)?;
    let previous = Encrypter::new(PREVIOUS_KEY, laravel::config().app.cipher)?;
    let sealed = work.path().join("previous.zip");
    backup_crypt::seal(&zip, &sealed, previous.key())?;
    User::query().filter(User::id.eq(user.id)).delete().await?;

    backup::restore(&sealed, false).await?.expect("restored");
    assert!(User::find(user.id).await?.is_some());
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
        app.scope(app::services::settings::Settings::load)
            .await?
            .string("gdrive.refresh_token")
            .is_empty()
    );
    Ok(())
}

async fn banner(bytes: &[u8]) -> laravel::Result<()> {
    storage::put("banners/aa.img", bytes.to_vec()).await?;
    create!(Banner {
        title: "Hello",
        image_file: "aa.img",
        image_mime: "image/png",
        is_active: true
    })
    .await?;
    Ok(())
}

/// The blob key the stored index of `name` lists for the banner.
async fn banner_blob(name: &str) -> laravel::Result<String> {
    let index = storage::get(&format!("backups/{}.json", name.trim_end_matches(".zip"))).await?;
    let index: serde_json::Value = serde_json::from_slice(&index)?;
    let hash = index["files"]["banners/aa.img"].as_str().expect("listed").to_string();
    Ok(format!("backups/blobs/{hash}"))
}

#[laravel::test]
async fn a_run_cut_short_does_not_leave_its_uploads_unstored(_app: Application) -> laravel::Result<()> {
    storage::fake("local")?;
    enable().await?;
    banner(b"banner-bytes").await?;
    let first = backup::run().await?.expect("ran").name;
    let blob = banner_blob(&first).await?;
    // What a run stopped after writing its index leaves: no archive, no blob.
    storage::delete(&format!("backups/{first}")).await?;
    storage::delete(&blob).await?;

    let second = backup::run().await?.expect("ran");
    assert_eq!(second.stored, 1);
    assert!(storage::exists(&blob).await?);
    Ok(())
}

#[laravel::test]
async fn a_damaged_upload_copy_stops_the_restore_before_the_database(_app: Application) -> laravel::Result<()> {
    storage::fake("local")?;
    enable().await?;
    banner(b"banner-bytes").await?;
    let user = member("blob@example.com").await?;
    let work = backup::WorkDir::new("test-blob")?;
    let stored = stored_backup(work.path()).await?;
    let name = stored
        .file_name()
        .and_then(|name| name.to_str())
        .expect("a name")
        .to_string();
    storage::put(&banner_blob(&name).await?, b"something else".to_vec()).await?;
    User::query().filter(User::id.eq(user.id)).delete().await?;

    assert!(backup::restore(&stored, false).await.is_err());
    assert!(User::find(user.id).await?.is_none(), "nothing was restored");
    Ok(())
}

#[laravel::test]
async fn ids_handed_out_after_the_backup_are_not_handed_out_again(_app: Application) -> laravel::Result<()> {
    storage::fake("local")?;
    enable().await?;
    member("kept@example.com").await?;
    let work = backup::WorkDir::new("test-ids")?;
    let stored = stored_backup(work.path()).await?;
    let later = member("later@example.com").await?;

    backup::restore(&stored, false).await?.expect("restored");
    assert!(User::find(later.id).await?.is_none());
    let fresh = member("fresh@example.com").await?;
    assert!(
        fresh.id > later.id,
        "a session of {} must not sign in to {}",
        later.id,
        fresh.id
    );
    Ok(())
}

#[laravel::test]
async fn uploads_added_after_the_backup_go_with_their_rows(_app: Application) -> laravel::Result<()> {
    storage::fake("local")?;
    enable().await?;
    let work = backup::WorkDir::new("test-orphans")?;
    let stored = stored_backup(work.path()).await?;
    banner(b"added later").await?;
    storage::put("kyc/0123abcd.bin", b"sealed document".to_vec()).await?;

    backup::restore(&stored, false).await?.expect("restored");
    assert!(storage::missing("banners/aa.img").await?);
    assert!(storage::missing("kyc/0123abcd.bin").await?);
    Ok(())
}

#[laravel::test]
async fn scoped_operators_are_limited_to_their_work(app: Application) -> laravel::Result<()> {
    enable().await?;
    let reviewer = create!(Admin {
        email: "reviewer@example.com",
        access_role: "kyc"
    })
    .await?;
    let backup_operator = create!(Admin {
        email: "backups@example.com",
        access_role: "backup"
    })
    .await?;

    app.get("/admin/backups").acting_as(&reviewer).await.assert_status(403);
    app.get("/admin/settings").acting_as(&reviewer).await.assert_status(403);
    app.get("/admin/dashboard")
        .acting_as(&backup_operator)
        .await
        .assert_redirect_to("/admin/backups");
    app.get("/admin/backups").acting_as(&backup_operator).await.assert_ok();
    app.delete("/admin/backups/backup-20261216-000000.zip")
        .acting_as(&backup_operator)
        .await
        .assert_status(403);
    Ok(())
}

#[laravel::test]
async fn backup_health_tracks_completion_failure_and_staleness(app: Application) -> laravel::Result<()> {
    use app::services::admin_alerts;
    use laravel::time::ToSpan;

    let root = admin().await?;
    let mail = laravel::mail::fake();
    enable().await?;
    storage::fake("local")?;
    assert!(backup::health_issue().await?.is_some());
    backup::run().await?.expect("backup");
    assert_eq!(backup::health_issue().await?, None);

    settings::update(&[("backup.disk".into(), "s3".into())]).await?.ok();
    assert!(backup::run().await.is_err());
    assert_eq!(backup::health_issue().await?, Some("the latest backup failed"));
    assert!(admin_alerts::check().await?.contains(&admin_alerts::kind::BACKUP));
    mail.assert_sent_where::<laravel::mail::Message>(|message| {
        message.has_to(&root.email) && message.subject().contains("Backup needs attention")
    });

    settings::update(&[("backup.disk".into(), "local".into())]).await?.ok();
    backup::run().await?.expect("backup after failure");
    assert_eq!(backup::health_issue().await?, None);
    app.travel(31.hours());
    assert_eq!(
        backup::health_issue().await?,
        Some("the latest complete backup is too old")
    );
    Ok(())
}

#[laravel::test]
async fn restore_invalidates_old_links_and_sessions(app: Application) -> laravel::Result<()> {
    storage::fake("local")?;
    enable().await?;
    let admin = admin().await?;
    let user = member("member@saas.test").await?;
    let old_link = app::services::auth::request_magic_link(&user.email).await?;
    app.get("/admin/dashboard")
        .with_session(json!({ "admin_id": admin.id }))
        .await
        .assert_ok();
    let result = backup::run().await?.unwrap();
    let work = backup::WorkDir::new("credentials")?;
    let archive = backup::fetch(&result.name, work.path()).await?.unwrap();
    backup::restore(&archive, false).await?.unwrap();

    assert!(app::services::auth::preview(&old_link).await?.is_none());
    assert!(backup::session_epoch().await?.is_some());
    app.get("/admin/dashboard")
        .with_session(json!({ "admin_id": admin.id }))
        .await
        .assert_redirect_to("/admin/login");
    Ok(())
}
