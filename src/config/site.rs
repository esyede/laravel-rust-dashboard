use laravel::config::Section;

/// Application settings read from the environment.
#[derive(Debug, Clone, Section)]
pub struct Site {
    /// The locale of guests and new accounts.
    #[env("APP_LOCALE", default = "en")]
    pub locale: String,

    /// The login form's timing check; tests and load tests turn it off.
    #[env("HTTP_BOT_CHECKS", default = true)]
    pub bot_checks: bool,

    /// Points TriPay calls elsewhere (a local mock); empty = by mode.
    #[env("TRIPAY_BASE_URL", default = "")]
    pub tripay_base_url: String,

    /// When the scheduler backs up (a cron line, the app's timezone).
    #[env("BACKUP_SCHEDULE", default = "30 2 * * *")]
    pub backup_schedule: String,

    /// Operators must enroll in TOTP before using the panel. Unset, it is
    /// on in production only, so a mailbox alone never opens the panel there.
    #[env("ADMIN_REQUIRE_MFA")]
    pub admin_require_mfa: Option<bool>,

    #[env("BACKUP_MAX_AGE_HOURS", default = 30)]
    pub backup_max_age_hours: u32,

    #[env("AUDIT_LOG_EXPORT", default = false)]
    pub audit_log_export: bool,

    /// When the scheduler prunes old rows (a cron line).
    #[env("PRUNE_SCHEDULE", default = "0 3 * * *")]
    pub prune_schedule: String,

    /// How long settings rows stay in the cache store; 0 reads the table
    /// every time.
    #[env("SETTINGS_CACHE_TTL", default = 30)]
    pub settings_cache_ttl: u64,

    /// Load balancers whose header names the client: comma separated IPs
    /// or networks (anything else is skipped). Empty trusts none, so the
    /// socket address is the client.
    #[env("HTTP_TRUSTED_PROXIES", default = "")]
    pub trusted_proxies: String,

    /// The header a trusted proxy names the client in. Empty reads none,
    /// so the socket address is the client. `X-Forwarded-For` is read
    /// right to left; a single-value header (`X-Real-IP`,
    /// `CF-Connecting-IP`) must hold one valid address.
    #[env("HTTP_PROXY_HEADER", default = "")]
    pub proxy_header: String,

    /// Brotli/gzip responses; off when a proxy in front already compresses.
    #[env("HTTP_COMPRESS", default = true)]
    pub compress: bool,

    /// Seconds a request may take; above the payment gateway's 8s timeout,
    /// so creating a payment never times out half way.
    #[env("HTTP_REQUEST_TIMEOUT", default = 10)]
    pub request_timeout: u64,
}

/// Environment fallbacks of settings the admin panel has no value for yet:
/// the S3 bucket uploads already use, and the Google OAuth client every
/// installation of the app shares.
#[derive(Debug, Clone, Section)]
pub struct SettingEnv {
    #[env("AWS_ACCESS_KEY_ID")]
    pub aws_access_key_id: Option<String>,
    #[env("AWS_SECRET_ACCESS_KEY")]
    pub aws_secret_access_key: Option<String>,
    #[env("AWS_DEFAULT_REGION")]
    pub aws_default_region: Option<String>,
    #[env("AWS_BUCKET")]
    pub aws_bucket: Option<String>,
    #[env("AWS_ENDPOINT")]
    pub aws_endpoint: Option<String>,
    #[env("AWS_USE_PATH_STYLE_ENDPOINT")]
    pub aws_use_path_style_endpoint: Option<String>,
    /// Older spellings of the three above, read when those are not set.
    #[env("AWS_ACCESS_KEY_SECRET")]
    pub aws_access_key_secret: Option<String>,
    #[env("AWS_REGION")]
    pub aws_region: Option<String>,
    #[env("AWS_USE_PATH_STYLE")]
    pub aws_use_path_style: Option<String>,
    #[env("GDRIVE_CLIENT_ID")]
    pub gdrive_client_id: Option<String>,
    #[env("GDRIVE_CLIENT_SECRET")]
    pub gdrive_client_secret: Option<String>,
}

impl SettingEnv {
    pub fn get(&self, name: &str) -> Option<&str> {
        let value = match name {
            "AWS_ACCESS_KEY_ID" => &self.aws_access_key_id,
            "AWS_SECRET_ACCESS_KEY" => return or_older(&self.aws_secret_access_key, &self.aws_access_key_secret),
            "AWS_DEFAULT_REGION" => return or_older(&self.aws_default_region, &self.aws_region),
            "AWS_BUCKET" => &self.aws_bucket,
            "AWS_ENDPOINT" => &self.aws_endpoint,
            "AWS_USE_PATH_STYLE_ENDPOINT" => {
                return or_older(&self.aws_use_path_style_endpoint, &self.aws_use_path_style);
            }
            "GDRIVE_CLIENT_ID" => &self.gdrive_client_id,
            "GDRIVE_CLIENT_SECRET" => &self.gdrive_client_secret,
            _ => return None,
        };
        value.as_deref()
    }
}

fn or_older<'a>(current: &'a Option<String>, older: &'a Option<String>) -> Option<&'a str> {
    current
        .as_deref()
        .filter(|value| !value.trim().is_empty())
        .or(older.as_deref())
}
