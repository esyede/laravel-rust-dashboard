//! System settings (PRD D10, I12): rows in `settings` over registered
//! defaults, written only through the whitelist below.

use std::collections::HashMap;

use laravel::model::{create, update};

use crate::config::site::Site;
use crate::models::Setting;
use crate::support::{lang, timezones};

/// Feature switches, stored as `features.<key>` (Go `services.Features`).
pub const FEATURES: &[(&str, bool)] = &[
    ("invitations", true),
    ("billing", false),
    ("banners", true),
    ("news", true),
    ("api", true),
    ("notifications", true),
    ("email_change", true),
    ("data_export", true),
    ("account_deletion", true),
    ("kyc", true),
    ("devices", true),
    ("turnstile", false),
    ("impersonation", true),
    ("log_viewer", true),
    ("backup", false),
];

/// Whitelisted keys with their defaults (Go `settingSpecs` + registered fields).
const DEFAULTS: &[(&str, &str)] = &[
    ("app.lock_locale", "false"),
    ("app.display_timezone", "UTC"),
    ("auth.signup_enabled", "true"),
    ("app.maintenance", "false"),
    ("security.two_factor_enabled", "false"),
    ("security.require_admin_2fa", "false"),
    ("security.passkey_enabled", "false"),
    ("login.limit_email_10m", "5"),
    ("login.limit_email_hour", "10"),
    ("login.limit_email_day", "20"),
    ("login.limit_ip_10m", "20"),
    ("login.limit_ip_day", "100"),
    ("login.daily_cap", "1000"),
    ("login.min_fill_seconds", "2"),
    ("login.check_mx", "true"),
    ("limits.team_invites", "5"),
    ("invitations.expiry_days", "7"),
    ("limits.devices", "10"),
];

pub fn default(key: &str) -> Option<String> {
    if key == "app.name" {
        return Some(laravel::config().app.name.clone());
    }
    if key == "app.default_locale" {
        return Some(lang::normalize(&laravel::config().section::<Site>().locale).to_string());
    }
    if let Some(feature) = key.strip_prefix("features.") {
        return FEATURES
            .iter()
            .find(|(k, _)| *k == feature)
            .map(|(_, on)| on.to_string());
    }
    DEFAULTS.iter().find(|(k, _)| *k == key).map(|(_, v)| v.to_string())
}

/// Every stored setting, read once (per request or job).
#[derive(Clone, Debug, Default)]
pub struct Settings {
    stored: HashMap<String, String>,
}

impl Settings {
    pub async fn load() -> laravel::Result<Self> {
        let stored = Setting::all()
            .await?
            .into_iter()
            .filter_map(|row| Some((row.key, decode(row.value?))))
            .filter(|(_, value)| !value.is_empty())
            .collect();
        Ok(Self { stored })
    }

    pub fn string(&self, key: &str) -> String {
        self.stored
            .get(key)
            .cloned()
            .or_else(|| default(key))
            .unwrap_or_default()
    }

    pub fn int(&self, key: &str) -> i64 {
        self.string(key)
            .parse()
            .unwrap_or_else(|_| default(key).and_then(|d| d.parse().ok()).unwrap_or(0))
    }

    pub fn bool(&self, key: &str) -> bool {
        self.string(key) == "true"
    }

    /// The default locale, or `None` while members may pick their own.
    pub fn locked_locale(&self) -> Option<String> {
        self.bool("app.lock_locale").then(|| self.default_locale())
    }

    pub fn default_locale(&self) -> String {
        lang::normalize(&self.string("app.default_locale")).to_string()
    }

    pub fn feature(&self, key: &str) -> bool {
        self.bool(&format!("features.{key}"))
    }

    /// Feature states for templates; `two_factor` follows its security switch.
    pub fn features(&self) -> HashMap<&'static str, bool> {
        let mut states: HashMap<&'static str, bool> = FEATURES.iter().map(|(k, _)| (*k, self.feature(k))).collect();
        states.insert("two_factor", self.bool("security.two_factor_enabled"));
        states
    }
}

