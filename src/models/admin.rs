use laravel::crypt::Encrypted;
use laravel::db::Json;
use laravel::model::model;
use laravel::time::Timestamp;

/// A platform operator (D8). Admins never self-register and never belong to teams.
#[model]
pub struct Admin {
    pub id: u64,
    #[default]
    pub name: String,
    pub email: String,
    #[default]
    pub locale: String,
    pub email_verified_at: Option<Timestamp>,
    pub last_login_at: Option<Timestamp>,
    pub suspended_at: Option<Timestamp>,
    #[serde(skip)]
    pub totp_secret: Option<Encrypted<String>>,
    pub totp_confirmed_at: Option<Timestamp>,
    #[serde(skip)]
    pub recovery_codes: Option<Json<Vec<String>>>,
    /// Only the two-factor service moves it, atomically with a query update (I16).
    #[default]
    #[serde(skip)]
    pub totp_last_step: i64,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
