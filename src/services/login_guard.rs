//! Bot and abuse protection of the member login form. Every number is a
//! setting (Settings › Login protection).

use laravel::cache;
use laravel::prelude::*;
use laravel::rate_limit::{self, Limit, TooManyAttempts};

use crate::config::site::Site;
use crate::services::settings::Settings;

/// The hidden trap field: people never fill it, form-filling bots do.
pub const HONEYPOT_FIELD: &str = "contact_fax";
const FORM_STAMP_KEY: &str = "login.form_at";

#[derive(Clone, Copy, Debug)]
pub enum MailForm {
    Login,
    Signup,
}

impl MailForm {
    fn prefix(self) -> &'static str {
        match self {
            Self::Login => "login",
            Self::Signup => "signup",
        }
    }

    fn daily_cap(self, settings: &Settings) -> i64 {
        settings.int(match self {
            Self::Login => "login.daily_cap",
            Self::Signup => "login.signup_daily_cap",
        })
    }

    fn daily_key(self) -> String {
        format!("{}-mail:count:{}", self.prefix(), laravel::now().strftime("%Y-%m-%d"))
    }
}

pub fn bot_checks() -> bool {
    laravel::config().section::<Site>().bot_checks
}

/// Remembers when the form was shown, for the timing check.
pub fn stamp_form(session: &Session) {
    session.put(FORM_STAMP_KEY, laravel::now().timestamp().as_second());
}

/// A person needs a moment to type an address; an instant POST is a bot.
pub fn posted_too_fast(session: &Session, settings: &Settings) -> bool {
    let least = settings.int("login.min_fill_seconds");
    if least <= 0 || !bot_checks() {
        return false;
    }
    match session.get::<i64>(FORM_STAMP_KEY) {
        Some(shown) => laravel::now().timestamp().as_second() - shown < least,
        None => true,
    }
}

/// The admin login's own buckets, so traffic on the open member login never
/// blocks an admin. The address bucket is per IP: someone elsewhere cannot
/// keep an admin's address throttled; the hourly cap still stops floods.
pub async fn throttle_admin(email: &str, ip: &str) -> laravel::Result<Result<(), TooManyAttempts>> {
    let settings = Settings::load().await?;
    let size = |key: &str| settings.int(key).clamp(1, u32::MAX as i64) as u32;
    let (email_ip, email_hour, ip_10m) = (
        size("login.admin_email_ip_10m"),
        size("login.admin_email_hour"),
        size("login.admin_ip_10m"),
    );
    // The size is part of the key, so a changed setting starts fresh buckets.
    for (key, limit) in [
        (
            format!("admin-login:email-ip:{email_ip}:{email}|{ip}"),
            Limit::per(email_ip, 10.minutes()),
        ),
        (
            format!("admin-login:email:{email_hour}:{email}"),
            Limit::per_hour(email_hour),
        ),
        (
            format!("admin-login:ip:{ip_10m}:{ip}"),
            Limit::per(ip_10m, 10.minutes()),
        ),
    ] {
        if let Err(throttled) = rate_limit::attempt(&key, limit).await? {
            return Ok(Err(throttled));
        }
    }
    Ok(Ok(()))
}

/// Per-address and per-IP buckets. The size is part of the key, so a
/// changed setting starts fresh buckets at once.
pub async fn throttle(
    form: MailForm,
    email: &str,
    ip: &str,
    settings: &Settings,
) -> laravel::Result<Result<(), TooManyAttempts>> {
    let prefix = match form {
        MailForm::Login => "",
        MailForm::Signup => "signup:",
    };
    let sized = |key: &str| {
        let n = settings.int(key).clamp(1, u32::MAX as i64) as u32;
        (n, format!("{prefix}{key}:{n}:"))
    };
    let (email_10m, k1) = sized("login.limit_email_10m");
    let (email_hour, k2) = sized("login.limit_email_hour");
    let (email_day, k3) = sized("login.limit_email_day");
    let (ip_10m, k4) = sized("login.limit_ip_10m");
    let (ip_day, k5) = sized("login.limit_ip_day");

    for (key, limit) in [
        (format!("{k1}{email}"), Limit::per(email_10m, 10.minutes())),
        (format!("{k2}{email}"), Limit::per_hour(email_hour)),
        (format!("{k3}{email}"), Limit::per_day(email_day)),
        (format!("{k4}{ip}"), Limit::per(ip_10m, 10.minutes())),
        (format!("{k5}{ip}"), Limit::per_day(ip_day)),
    ] {
        if let Err(throttled) = rate_limit::attempt(&key, limit).await? {
            return Ok(Err(throttled));
        }
    }
    Ok(Ok(()))
}

/// Reserves one email from this form's budget for the UTC day.
/// A broken cache must not stop every login.
pub async fn reserve_mail(form: MailForm, request: &laravel::http::Request, settings: &Settings) -> bool {
    let cap = form.daily_cap(settings);
    if cap <= 0 {
        return true;
    }
    match cache::increment_or_add(&form.daily_key(), 1, 1.day()).await {
        Ok(count) if count == cap + 1 => {
            tracing::error!(
                cap,
                ?form,
                "daily authentication email cap reached; requests are refused until 00:00 UTC"
            );
            let action = match form {
                MailForm::Login => "auth.login_mail_cap_reached",
                MailForm::Signup => "auth.signup_mail_cap_reached",
            };
            let entry = crate::services::activity::Entry::panel(action).with(serde_json::json!({ "cap": cap }));
            crate::services::activity::log_system(request, entry).await;
            false
        }
        Ok(count) => count <= cap,
        Err(error) => {
            tracing::error!(%error, ?form, "authentication email budget");
            true
        }
    }
}

pub async fn refused_today(form: MailForm, settings: &Settings) -> i64 {
    let cap = form.daily_cap(settings);
    if cap <= 0 {
        return 0;
    }
    let count: i64 = cache::get(&form.daily_key()).await.ok().flatten().unwrap_or(0);
    (count - cap).max(0)
}

/// Addresses that bounced before get no mail (and spend no budget).
pub async fn suppressed(email: &str) -> laravel::Result<bool> {
    crate::services::mail_suppressions::suppressed(email).await
}
