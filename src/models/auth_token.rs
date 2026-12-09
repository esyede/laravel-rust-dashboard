use laravel::model::model;
use laravel::time::Timestamp;

/// A single-use magic link of a member (login, signup or email change). Only its SHA-256 hash is stored.
#[model]
pub struct AuthToken {
    pub id: u64,
    pub user_id: Option<u64>,
    pub email: String,
    /// `login`, `signup` or `email_change`.
    pub purpose: String,
    /// The register form's name, on a signup link.
    pub name: Option<String>,
    #[serde(skip)]
    pub token_hash: String,
    pub expires_at: Option<Timestamp>,
    pub used_at: Option<Timestamp>,
    pub created_at: Option<Timestamp>,
}

/// A single-use magic link of an admin. Only its SHA-256 hash is stored.
#[model]
pub struct AdminAuthToken {
    pub id: u64,
    pub admin_id: Option<u64>,
    pub email: String,
    #[serde(skip)]
    pub token_hash: String,
    pub expires_at: Option<Timestamp>,
    pub used_at: Option<Timestamp>,
    pub created_at: Option<Timestamp>,
}
