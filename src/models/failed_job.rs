use laravel::model::model;
use laravel::time::Timestamp;

/// A queued job that failed for good, as the queue worker keeps it.
#[model]
pub struct FailedJob {
    pub id: u64,
    pub job_id: String,
    pub connection: String,
    pub queue: String,
    pub payload: String,
    pub error: String,
    pub failed_at: Timestamp,
}
