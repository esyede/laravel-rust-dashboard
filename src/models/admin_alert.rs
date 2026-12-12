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

/// The test job last sent to a queue, and when a worker ran it.
#[model]
pub struct QueueHeartbeat {
    pub id: u64,
    pub connection: String,
    pub queue: String,
    pub sent_at: Timestamp,
    pub seen_at: Option<Timestamp>,
}
