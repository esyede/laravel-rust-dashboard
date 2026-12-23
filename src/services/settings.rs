//! System settings: rows in `settings` over registered defaults, written
//! only through the whitelist below.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use laravel::cache;
use laravel::crypt;
use laravel::db;
use laravel::model::{create, update};
use laravel::prelude::*;

use crate::config::site::{SettingEnv, Site};
use crate::models::Setting;
use crate::support::{lang, shared, timezones};

/// How a whitelisted key is checked before it is stored.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Text,
    /// Text that must be an address when set.
    Email,
    Bool,
    Int {
        min: i64,
        max: i64,
    },
    Select(&'static [&'static str]),
    /// Stored encrypted; write-only in the forms.
    Secret,
    /// Several lines of text, one entry per line.
    Lines,
}

/// One whitelisted setting key.
#[derive(Clone, Copy, Debug)]
pub struct Field {
    pub key: &'static str,
    /// Where it lives: a System card or the feature it belongs to.
    pub group: &'static str,
    pub kind: Kind,
    pub default: &'static str,
    /// The environment variable used while the panel has no value.
    pub env: Option<&'static str>,
    /// Written by code only (an OAuth token), never shown in a form.
    pub hidden: bool,
}

pub(crate) const fn field(key: &'static str, group: &'static str, kind: Kind, default: &'static str) -> Field {
    Field {
        key,
        group,
        kind,
        default,
        env: None,
        hidden: false,
    }
}

impl Field {
    const fn env(mut self, name: &'static str) -> Self {
        self.env = Some(name);
        self
    }

    const fn hidden(mut self) -> Self {
        self.hidden = true;
        self
    }

    pub fn min_max(&self) -> (i64, i64) {
        match self.kind {
            Kind::Int { min, max } => (min, max),
            _ => (0, 0),
        }
    }
}

pub(crate) const fn int(key: &'static str, group: &'static str, default: &'static str, min: i64, max: i64) -> Field {
    field(key, group, Kind::Int { min, max }, default)
}

/// The fields of the System page, by card.
pub const SYSTEM: &[Field] = &[
    field("app.name", "app", Kind::Text, ""),
    field("app.support_email", "app", Kind::Email, ""),
    field("app.default_locale", "app", Kind::Select(&lang::LOCALES), "en"),
    field("app.lock_locale", "app", Kind::Bool, "false"),
    field("app.display_timezone", "app", Kind::Select(timezones::TIMEZONES), "UTC"),
    field("app.lock_timezone", "app", Kind::Bool, "false"),
    field("auth.signup_enabled", "access", Kind::Bool, "true"),
    field("app.maintenance", "maintenance", Kind::Bool, "false"),
    field("security.two_factor_enabled", "security", Kind::Bool, "true"),
    field("security.require_admin_2fa", "security", Kind::Bool, "false"),
    field("security.passkey_enabled", "security", Kind::Bool, "false"),
    int("login.limit_email_10m", "login_guard", "5", 1, 1000),
    int("login.limit_email_hour", "login_guard", "10", 1, 1000),
    int("login.limit_email_day", "login_guard", "20", 1, 10_000),
    int("login.limit_ip_10m", "login_guard", "20", 1, 10_000),
    int("login.limit_ip_day", "login_guard", "100", 1, 100_000),
    int("login.daily_cap", "login_guard", "1000", 0, 1_000_000),
    int("login.signup_daily_cap", "login_guard", "250", 0, 1_000_000),
    int("login.min_fill_seconds", "login_guard", "2", 0, 60),
    field("login.check_mx", "login_guard", Kind::Bool, "true"),
    int("login.link_minutes", "login_guard", "15", 5, 1440),
    int("login.email_change_minutes", "login_guard", "30", 5, 10_080),
    int("login.two_factor_minutes", "login_guard", "10", 2, 60),
    int("login.two_factor_attempts", "login_guard", "5", 1, 20),
    int("login.two_factor_account_hour", "login_guard", "10", 1, 1000),
    int("login.two_factor_account_day", "login_guard", "20", 1, 10_000),
    int("login.admin_email_ip_10m", "login_guard", "5", 1, 1000),
    int("login.admin_email_hour", "login_guard", "30", 1, 1000),
    int("login.admin_ip_10m", "login_guard", "20", 1, 10_000),
];

