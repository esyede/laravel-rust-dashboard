//! The audit trail: who did what, from where.

use std::future::IntoFuture;

use laravel::db;
use laravel::http::Request;
use laravel::model::create;
use serde_json::{Value, json};

use crate::config::site::Site;

use laravel::time::Timestamp;
use serde::Serialize;

use crate::models::{ActivityLog, Admin, User};
use crate::services::admin_auth;

/// One audit row by the signed-in member `actor_id`. Failures are logged,
/// never surfaced: the action itself already happened. Money actions use
/// `audited_admin` instead, which commits the row with the action.
pub struct Entry<'a> {
    pub action: &'a str,
    pub subject_type: &'a str,
    pub subject_id: u64,
    pub team_id: Option<u64>,
    pub properties: Option<Value>,
}

impl<'a> Entry<'a> {
    /// An action on the member's own account.
    pub fn user(action: &'a str, user_id: u64) -> Self {
        Self {
            action,
            subject_type: "user",
            subject_id: user_id,
            team_id: None,
            properties: None,
        }
    }

    /// An action on a team, shown in that team's feed.
    pub fn team(action: &'a str, team_id: u64) -> Self {
        Self {
            action,
            subject_type: "team",
            subject_id: team_id,
            team_id: Some(team_id),
            properties: None,
        }
    }

    /// An action of an admin on a member account (panel actions).
    pub fn on_user(action: &'a str, user_id: u64) -> Self {
        Self::user(action, user_id)
    }

    /// A panel-wide action (settings, features, logs, backups): no subject.
    pub fn panel(action: &'a str) -> Self {
        Self {
            action,
            subject_type: "",
            subject_id: 0,
            team_id: None,
            properties: None,
        }
    }

    /// An action of an admin on itself (sign-in, own second factor).
    pub fn admin(action: &'a str, admin_id: u64) -> Self {
        Self {
            action,
            subject_type: "admin",
            subject_id: admin_id,
            team_id: None,
            properties: None,
        }
    }

    pub fn with(mut self, properties: Value) -> Self {
        self.properties = Some(properties);
        self
    }
}

/// Records a member's action. While an admin views the app as the member,
/// the admin is the actor.
pub async fn log(request: &Request, actor_id: u64, entry: Entry<'_>) {
    let impersonator = request
        .session()
        .ok()
        .and_then(|session| session.get::<u64>(admin_auth::IMPERSONATOR_KEY));
    match impersonator {
        Some(admin_id) => record(request, "admin", Some(admin_id), entry).await,
        None => record(request, "user", Some(actor_id), entry).await,
    }
}

/// Records an admin's action in the panel.
pub async fn log_admin(request: &Request, admin_id: u64, entry: Entry<'_>) {
    record(request, "admin", Some(admin_id), entry).await;
}

/// Records an action with no signed-in actor (a guest declining by link).
pub async fn log_system(request: &Request, entry: Entry<'_>) {
    record(request, "system", None, entry).await;
}

/// Runs an admin's action on money and writes its audit row in the same
/// transaction: when the row cannot be written, the action is undone, so a
/// grant, payment or cancellation never goes unrecorded.
pub async fn audited_admin<T, E>(
    request: &Request,
    admin_id: u64,
    entry: Entry<'_>,
    action: impl Future<Output = laravel::Result<Result<T, E>>>,
) -> laravel::Result<Result<T, E>> {
    // Boxed: billing actions are deep futures, kept off the request's stack.
    let action = Box::pin(action);
    let (done, row_id) = Box::pin(db::transaction(async |_| {
        let done = action.await?;
        let row_id = match &done {
            Ok(_) => Some(insert(request, "admin", Some(admin_id), &entry).await?),
            Err(_) => None,
        };
        Ok((done, row_id))
    }))
    .await?;
    if row_id.is_some() {
        export("admin", Some(admin_id), &entry, row_id);
    }
    Ok(done)
}

async fn record(request: &Request, actor_type: &str, actor_id: Option<u64>, entry: Entry<'_>) {
    let row_id = match insert(request, actor_type, actor_id, &entry).await {
        Ok(id) => Some(id),
        Err(error) => {
            tracing::error!(%error, action = entry.action, "activity log failed");
            None
        }
    };
    export(actor_type, actor_id, &entry, row_id);
}

