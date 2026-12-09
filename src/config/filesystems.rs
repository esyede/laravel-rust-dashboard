use laravel::config::filesystems::{DiskConfig, Filesystems, S3Credentials};
use laravel::config::{self, Env};

/// The `s3` uploads disk also reads the older `AWS_ACCESS_KEY_SECRET`,
/// `AWS_REGION` and `AWS_USE_PATH_STYLE` when the standard names are unset.
#[config::section]
fn filesystems(env: &Env) -> Filesystems {
    let mut filesystems = Filesystems::from_env(env);
    if let Some(DiskConfig::S3(disk)) = filesystems.disks.get_mut("s3") {
        if env.get::<String>("AWS_DEFAULT_REGION").is_none()
            && let Some(region) = env.get("AWS_REGION")
        {
            disk.region = region;
        }
        if env.get::<String>("AWS_USE_PATH_STYLE_ENDPOINT").is_none()
            && let Some(path_style) = env.get("AWS_USE_PATH_STYLE")
        {
            disk.path_style = path_style;
        }
        if disk.credentials.is_none()
            && let (Some(access_key), Some(secret_key)) =
                (env.get("AWS_ACCESS_KEY_ID"), env.get("AWS_ACCESS_KEY_SECRET"))
        {
            disk.credentials = Some(S3Credentials {
                access_key,
                secret_key,
                session_token: env.get("AWS_SESSION_TOKEN"),
            });
        }
    }
    filesystems
}
