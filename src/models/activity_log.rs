use laravel::model::model;
use laravel::time::Timestamp;

/// One append-only audit row (§5). Rows are never updated.
#[model]
pub struct ActivityLog {
    pub id: u64,
    /// `user`, `admin` or `system`.
    pub actor_type: String,
    pub actor_id: Option<u64>,
    pub team_id: Option<u64>,
    pub action: String,
    /// The part of `action` before its first dot ("auth" for "auth.login").
    #[default]
    pub category: String,
    pub subject_type: Option<String>,
    pub subject_id: Option<u64>,
    pub properties: Option<serde_json::Value>,
    #[default]
    pub ip: String,
    #[default]
    pub user_agent: String,
    pub created_at: Timestamp,
}

impl ActivityLog {
    /// The category of an action: the part before its first dot, or the action itself.
    pub fn category_of(action: &str) -> &str {
        action.split_once('.').map_or(action, |(category, _)| category)
    }
}
