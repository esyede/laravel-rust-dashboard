use laravel::model::model;
use laravel::time::Timestamp;

#[model]
pub struct Team {
    pub id: u64,
    pub name: String,
    pub owner_id: u64,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// A membership. A user belongs to at most one team (unique `user_id`).
#[model(table = "team_user")]
pub struct TeamUser {
    pub id: u64,
    pub team_id: u64,
    pub user_id: u64,
    /// `owner`, `admin`, `editor` or `viewer`.
    pub role: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[model]
pub struct TeamInvitation {
    pub id: u64,
    pub team_id: u64,
    pub email: String,
    /// `admin`, `editor` or `viewer`.
    pub role: String,
    #[serde(skip)]
    pub token_hash: String,
    pub invited_by: u64,
    pub expires_at: Timestamp,
    pub accepted_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// A team-scoped Bearer credential (D13, I15). Only the SHA-256 hash is stored.
#[model]
pub struct ApiToken {
    pub id: u64,
    pub user_id: u64,
    pub team_id: u64,
    pub name: String,
    #[serde(skip)]
    pub token_hash: String,
    pub last_used_at: Option<Timestamp>,
    pub expires_at: Option<Timestamp>,
    pub revoked_at: Option<Timestamp>,
    pub created_at: Timestamp,
}