/// The SMTP connection, read on every send.
pub const MAIL: &[Field] = &[
    field("mail.host", "mail", Kind::Text, "127.0.0.1"),
    int("mail.port", "mail", "1025", 1, 65535),
    field("mail.username", "mail", Kind::Text, ""),
    field("mail.password", "mail", Kind::Secret, ""),
    field("mail.from_address", "mail", Kind::Email, "noreply@saas.test"),
    field("mail.from_name", "mail", Kind::Text, "Laravel Rust Dashboard"),
];

/// How many teams one member may start and join.
pub const TEAMS: &[Field] = &[
    int("limits.teams_per_user", "teams", "1", 1, 100),
    int("limits.teams_joined_per_user", "teams", "10", 1, 100),
];

/// What `app:prune` keeps.
pub const RETENTION: &[Field] = &[
    int("prune.token_grace_hours", "retention", "1", 0, 720),
    int("prune.failed_jobs_days", "retention", "30", 0, 3650),
    int("prune.activity_logs_days", "retention", "365", 0, 3650),
    int("prune.payment_events_days", "retention", "365", 0, 3650),
    int("prune.mail_logs_days", "retention", "30", 0, 3650),
];

/// The TriPay gateway's settings.
pub const TRIPAY: &[Field] = &[
    field(
        "tripay.mode",
        "gateway:tripay",
        Kind::Select(&["sandbox", "production"]),
        "sandbox",
    ),
    field("tripay.merchant_code", "gateway:tripay", Kind::Text, ""),
    field("tripay.api_key", "gateway:tripay", Kind::Secret, ""),
    field("tripay.private_key", "gateway:tripay", Kind::Secret, ""),
];

/// An optional module an admin can switch off.
#[derive(Debug)]
pub struct Feature {
    pub key: &'static str,
    /// The setting row of its switch.
    pub switch: &'static str,
    pub group: &'static str,
    /// May be legally required (GDPR): the panel warns before switching off.
    pub compliance: bool,
    pub on: bool,
    pub settings: &'static [Field],
}

const fn feature(key: &'static str, switch: &'static str, group: &'static str, settings: &'static [Field]) -> Feature {
    Feature {
        key,
        switch,
        group,
        compliance: false,
        on: true,
        settings,
    }
}

impl Feature {
    const fn off(mut self) -> Self {
        self.on = false;
        self
    }

    const fn compliance(mut self) -> Self {
        self.compliance = true;
        self
    }
}

