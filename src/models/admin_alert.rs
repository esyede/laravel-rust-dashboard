use laravel::model::model;
use laravel::time::Timestamp;

/// One alert sent to the admins: what went wrong and how often.
#[model]
pub struct AdminAlert {
    pub id: u64,
    /// See `admin_alerts::kind`.
    pub kind: String,
    #[default]
    pub count: u64,
    pub created_at: Option<Timestamp>,
}
