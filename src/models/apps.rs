use laravel::model::model;
use laravel::time::Timestamp;
use laravel::time::civil::Date;

use crate::services::team::{ROLE_ADMIN, ROLE_OWNER, ROLE_VIEWER};

/// An application a team switched on.
#[model]
pub struct TeamApp {
    pub id: u64,
    pub team_id: u64,
    pub app: String,
    pub enabled_by: Option<u64>,
    pub created_at: Timestamp,
}

/// A note of the Notes app. `body` is sanitized editor HTML.
#[model]
pub struct Note {
    pub id: u64,
    pub team_id: u64,
    /// The author; NULL once their account is deleted.
    pub user_id: Option<u64>,
    pub title: String,
    pub body: String,
    pub pinned_at: Option<Timestamp>,
    pub updated_by: Option<u64>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl Note {
    /// Every member but a viewer edits the team's notes; only the author
    /// and the team's managers delete one.
    pub fn can_delete(&self, user_id: u64, role: &str) -> bool {
        is_manager(role) || (role != ROLE_VIEWER && self.user_id == Some(user_id))
    }
}

/// A to-do of the Tasks app.
#[model]
pub struct Task {
    pub id: u64,
    pub team_id: u64,
    pub title: String,
    pub description: Option<String>,
    /// `low`, `normal` or `high`.
    #[default]
    pub priority: String,
    pub assignee_id: Option<u64>,
    pub created_by: Option<u64>,
    pub due_on: Option<Date>,
    pub due_notified_at: Option<Timestamp>,
    pub completed_at: Option<Timestamp>,
    pub completed_by: Option<u64>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl Task {
    /// The creator and the team's managers delete a task.
    pub fn can_delete(&self, user_id: u64, role: &str) -> bool {
        is_manager(role) || (role != ROLE_VIEWER && self.created_by == Some(user_id))
    }
}

/// A scheduled message of the Reminders app.
#[model]
pub struct Reminder {
    pub id: u64,
    pub team_id: u64,
    /// The author; a `me` reminder goes to them alone.
    pub user_id: Option<u64>,
    pub title: String,
    pub note: Option<String>,
    /// `me` or `team`.
    pub audience: String,
    /// `once`, `daily`, `weekly` or `monthly`.
    pub frequency: String,
    pub timezone: String,
    pub starts_at: Timestamp,
    /// NULL once it went out for the last time or was stopped.
    pub next_run_at: Option<Timestamp>,
    pub last_sent_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl Reminder {
    /// The author and the team's managers change or delete a reminder.
    pub fn can_manage(&self, user_id: u64, role: &str) -> bool {
        is_manager(role) || (role != ROLE_VIEWER && self.user_id == Some(user_id))
    }
}

fn is_manager(role: &str) -> bool {
    role == ROLE_OWNER || role == ROLE_ADMIN
}