/// The registry, in display order (the Features page groups consecutive
/// entries).
pub const FEATURES: &[Feature] = &[
    feature(
        "invitations",
        "features.invitations",
        "team",
        &[
            int("limits.team_invites", "invitations", "5", 1, 1000),
            int("invitations.expiry_days", "invitations", "7", 1, 90),
            int("limits.team_invites_per_day", "invitations", "20", 1, 1000),
        ],
    ),
    feature(
        "billing",
        "features.billing",
        "team",
        &[
            int("billing.trial_days", "billing", "14", 0, 90),
            int("billing.grace_days", "billing", "3", 0, 30),
            int("billing.renewal_days", "billing", "7", 1, 30),
        ],
    )
    .off(),
    feature(
        "banners",
        "features.banners",
        "content",
        &[
            int("banners.dashboard_count", "banners", "3", 1, 10),
            int("banners.image_max_mb", "banners", "2", 1, 10),
        ],
    ),
    feature(
        "news",
        "features.news",
        "content",
        &[
            int("news.dashboard_count", "news", "4", 1, 8),
            int("news.image_max_mb", "news", "2", 1, 10),
        ],
    ),
    feature(
        "api",
        "features.api",
        "integrations",
        &[
            int("limits.api_tokens", "api", "5", 1, 1000),
            int("limits.api_team_rate_per_minute", "api", "300", 1, 100_000),
            int("api.max_token_days", "api", "90", 0, 3650),
            int("api.rate_per_minute", "api", "60", 1, 10_000),
        ],
    ),
    feature(
        "notifications",
        "features.notifications",
        "account",
        &[int("prune.notifications_days", "notifications", "90", 0, 3650)],
    ),
    feature("email_change", "features.email_change", "account", &[]),
    feature("data_export", "features.data_export", "account", &[]).compliance(),
    feature("account_deletion", "features.account_deletion", "account", &[]).compliance(),
    feature(
        "kyc",
        "features.kyc",
        "account",
        &[
            int("kyc.max_upload_mb", "kyc", "5", 1, 5),
            field("kyc.rejection_reasons", "kyc", Kind::Lines, ""),
        ],
    ),
    feature(
        "devices",
        "features.devices",
        "account",
        &[int("limits.devices", "devices", "10", 0, 100)],
    ),
    feature(
        "turnstile",
        "features.turnstile",
        "security",
        &[
            field("turnstile.site_key", "turnstile", Kind::Text, ""),
            field("turnstile.secret_key", "turnstile", Kind::Secret, ""),
        ],
    )
    .off(),
    feature("impersonation", "features.impersonation", "admin", &[]),
    feature("log_viewer", "features.log_viewer", "admin", &[]),
    feature(
        "mcp",
        "features.mcp",
        "admin",
        &[
            int("mcp.token_days", "mcp", "90", 1, 365),
            int("mcp.rate_per_minute", "mcp", "60", 1, 1000),
        ],
    )
    .off(),
    feature(
        "alerts",
        "features.alerts",
        "admin",
        &[
            int("alerts.cooldown_minutes", "alerts", "60", 5, 10_080),
            int("alerts.queue_stuck_minutes", "alerts", "15", 1, 1440),
        ],
    ),
    feature(
        "backup",
        "features.backup",
        "admin",
        &[
            field(
                "backup.disk",
                "backup",
                Kind::Select(&["local", "s3", "gdrive"]),
                "local",
            ),
            int("backup.keep", "backup", "7", 1, 365),
            field("backup.s3_key", "backup", Kind::Text, "").env("AWS_ACCESS_KEY_ID"),
            field("backup.s3_secret", "backup", Kind::Secret, "").env("AWS_SECRET_ACCESS_KEY"),
            field("backup.s3_region", "backup", Kind::Text, "").env("AWS_DEFAULT_REGION"),
            field("backup.s3_bucket", "backup", Kind::Text, "").env("AWS_BUCKET"),
            field("backup.s3_endpoint", "backup", Kind::Text, "").env("AWS_ENDPOINT"),
            field("backup.s3_path_style", "backup", Kind::Bool, "true").env("AWS_USE_PATH_STYLE_ENDPOINT"),
            field("gdrive.oauth_client_id", "backup", Kind::Text, "").env("GDRIVE_CLIENT_ID"),
            field("gdrive.oauth_client_secret", "backup", Kind::Secret, "").env("GDRIVE_CLIENT_SECRET"),
            field("gdrive.refresh_token", "backup", Kind::Secret, "").hidden(),
            field("gdrive.folder_id", "backup", Kind::Text, "").hidden(),
        ],
    )
    .off(),
];

pub fn feature_spec(key: &str) -> Option<&'static Feature> {
    FEATURES.iter().find(|feature| feature.key == key)
}

const SITE_PAGES: &[Field] = &[
    field("site.faq_visible", "site", Kind::Bool, "true"),
    field("site.faq.en", "site", Kind::Text, ""),
    field("site.faq.id", "site", Kind::Text, ""),
    field("site.terms.en", "site", Kind::Text, ""),
    field("site.terms.id", "site", Kind::Text, ""),
];

/// The whitelisted field for `key`, if any.
pub fn spec(key: &str) -> Option<Field> {
    if let Some(feature) = FEATURES.iter().find(|feature| feature.switch == key) {
        return Some(field(
            feature.switch,
            "features",
            Kind::Bool,
            if feature.on { "true" } else { "false" },
        ));
    }
    if let Some(app) = crate::services::applications::by_switch(key) {
        return Some(field(app.switch, "apps", Kind::Bool, "true"));
    }
    [SYSTEM, TEAMS, MAIL, RETENTION, TRIPAY, SITE_PAGES]
        .into_iter()
        .chain(FEATURES.iter().map(|feature| feature.settings))
        .chain(crate::services::applications::APPS.iter().map(|app| app.settings))
        .flatten()
        .find(|field| field.key == key)
        .copied()
}

pub fn default(key: &str) -> Option<String> {
    match key {
        "app.name" => Some(laravel::config().app.name.clone()),
        "app.default_locale" => Some(lang::normalize(&laravel::config().section::<Site>().locale).to_string()),
        _ => spec(key).map(|field| field.default.to_string()),
    }
}

/// The environment fallback of `key`, when set and not empty.
pub fn env_fallback(key: &str) -> Option<String> {
    spec(key)?.env.and_then(env_value)
}

