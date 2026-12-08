//! System settings (PRD D10, I12): rows in `settings` over registered
//! defaults. Read side only; the admin editor (M9) adds validation + update.

use std::collections::HashMap;

use crate::models::Setting;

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
    ("app.default_locale", "en"),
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
}
