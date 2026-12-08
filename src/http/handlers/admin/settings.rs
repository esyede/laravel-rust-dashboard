//! `/admin/settings`: the System page (PRD M9-1, D10, I12, I13).

use laravel::auth::Authenticated;
use laravel::prelude::*;
use laravel::validation::{InvalidInput, ValidRequest};

use crate::models::Admin;
use crate::services::activity;
use crate::services::settings::{self, Settings};
use crate::support::{lang, timezones};

/// Form field → setting key. Checkboxes absent from a post are off.
const FIELDS: &[(&str, &str)] = &[
    ("name", "app.name"),
    ("support_email", "app.support_email"),
    ("default_locale", "app.default_locale"),
    ("lock_locale", "app.lock_locale"),
    ("timezone", "app.display_timezone"),
    ("signup_enabled", "auth.signup_enabled"),
    ("maintenance", "app.maintenance"),
    ("two_factor_enabled", "security.two_factor_enabled"),
    ("require_admin_2fa", "security.require_admin_2fa"),
    ("passkey_enabled", "security.passkey_enabled"),
    ("login_limit_email_10m", "login.limit_email_10m"),
    ("login_limit_email_hour", "login.limit_email_hour"),
    ("login_limit_email_day", "login.limit_email_day"),
    ("login_limit_ip_10m", "login.limit_ip_10m"),
    ("login_limit_ip_day", "login.limit_ip_day"),
    ("login_daily_cap", "login.daily_cap"),
    ("login_min_fill_seconds", "login.min_fill_seconds"),
    ("login_check_mx", "login.check_mx"),
];

const LOGIN_GUARD: &[&str] = &[
    "login_limit_email_10m",
    "login_limit_email_hour",
    "login_limit_email_day",
    "login_limit_ip_10m",
    "login_limit_ip_day",
    "login_daily_cap",
    "login_min_fill_seconds",
];

pub async fn show(Authenticated(_admin): Authenticated<Admin>) -> laravel::Result<Response> {
    let stored = Settings::load().await?;
    let values: serde_json::Map<String, serde_json::Value> = FIELDS
        .iter()
        .map(|(field, key)| (field.to_string(), stored.string(key).into()))
        .collect();
    let limits: Vec<serde_json::Value> = LOGIN_GUARD
        .iter()
        .map(|field| {
            let key = FIELDS
                .iter()
                .find(|(f, _)| f == field)
                .map(|(_, k)| *k)
                .unwrap_or_default();
            let (min, max) = match settings::spec(key) {
                Some((_, settings::Kind::Int { min, max })) => (min, max),
                _ => (0, 0),
            };
            serde_json::json!({ "field": field, "min": min, "max": max })
        })
        .collect();
    Ok(view(
        "admin.settings",
        data! { values, limits, locales => lang::LOCALES, timezones => timezones::TIMEZONES },
    )
    .into_response())
}

#[laravel::input]
#[validate(anyone)]
pub struct SystemSettings {
    name: Option<String>,
    support_email: Option<String>,
    default_locale: Option<String>,
    lock_locale: Option<String>,
    timezone: Option<String>,
    signup_enabled: Option<String>,
    maintenance: Option<String>,
    two_factor_enabled: Option<String>,
    require_admin_2fa: Option<String>,
    passkey_enabled: Option<String>,
    login_limit_email_10m: Option<String>,
    login_limit_email_hour: Option<String>,
    login_limit_email_day: Option<String>,
    login_limit_ip_10m: Option<String>,
    login_limit_ip_day: Option<String>,
    login_daily_cap: Option<String>,
    login_min_fill_seconds: Option<String>,
    login_check_mx: Option<String>,
}

impl SystemSettings {
    fn posted(&self, field: &str) -> Option<&str> {
        match field {
            "name" => self.name.as_deref(),
            "support_email" => self.support_email.as_deref(),
            "default_locale" => self.default_locale.as_deref(),
            "lock_locale" => self.lock_locale.as_deref(),
            "timezone" => self.timezone.as_deref(),
            "signup_enabled" => self.signup_enabled.as_deref(),
            "maintenance" => self.maintenance.as_deref(),
            "two_factor_enabled" => self.two_factor_enabled.as_deref(),
            "require_admin_2fa" => self.require_admin_2fa.as_deref(),
            "passkey_enabled" => self.passkey_enabled.as_deref(),
            "login_limit_email_10m" => self.login_limit_email_10m.as_deref(),
            "login_limit_email_hour" => self.login_limit_email_hour.as_deref(),
            "login_limit_email_day" => self.login_limit_email_day.as_deref(),
            "login_limit_ip_10m" => self.login_limit_ip_10m.as_deref(),
            "login_limit_ip_day" => self.login_limit_ip_day.as_deref(),
            "login_daily_cap" => self.login_daily_cap.as_deref(),
            "login_min_fill_seconds" => self.login_min_fill_seconds.as_deref(),
            "login_check_mx" => self.login_check_mx.as_deref(),
            _ => None,
        }
    }

    /// Every setting the form holds, as stored text.
    fn values(&self) -> Vec<(String, String)> {
        let two_factor = self.two_factor_enabled.is_some();
        FIELDS
            .iter()
            .map(|(field, key)| {
                let value = match settings::spec(key) {
                    // A switch under an unavailable 2FA cannot be on.
                    Some((_, settings::Kind::Bool))
                        if key.starts_with("security.") && *key != "security.two_factor_enabled" =>
                    {
                        (two_factor && self.posted(field).is_some()).to_string()
                    }
                    Some((_, settings::Kind::Bool)) => self.posted(field).is_some().to_string(),
                    _ => self.posted(field).unwrap_or_default().trim().to_string(),
                };
                (key.to_string(), value)
            })
            .collect()
    }
}

pub async fn update(
    Authenticated(admin): Authenticated<Admin>,
    session: Session,
    input: ValidRequest<SystemSettings>,
) -> laravel::Result<Response> {
    let (form, request) = input.into_parts();
    let before = Settings::load().await?;
    let values = form.values();
    let changed: Vec<&str> = values
        .iter()
        .filter(|(key, value)| before.string(key) != *value)
        .map(|(key, _)| key.as_str())
        .collect();
    if let Err(errors) = settings::update(&values).await? {
        let mut invalid = InvalidInput::new();
        for (field, key) in FIELDS {
            if let Some(error) = errors.get(*key) {
                invalid.add(*field, *error);
            }
        }
        return Err(invalid.into());
    }
    if !changed.is_empty() {
        let entry =
            activity::Entry::admin("admin.settings_changed", admin.id).with(serde_json::json!({ "keys": changed }));
        activity::log_admin(&request, admin.id, entry).await;
    }
    session.flash("flash.success", "admin.settings.updated");
    Ok(Redirect::to("/admin/settings").into_response())
}