/// The value of an environment fallback, when set and not empty.
fn env_value(name: &str) -> Option<String> {
    laravel::config()
        .section::<SettingEnv>()
        .get(name)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

const CACHE_KEY: &str = "settings.rows";

/// Bumped on every write; the rows are cached under the version read
/// before them. A reader that read the rows just before a write stores them
/// under the old version, which no later reader asks for, so a stale copy
/// never outlives the write.
const VERSION_KEY: &str = "settings.version";

async fn read_rows() -> laravel::Result<HashMap<String, String>> {
    Ok(Setting::all()
        .await?
        .into_iter()
        .map(|row| (row.key, row.value.map(decode).unwrap_or_default()))
        .collect())
}

/// Drops the cached rows; call it after writing the settings table
/// outside `update`, and after writing banners or news (the dashboard content
/// is kept under the same version).
pub async fn forget_cache() {
    if let Err(error) = cache::increment_or_add(VERSION_KEY, 1, 3650.days()).await {
        tracing::warn!(%error, "settings cache: forget failed");
    }
}

/// The version the rows and the dashboard content are cached under, kept for
/// the rest of the request or job.
pub async fn version() -> laravel::Result<i64> {
    Ok(cache::memo()?.get::<i64>(VERSION_KEY).await?.unwrap_or_default())
}

/// The last rows this process read.
static LAST: Mutex<Option<Arc<HashMap<String, String>>>> = Mutex::new(None);

/// `stored`, or while the database fails the `last` known rows.
fn or_last_known(
    stored: laravel::Result<HashMap<String, String>>,
    last: &Mutex<Option<Arc<HashMap<String, String>>>>,
) -> laravel::Result<Arc<HashMap<String, String>>> {
    let mut last = last.lock().unwrap_or_else(PoisonError::into_inner);
    match (stored, last.as_ref()) {
        (Ok(stored), _) => Ok(last.insert(Arc::new(stored)).clone()),
        (Err(error), Some(known)) => {
            tracing::error!(%error, "settings could not be read; keeping the last known");
            Ok(known.clone())
        }
        (Err(error), None) => Err(error),
    }
}

/// Every stored setting, read once (per request or job).
#[derive(Clone, Debug, Default)]
pub struct Settings {
    stored: Arc<HashMap<String, String>>,
}

impl Settings {
    /// Reads the rows through the cache store for `SETTINGS_CACHE_TTL`
    /// seconds; with several replicas a change reaches the others within it.
    /// While the database fails, the last rows this process read stay in force.
    pub async fn load() -> laravel::Result<Self> {
        let ttl = laravel::config().section::<Site>().settings_cache_ttl;
        let stored = if ttl == 0 {
            read_rows().await
        } else {
            let cached = async {
                // The memo keeps both reads for the rest of the request or job.
                let key = format!("{CACHE_KEY}.{}", version().await?);
                if let Some(stored) = cache::memo()?.get(&key).await? {
                    return Ok(stored);
                }
                shared::remember(&key, ttl as i64, read_rows).await
            };
            match cached.await {
                Ok(stored) => Ok(stored),
                Err(error) => {
                    tracing::error!(%error, "settings cache unavailable; reading the table");
                    read_rows().await
                }
            }
        };
        Ok(Self {
            stored: or_last_known(stored, &LAST)?,
        })
    }

    /// The effective value: the panel's (secrets decrypted), else the
    /// field's environment variable, else the default. A value cleared in
    /// the panel stays empty unless the environment sets one.
    pub fn string(&self, key: &str) -> String {
        let field = spec(key);
        if !self.stored(key)
            && let Some(value) = field.and_then(|field| field.env).and_then(env_value)
        {
            return value;
        }
        let Some(stored) = self.stored.get(key) else {
            return default(key).unwrap_or_default();
        };
        if stored.is_empty() {
            return String::new();
        }
        if field.is_some_and(|field| field.kind == Kind::Secret) {
            return crypt::decrypt_string(stored).unwrap_or_else(|_| {
                tracing::error!("setting {key} cannot be decrypted (APP_KEY changed?); enter it again");
                String::new()
            });
        }
        stored.clone()
    }

    pub fn int(&self, key: &str) -> i64 {
        self.string(key)
            .parse()
            .unwrap_or_else(|_| default(key).and_then(|d| d.parse().ok()).unwrap_or(0))
    }

    pub fn bool(&self, key: &str) -> bool {
        self.string(key) == "true"
    }

    pub fn admin_mfa_required(&self) -> bool {
        deployment_requires_admin_mfa()
            || (self.bool("security.two_factor_enabled") && self.bool("security.require_admin_2fa"))
    }

    /// Whether the panel holds a (non-empty) value for `key`.
    pub fn stored(&self, key: &str) -> bool {
        self.stored.get(key).is_some_and(|value| !value.is_empty())
    }

    /// The environment variable the value of `key` comes from, if it does.
    pub fn from_env(&self, key: &str) -> Option<&'static str> {
        let name = spec(key)?.env?;
        (!self.stored(key) && env_value(name).is_some()).then_some(name)
    }

    /// How a stored secret shows: only that one is set, and its last four
    /// characters.
    pub fn secret_hint(&self, key: &str) -> String {
        let value = self.string(key);
        let chars: Vec<char> = value.chars().collect();
        match chars.len() {
            0 => String::new(),
            1..=4 => "••••".into(),
            n => format!("••••{}", chars[n - 4..].iter().collect::<String>()),
        }
    }

    /// The default locale, or `None` while members may pick their own.
    pub fn locked_locale(&self) -> Option<String> {
        self.bool("app.lock_locale").then(|| self.default_locale())
    }

    /// The zone a member reads times in: the app's while it is locked,
    /// else their own, else the app's.
    pub fn member_zone(&self, user_zone: &str) -> String {
        let own = if self.bool("app.lock_timezone") { "" } else { user_zone };
        crate::support::timezones::display_zone(own, &self.string("app.display_timezone"))
    }

    pub fn default_locale(&self) -> String {
        lang::normalize(&self.string("app.default_locale")).to_string()
    }

    pub fn feature(&self, key: &str) -> bool {
        self.bool(&format!("features.{key}"))
    }

    /// Feature states for templates; `two_factor` follows its security switch.
    pub fn features(&self) -> HashMap<&'static str, bool> {
        let mut states: HashMap<&'static str, bool> = FEATURES
            .iter()
            .map(|feature| (feature.key, self.feature(feature.key)))
            .collect();
        states.insert("two_factor", self.bool("security.two_factor_enabled"));
        states
    }

    /// The keys among `values` that would change, for the activity log
    /// (never the values: some are secrets).
    pub fn changed_keys(&self, values: &[(String, String)]) -> Vec<String> {
        values
            .iter()
            .filter(|(key, value)| match spec(key).map(|field| field.kind) {
                Some(Kind::Secret) => !value.is_empty(),
                _ => self.string(key) != value.trim(),
            })
            .map(|(key, _)| key.clone())
            .collect()
    }
}