async fn insert(request: &Request, actor_type: &str, actor_id: Option<u64>, entry: &Entry<'_>) -> laravel::Result<u64> {
    let user_agent = request.header("user-agent").unwrap_or_default();
    let category = entry.action.split('.').next().unwrap_or_default();
    let row = Box::pin(
        create!(ActivityLog {
            actor_type: actor_type,
            actor_id: actor_id,
            team_id: entry.team_id,
            action: entry.action,
            category: category,
            subject_type: (!entry.subject_type.is_empty()).then_some(entry.subject_type),
            subject_id: (!entry.subject_type.is_empty()).then_some(entry.subject_id),
            properties: entry.properties.clone(),
            ip: truncate(&request.ip().to_string(), 45),
            user_agent: truncate(user_agent, 255),
            created_at: laravel::now(),
        })
        .into_future(),
    )
    .await?;
    Ok(row.id)
}

fn export(actor_type: &str, actor_id: Option<u64>, entry: &Entry<'_>, row_id: Option<u64>) {
    if !laravel::config().section::<Site>().audit_log_export {
        return;
    }
    let target = match entry.action {
        "admin.backup_downloaded" | "admin.backup_deleted" => Some("archive"),
        "admin.kyc_file_viewed" => Some("file_kind"),
        _ => None,
    };
    let target = target.zip(
        entry
            .properties
            .as_ref()
            .and_then(|properties| properties.get("file"))
            .cloned(),
    );
    let mut event = json!({
        "action": entry.action,
        "actor_type": actor_type,
        "actor_id": actor_id,
        "team_id": entry.team_id,
        "subject_type": entry.subject_type,
        "subject_id": (!entry.subject_type.is_empty()).then_some(entry.subject_id),
        "activity_id": row_id,
    });
    if let Some((key, value)) = target {
        event[key] = value;
    }
    emit(event);
}

pub fn backup_restored(snapshot_at: &str) {
    if laravel::config().section::<Site>().audit_log_export {
        emit(json!({
            "action": "backup.restored", "actor_type": "console", "snapshot_at": snapshot_at,
        }));
    }
}

pub fn operator_access_changed(action: &str, id: u64, role: &str) {
    if laravel::config().section::<Site>().audit_log_export {
        emit(json!({
            "action": action, "actor_type": "console", "subject_type": "admin",
            "subject_id": id, "access_role": role,
        }));
    }
}

fn emit(mut event: Value) {
    event["occurred_at"] = json!(laravel::now().timestamp().to_string());
    tracing::info!(audit_event = %event, "audit.event");
}

fn truncate(value: &str, max: usize) -> String {
    value.chars().take(max).collect()
}

/// An audit row as a feed line: the action and who did it, by name.
#[derive(Serialize)]
pub struct FeedEntry {
    pub action: String,
    pub actor_type: String,
    /// The actor's name, else their email; "" when the actor is gone.
    pub actor_name: String,
    pub created_at: Timestamp,
}

/// The members and admins behind a page of audit rows, loaded in two queries.
pub struct Actors {
    users: Vec<User>,
    admins: Vec<Admin>,
}

impl Actors {
    pub async fn of(rows: &[ActivityLog]) -> laravel::Result<Self> {
        let ids_of = |kind: &str| -> Vec<u64> {
            rows.iter()
                .filter(|row| row.actor_type == kind)
                .filter_map(|row| row.actor_id)
                .collect()
        };
        Ok(Self {
            users: User::find_many(ids_of("user")).await?,
            admins: Admin::find_many(ids_of("admin")).await?,
        })
    }

    /// The actor's name, else their email; "" when the actor is gone.
    pub fn name(&self, row: &ActivityLog) -> String {
        let display = |name: &str, email: &str| if name.is_empty() { email } else { name }.to_string();
        match (row.actor_type.as_str(), row.actor_id) {
            ("user", Some(id)) => self
                .users
                .iter()
                .find(|u| u.id == id)
                .map(|u| display(&u.name, &u.email)),
            ("admin", Some(id)) => self
                .admins
                .iter()
                .find(|a| a.id == id)
                .map(|a| display(&a.name, &a.email)),
            _ => None,
        }
        .unwrap_or_default()
    }

    pub fn entry(&self, row: ActivityLog) -> FeedEntry {
        FeedEntry {
            actor_name: self.name(&row),
            action: row.action,
            actor_type: row.actor_type,
            created_at: row.created_at,
        }
    }
}

pub async fn feed(rows: Vec<ActivityLog>) -> laravel::Result<Vec<FeedEntry>> {
    let actors = Actors::of(&rows).await?;
    Ok(rows.into_iter().map(|row| actors.entry(row)).collect())
}
