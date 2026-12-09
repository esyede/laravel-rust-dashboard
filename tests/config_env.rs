use laravel::config::database::Source;
use laravel::config::filesystems::DiskConfig;
use laravel::testing::prelude::*;

/// A deployment configured with the older variable names, and none of the
/// current ones.
fn older_names() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("DATABASE_URL", ""),
            ("DB_MAX_CONNECTIONS", ""),
            ("DB_CONNECTION", "postgres"),
            ("DB_HOST", "db.internal"),
            ("DB_PORT", "5433"),
            ("DB_DATABASE", "app"),
            ("DB_USERNAME", "app"),
            ("DB_PASSWORD", "p@ss word"),
            ("DB_SSLMODE", "require"),
            ("DB_MAX_OPEN_CONNS", "25"),
            ("SESSION_SECURE_COOKIE", ""),
            ("SESSION_SECURE", "true"),
            ("SERVER_HOST", ""),
            ("SERVER_PORT", ""),
            ("APP_HOST", "0.0.0.0"),
            ("APP_PORT", "3000"),
            ("MAIL_MAILER", ""),
            ("MAIL_DRIVER", "dev"),
            ("AWS_ACCESS_KEY_ID", "key"),
            ("AWS_SECRET_ACCESS_KEY", ""),
            ("AWS_ACCESS_KEY_SECRET", "secret"),
            ("AWS_DEFAULT_REGION", ""),
            ("AWS_REGION", "auto"),
            ("AWS_USE_PATH_STYLE_ENDPOINT", ""),
            ("AWS_USE_PATH_STYLE", "true"),
        ])
        .create()
}

#[laravel::test(app = older_names)]
async fn older_variable_names_still_configure_the_app(app: Application) {
    let config = app.config();

    let connection = &config.database.connections["postgres"];
    assert!(matches!(
        &connection.source,
        Source::Url(url) if url == "postgres://app:p%40ss%20word@db.internal:5433/app?sslmode=require"
    ));
    assert_eq!(connection.max_connections, 25);
    assert_eq!(config.session.secure, Some(true));
    assert_eq!(config.server.host, "0.0.0.0");
    assert_eq!(config.server.port, 3000);
    assert_eq!(config.mail.default, "dev");

    let Some(DiskConfig::S3(disk)) = config.filesystems.disks.get("s3") else {
        panic!("no s3 disk");
    };
    assert_eq!(disk.region, "auto");
    assert!(disk.path_style);
    assert_eq!(disk.credentials.as_ref().map(|c| c.secret_key.as_str()), Some("secret"));
}

fn current_names() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("DATABASE_URL", "sqlite::memory:"),
            ("DB_CONNECTION", "sqlite"),
            ("DB_HOST", "ignored.internal"),
            ("SERVER_PORT", "8000"),
            ("APP_PORT", "3000"),
            ("MAIL_MAILER", "log"),
            ("MAIL_DRIVER", "dev"),
        ])
        .create()
}

#[laravel::test(app = current_names)]
async fn current_names_win_over_older_ones(app: Application) {
    let config = app.config();

    assert!(matches!(&config.database.connections["sqlite"].source, Source::Url(url) if url == "sqlite::memory:"));
    assert_eq!(config.server.port, 8000);
    assert_eq!(config.mail.default, "log");
}

#[laravel::test]
async fn assets_are_versioned_from_the_base_path(_app: Application) {
    let url = app::support::view::asset_url("/ui/app.css");

    assert!(url.starts_with("/ui/app.css?v="), "{url}");
    assert_eq!(app::support::view::asset_url("/ui/missing.css"), "/ui/missing.css");
}