/// Values are JSON; strings are stored quoted (Go `decodeSettingValue`).
fn decode(value: serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text,
        serde_json::Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// How a whitelisted key is checked before it is stored (Go `settingSpecs`).
#[derive(Clone, Copy)]
pub enum Kind {
    Text,
    Email,
    Bool,
    Int { min: i64, max: i64 },
    Locale,
    Timezone,
}

/// The keys the System page edits, with their group and kind.
pub const EDITABLE: &[(&str, &str, Kind)] = &[
    ("app.name", "app", Kind::Text),
    ("app.support_email", "app", Kind::Email),
    ("app.default_locale", "app", Kind::Locale),
    ("app.lock_locale", "app", Kind::Bool),
    ("app.display_timezone", "app", Kind::Timezone),
    ("auth.signup_enabled", "access", Kind::Bool),
    ("app.maintenance", "maintenance", Kind::Bool),
    ("security.two_factor_enabled", "security", Kind::Bool),
    ("security.require_admin_2fa", "security", Kind::Bool),
    ("security.passkey_enabled", "security", Kind::Bool),
    ("login.limit_email_10m", "login_guard", Kind::Int { min: 1, max: 1000 }),
    ("login.limit_email_hour", "login_guard", Kind::Int { min: 1, max: 1000 }),
    (
        "login.limit_email_day",
        "login_guard",
        Kind::Int { min: 1, max: 10_000 },
    ),
    ("login.limit_ip_10m", "login_guard", Kind::Int { min: 1, max: 10_000 }),
    ("login.limit_ip_day", "login_guard", Kind::Int { min: 1, max: 100_000 }),
    ("login.daily_cap", "login_guard", Kind::Int { min: 0, max: 1_000_000 }),
    ("login.min_fill_seconds", "login_guard", Kind::Int { min: 0, max: 60 }),
    ("login.check_mx", "login_guard", Kind::Bool),
];

pub fn spec(key: &str) -> Option<(&'static str, Kind)> {
    EDITABLE
        .iter()
        .find(|(k, _, _)| *k == key)
        .map(|(_, group, kind)| (*group, *kind))
}

/// The lang key of what is wrong with `value` for `key`, if anything.
pub fn invalid(key: &str, value: &str) -> Option<&'static str> {
    let Some((_, kind)) = spec(key) else {
        return Some("admin.settings.errors.unknown_key");
    };
    match kind {
        Kind::Int { min, max } => match value.parse::<i64>() {
            Ok(n) if (min..=max).contains(&n) => None,
            _ => Some("admin.settings.errors.int_range"),
        },
        Kind::Bool => (value != "true" && value != "false").then_some("admin.settings.errors.invalid"),
        Kind::Locale => (!lang::LOCALES.contains(&value)).then_some("admin.settings.errors.default_locale_invalid"),
        Kind::Timezone => (!timezones::TIMEZONES.contains(&value)).then_some("admin.settings.errors.invalid"),
        Kind::Email if !value.is_empty() && !looks_like_email(value) => {
            Some("admin.settings.errors.support_email_invalid")
        }
        _ if value.chars().count() > 255 => Some("admin.settings.errors.too_long"),
        Kind::Text if key == "app.name" && value.is_empty() => Some("admin.settings.errors.name_required"),
        _ => None,
    }
}

fn looks_like_email(value: &str) -> bool {
    value.split_once('@').is_some_and(|(local, domain)| {
        !local.is_empty() && domain.contains('.') && !value.contains(char::is_whitespace)
    })
}

/// Validates every value first; stores them all only when none is wrong.
/// Errors are keyed by setting key.
pub async fn update(values: &[(String, String)]) -> laravel::Result<Result<(), HashMap<String, &'static str>>> {
    let errors: HashMap<String, &'static str> = values
        .iter()
        .filter_map(|(key, value)| invalid(key, value.trim()).map(|error| (key.clone(), error)))
        .collect();
    if !errors.is_empty() {
        return Ok(Err(errors));
    }
    for (key, value) in values {
        let (group, _) = spec(key).expect("validated above");
        let value = serde_json::Value::String(value.trim().to_string());
        match Setting::first_where(Setting::key.eq(key)).await? {
            Some(mut row) => {
                update!(row { value: value }).await?;
            }
            None => {
                create!(Setting {
                    key: key,
                    value: value,
                    group: group
                })
                .await?;
            }
        }
    }
    Ok(Ok(()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn falls_back_to_registered_defaults() {
        let settings = Settings::default();
        assert!(settings.bool("auth.signup_enabled"));
        assert_eq!(settings.int("login.min_fill_seconds"), 2);
        assert!(settings.feature("news"));
        assert!(!settings.feature("billing"));
        assert!(!settings.features()["two_factor"]);
    }

    #[test]
    fn stored_values_win_and_bad_ints_use_the_default() {
        let settings = Settings {
            stored: [
                ("features.news".into(), "false".into()),
                ("login.daily_cap".into(), "x".into()),
            ]
            .into(),
        };
        assert!(!settings.feature("news"));
        assert_eq!(settings.int("login.daily_cap"), 1000);
    }

    #[test]
    fn only_whitelisted_valid_values_pass() {
        assert_eq!(invalid("app.secret", "x"), Some("admin.settings.errors.unknown_key"));
        assert_eq!(invalid("app.name", ""), Some("admin.settings.errors.name_required"));
        assert_eq!(
            invalid("app.support_email", "nope"),
            Some("admin.settings.errors.support_email_invalid")
        );
        assert_eq!(invalid("app.support_email", ""), None);
        assert_eq!(
            invalid("app.default_locale", "fr"),
            Some("admin.settings.errors.default_locale_invalid")
        );
        assert_eq!(
            invalid("app.display_timezone", "Mars/Base"),
            Some("admin.settings.errors.invalid")
        );
        assert_eq!(invalid("app.maintenance", "yes"), Some("admin.settings.errors.invalid"));
        assert_eq!(
            invalid("login.min_fill_seconds", "61"),
            Some("admin.settings.errors.int_range")
        );
        assert_eq!(invalid("login.daily_cap", "0"), None);
    }
}
