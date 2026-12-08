use laravel::config::Section;

/// Application settings read from the environment (Go `config/app.go`, `config/http.go`).
#[derive(Debug, Clone, Section)]
pub struct Site {
    /// The locale of guests and new accounts.
    #[env("APP_LOCALE", default = "en")]
    pub locale: String,

    /// The login form's timing check; tests and load tests turn it off.
    #[env("BOT_CHECKS", default = true)]
    pub bot_checks: bool,
}
