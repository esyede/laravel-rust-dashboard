use app::services::mail;
use laravel::testing::prelude::*;

fn app_with_dev_mail() -> Application {
    app::testing::configure().with_env("MAIL_MAILER", "dev").create()
}

#[laravel::test(app = app_with_dev_mail)]
async fn the_dev_mailer_stores_the_html(_app: Application) -> laravel::Result<()> {
    let to = format!("dev-{}@example.com", std::process::id());
    mail::send(
        "auth.magic_link",
        "en",
        &to,
        &[("link", "https://example.test/login/magic/abc".into())],
    )
    .await?;

    let dir = laravel::config().app.storage_path("mail");
    let slug = to.replace(['@', '.'], "-");
    let stored = std::fs::read_dir(&dir)?
        .filter_map(Result::ok)
        .find(|entry| entry.file_name().to_string_lossy().contains(&slug))
        .expect("mail stored");
    let html = std::fs::read_to_string(stored.path())?;
    std::fs::remove_file(stored.path())?;

    assert!(html.contains("https://example.test/login/magic/abc"));
    Ok(())
}
