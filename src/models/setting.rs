use laravel::model::model;
use laravel::time::Timestamp;

/// One whitelisted runtime setting (D10, I12). Values are JSON scalars.
#[model]
pub struct Setting {
    pub id: u64,
    pub key: String,
    pub value: Option<serde_json::Value>,
    #[default]
    pub group: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
