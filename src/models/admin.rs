use laravel::auth::Authenticatable;
use laravel::crypt::Encrypted;
use laravel::db::Json;
use laravel::hash::PasswordHash;
use laravel::model::model;
use laravel::time::Timestamp;

/// A platform operator. Admins never self-register and never belong to teams.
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
    /// Only the two-factor service moves it, atomically with a query update.
    #[default]
    #[serde(skip)]
    pub totp_last_step: i64,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Admins are not the session guard's users: `middleware::admin` finds them
/// by the session's `admin_id` so a member and an admin can be signed in
/// side by side.
impl Authenticatable for Admin {
    type Id = u64;

    fn auth_id(&self) -> u64 {
        self.id
    }

    fn auth_password(&self) -> Option<&PasswordHash> {
        None
    }

    fn remember_token(&self) -> Option<&str> {
        None
    }
}

/// A token an admin gave an AI client to read the panel over MCP.
#[model]
pub struct AdminMcpToken {
    pub id: u64,
    pub admin_id: u64,
    pub name: String,
    #[serde(skip)]
    pub token_hash: String,
    pub last_used_at: Option<Timestamp>,
    pub expires_at: Timestamp,
    pub created_at: Timestamp,
}
