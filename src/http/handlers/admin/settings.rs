//! `/admin/settings`: the System page.

use std::collections::HashMap;

use laravel::auth::Authenticated;
use laravel::prelude::*;
use laravel::validation::{InvalidInput, ValidRequest};

use crate::models::{Admin, MailSuppression};
use crate::services::activity;
use crate::services::settings::{self, Field, Settings};
use crate::support::setting_inputs::{self, form_name};
use crate::support::{lang, timezones};

/// Form field → setting key of the App, Access, Maintenance and Security
/// cards. Checkboxes absent from a post are off.
const FIELDS: &[(&str, &str)] = &[
    ("name", "app.name"),
    ("support_email", "app.support_email"),
    ("default_locale", "app.default_locale"),
    ("lock_locale", "app.lock_locale"),
    ("timezone", "app.display_timezone"),
    ("lock_timezone", "app.lock_timezone"),
    ("signup_enabled", "auth.signup_enabled"),
    ("maintenance", "app.maintenance"),
    ("two_factor_enabled", "security.two_factor_enabled"),
    ("require_admin_2fa", "security.require_admin_2fa"),
    ("passkey_enabled", "security.passkey_enabled"),
];

/// The cards rendered from the registry, each saved only when posted.
fn cards() -> [&'static [Field]; 4] {
    [settings::TEAMS, settings::RETENTION, settings::MAIL, login_guard()]
}

fn login_guard() -> &'static [Field] {
    let start = settings::SYSTEM
        .iter()
        .position(|field| field.group == "login_guard")
        .unwrap_or(settings::SYSTEM.len());
    &settings::SYSTEM[start..]
}

pub async fn show(Authenticated(_admin): Authenticated<Admin>) -> laravel::Result<Response> {
    let stored = Settings::load().await?;
    let values: serde_json::Map<String, serde_json::Value> = FIELDS
        .iter()
        .map(|(field, key)| (field.to_string(), stored.string(key).into()))
        .collect();
    let suppressed = MailSuppression::query().count().await?;
    Ok(view(
        "admin.settings",
        data! {
            values,
            teams => setting_inputs::inputs(&stored, settings::TEAMS, None, None),
            retention => setting_inputs::inputs(&stored, settings::RETENTION, None, None),
            mail => setting_inputs::inputs(&stored, settings::MAIL, None, None),
            login => setting_inputs::inputs(&stored, login_guard(), None, None),
            suppressed,
            locales => lang::LOCALES,
            timezones => timezones::TIMEZONES,
        },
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
    lock_timezone: Option<String>,
    signup_enabled: Option<String>,
    maintenance: Option<String>,
    two_factor_enabled: Option<String>,
    require_admin_2fa: Option<String>,
    passkey_enabled: Option<String>,
    #[serde(default)]
    settings: HashMap<String, String>,
    #[serde(default)]
    clear: HashMap<String, String>,
}

impl SystemSettings {
    fn posted(&self, field: &str) -> Option<&str> {
        match field {
            "name" => self.name.as_deref(),
            "support_email" => self.support_email.as_deref(),
            "default_locale" => self.default_locale.as_deref(),
            "lock_locale" => self.lock_locale.as_deref(),
            "timezone" => self.timezone.as_deref(),
            "lock_timezone" => self.lock_timezone.as_deref(),
            "signup_enabled" => self.signup_enabled.as_deref(),
            "maintenance" => self.maintenance.as_deref(),
            "two_factor_enabled" => self.two_factor_enabled.as_deref(),
            "require_admin_2fa" => self.require_admin_2fa.as_deref(),
            "passkey_enabled" => self.passkey_enabled.as_deref(),
            _ => None,
        }
    }

    /// Every setting the form holds, as stored text.
    fn values(&self) -> Vec<(String, String)> {
        let two_factor = self.two_factor_enabled.is_some();
        let mut values: Vec<(String, String)> = FIELDS
            .iter()
            .filter(|(field, _)| *field != "timezone" || self.timezone.is_some())
            .map(|(field, key)| {
                let value = match settings::spec(key).map(|field| field.kind) {
                    // A switch under an unavailable 2FA cannot be on.
                    Some(settings::Kind::Bool)
                        if key.starts_with("security.") && *key != "security.two_factor_enabled" =>
                    {
                        (two_factor && self.posted(field).is_some()).to_string()
                    }
                    Some(settings::Kind::Bool) => self.posted(field).is_some().to_string(),
                    _ => self.posted(field).unwrap_or_default().trim().to_string(),
                };
                (key.to_string(), value)
            })
            .collect();
        // A card left out of the request (an older form) keeps its values.
        for card in cards() {
            let sent = card
                .iter()
                .any(|field| self.settings.contains_key(&form_name(field.key)));
            values.extend(setting_inputs::read(card, &self.settings, &self.clear, sent));
        }
        values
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
    let mut changed = before.changed_keys(&values);
    if let Err(errors) = settings::update(&values).await? {
        let mut invalid = InvalidInput::new();
        for (key, error) in errors {
            match FIELDS.iter().find(|(_, k)| *k == key) {
                Some((field, _)) => invalid.add(*field, error),
                None => invalid.add(format!("settings.{}", form_name(&key)), error),
            };
        }
        return Err(invalid.into());
    }
    changed.sort();
    let entry = activity::Entry::panel("admin.settings_changed").with(serde_json::json!({ "keys": changed }));
    activity::log_admin(&request, admin.id, entry).await;
    session.flash("flash.success", "admin.settings.updated");
    Ok(Redirect::to("/admin/settings").into_response())
}