/// Values are JSON; strings are stored quoted.
fn decode(value: serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text,
        serde_json::Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// As the value of a secret, removes the stored one (an empty value keeps
/// it: secrets are write-only in the forms).
pub const CLEAR_SECRET: &str = "\0clear";

/// The lang key of what is wrong with `value` for `key`, if anything.
pub fn invalid(key: &str, value: &str) -> Option<&'static str> {
    let Some(field) = spec(key) else {
        return Some("admin.settings.errors.unknown_key");
    };
    match field.kind {
        Kind::Int { min, max } => match value.parse::<i64>() {
            Ok(n) if (min..=max).contains(&n) => None,
            _ => Some("admin.settings.errors.int_range"),
        },
        Kind::Bool => (value != "true" && value != "false").then_some("admin.settings.errors.invalid"),
        Kind::Select(_) if key == "app.default_locale" && !lang::LOCALES.contains(&value) => {
            Some("admin.settings.errors.default_locale_invalid")
        }
        Kind::Select(options) => (!options.contains(&value)).then_some("admin.settings.errors.invalid"),
        Kind::Secret => (value.chars().count() > 2000).then_some("admin.settings.errors.too_long"),
        Kind::Text if key.starts_with("site.") => {
            (value.len() > super::site_pages::CONTENT_LIMIT).then_some("admin.settings.errors.too_long")
        }
        Kind::Lines => (value.chars().count() > 4000).then_some("admin.settings.errors.too_long"),
        _ if value.chars().count() > 255 => Some("admin.settings.errors.too_long"),
        Kind::Email if !value.is_empty() && !looks_like_email(value) => Some(if key == "app.support_email" {
            "admin.settings.errors.support_email_invalid"
        } else {
            "admin.settings.errors.email_invalid"
        }),
        Kind::Text if key == "app.name" && value.is_empty() => Some("admin.settings.errors.name_required"),
        _ => None,
    }
}

