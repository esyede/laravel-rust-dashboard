use laravel::model::model;
use laravel::time::Timestamp;

/// One mail the app sent, and what became of it.
#[model]
pub struct MailLog {
    pub id: u64,
    pub template: String,
    pub recipient: String,
    pub subject: String,
    /// See `mail_log::status`.
    pub status: String,
    #[default]
    pub attempts: u32,
    pub error: Option<String>,
    pub sent_at: Option<Timestamp>,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}
