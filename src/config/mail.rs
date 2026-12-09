use laravel::config::mail::Mail;
use laravel::config::{self, Env};

/// `MAIL_DRIVER` is the older name of `MAIL_MAILER`.
#[config::section]
fn mail(env: &Env) -> Mail {
    let mut mail = Mail::from_env(env);
    if env.get::<String>("MAIL_MAILER").is_none()
        && let Some(driver) = env.get("MAIL_DRIVER")
    {
        mail.default = driver;
    }
    mail
}