fn looks_like_email(value: &str) -> bool {
    value.split_once('@').is_some_and(|(local, domain)| {
        !local.is_empty() && domain.contains('.') && !value.contains(char::is_whitespace)
    })
}

/// Validation errors by setting key (lang keys).
pub type Errors = HashMap<String, &'static str>;

/// Validates every value first; stores them all, in one transaction, only
/// when none is wrong. Secrets are encrypted; an empty one keeps the stored
/// value and `CLEAR_SECRET` removes it.
pub async fn update(values: &[(String, String)]) -> laravel::Result<Result<(), Errors>> {
    let mut errors = Errors::new();
    let mut safe = Vec::new();
    for (key, value) in values {
        let secret = spec(key).is_some_and(|field| field.kind == Kind::Secret);
        let value = match value.as_str() {
            "" if secret => continue,
            CLEAR_SECRET if secret => {
                safe.push((key, String::new()));
                continue;
            }
            _ if secret => value.as_str(),
            _ => value.trim(),
        };
        match invalid(key, value) {
            Some(error) => {
                errors.insert(key.clone(), error);
            }
            None if secret => safe.push((key, crypt::encrypt_string(value)?)),
            None => safe.push((key, value.to_string())),
        }
    }
    if !errors.is_empty() {
        return Ok(Err(errors));
    }
    db::transaction(async |_tx| {
        for (key, value) in &safe {
            let group = spec(key).map(|field| field.group).unwrap_or_default();
            let value = serde_json::Value::String(value.clone());
            match Setting::first_where(Setting::key.eq(*key)).await? {
                Some(mut row) => {
                    update!(row { value: value }).await?;
                }
                None => {
                    // In a savepoint: a save running beside this one may
                    // insert the key first; then this value replaces it.
                    let created = db::transaction(async |_| {
                        create!(Setting {
                            key: *key,
                            value: value.clone(),
                            group: group
                        })
                        .await
                    })
                    .await;
                    match created {
                        Ok(_) => {}
                        Err(error) if db::is_unique_violation(&error) => {
                            update!(Setting::query().filter(Setting::key.eq(*key)) { value: value }).await?;
                        }
                        Err(error) => return Err(error),
                    }
                }
            }
        }
        Ok(())
    })
    .await?;
    forget_cache().await;
    Ok(Ok(()))
}

/// `ADMIN_REQUIRE_MFA`, on in production when unset. Unlike the panel's
/// switch, operators cannot turn their TOTP off while it holds.
pub fn deployment_requires_admin_mfa() -> bool {
    let config = laravel::config();
    admin_mfa_by_env(config.section::<Site>().admin_require_mfa, config.app.env.as_str())
}

fn admin_mfa_by_env(explicit: Option<bool>, env: &str) -> bool {
    explicit.unwrap_or(env == "production")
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
        assert!(settings.features()["two_factor"]);
        assert_eq!(settings.int("limits.team_invites"), 5);
    }

    #[test]
    fn a_failed_read_keeps_the_last_known_rows() {
        let last = Mutex::new(None);
        let failed = || Err(laravel::Error::msg("down"));
        assert!(or_last_known(failed(), &last).is_err());
        or_last_known(Ok(HashMap::from([("app.maintenance".into(), "true".into())])), &last).unwrap();
        assert_eq!(or_last_known(failed(), &last).unwrap()["app.maintenance"], "true");
    }

    #[test]
    fn stored_values_win_and_bad_ints_use_the_default() {
        let settings = Settings {
            stored: Arc::new(HashMap::from([
                ("features.news".into(), "false".into()),
                ("login.daily_cap".into(), "x".into()),
            ])),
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
        assert_eq!(
            invalid("mail.from_address", "nope"),
            Some("admin.settings.errors.email_invalid")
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
        assert_eq!(invalid("features.kyc", "false"), None);
        assert_eq!(invalid("backup.disk", "ftp"), Some("admin.settings.errors.invalid"));
    }

    #[test]
    fn operator_mfa_is_required_in_production_unless_set() {
        assert!(admin_mfa_by_env(None, "production"));
        assert!(!admin_mfa_by_env(None, "local"));
        assert!(!admin_mfa_by_env(Some(false), "production"));
        assert!(admin_mfa_by_env(Some(true), "local"));
    }
}
