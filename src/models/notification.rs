use laravel::model::model;
use laravel::time::Timestamp;

/// A user-scoped in-app message (D12, I14). Append-only except `read_at`.
#[model]
pub struct Notification {
    pub id: u64,
    pub user_id: u64,
    #[column("type")]
    #[serde(rename = "type")]
    pub kind: String,
    pub title: String,
    pub body: String,
    pub data: Option<serde_json::Value>,
    pub read_at: Option<Timestamp>,
    pub created_at: Timestamp,
}
