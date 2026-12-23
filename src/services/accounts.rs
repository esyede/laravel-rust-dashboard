//! Self-service data export and account deletion.

use std::collections::BTreeMap;

use laravel::db::{self, col};
use laravel::model::update;
use serde_json::{Value, json};

use laravel::time::Timestamp;

use crate::models::{
    ActivityLog, ApiToken, Note, Notification, Passkey, Reminder, Task, Team, TeamInvitation, TeamUser, User,
};
use crate::services::settings::Settings;

#[derive(Debug, thiserror::Error)]
pub enum AccountError {
    #[error("settings.profile.delete_owns_teams")]
    OwnsTeams,
}

/// A stored time in the member's zone as RFC 3339; null when unset.
pub fn export_time(zone: &str, at: impl Into<Option<Timestamp>>) -> Value {
    let Some(at) = at.into() else {
        return Value::Null;
    };
    match at.in_tz(zone) {
        Ok(local) if local.offset().seconds() == 0 => local.strftime("%Y-%m-%dT%H:%M:%SZ").to_string().into(),
        Ok(local) => local.strftime("%Y-%m-%dT%H:%M:%S%:z").to_string().into(),
        Err(_) => at.to_string().into(),
    }
}

/// Everything stored about the member, and nothing about anyone else.
/// Times are written in the member's own display zone.
pub async fn export(user: &User) -> laravel::Result<Value> {
    let zone = Settings::load().await?.member_zone(&user.timezone);
    let at = |time: Option<Timestamp>| export_time(&zone, time);
    let joined = TeamUser::query()
        .filter(TeamUser::user_id.eq(user.id))
        .order_by(TeamUser::id.desc())
        .get()
        .await?;
    let teams = Team::find_many(joined.iter().map(|m| m.team_id).collect::<Vec<_>>()).await?;
    let memberships: Vec<Value> = joined
        .iter()
        .filter_map(|membership| {
            let team = teams.iter().find(|team| team.id == membership.team_id)?;
            Some(json!({
                "team_id": team.id,
                "team_name": team.name,
                "role": membership.role,
                "joined_at": at(Some(membership.created_at)),
            }))
        })
        .collect();
    let invitations: Vec<Value> = TeamInvitation::query()
        .filter(TeamInvitation::email.eq(&user.email))
        .order_by(TeamInvitation::id.desc())
        .get()
        .await?
        .into_iter()
        .map(|i| {
            json!({
                "team_id": i.team_id, "email": i.email, "role": i.role, "invited_by": i.invited_by,
                "expires_at": at(i.expires_at.into()), "accepted_at": at(i.accepted_at),
                "created_at": at(i.created_at.into()),
            })
        })
        .collect();
    let notifications: Vec<Value> = Notification::query()
        .filter(Notification::user_id.eq(user.id))
        .order_by(Notification::id.desc())
        .get()
        .await?
        .into_iter()
        .map(|n| {
            json!({
                "id": n.id, "type": n.kind, "title": n.title, "body": n.body, "data": n.data,
                "read_at": at(n.read_at), "created_at": at(Some(n.created_at)),
            })
        })
        .collect();
    // Metadata only: token hashes and passkey public keys stay in the
    // database.
    let api_tokens: Vec<Value> = ApiToken::query()
        .filter(ApiToken::user_id.eq(user.id))
        .order_by(ApiToken::id.desc())
        .get()
        .await?
        .into_iter()
        .map(|t| {
            json!({
                "id": t.id, "team_id": t.team_id, "name": t.name, "last_used_at": at(t.last_used_at),
                "expires_at": at(t.expires_at), "revoked_at": at(t.revoked_at),
                "created_at": at(t.created_at.into()),
            })
        })
        .collect();
    let passkeys: Vec<Value> = Passkey::query()
        .filter(Passkey::user_id.eq(user.id))
        .order_by(Passkey::id)
        .get()
        .await?
        .into_iter()
        .map(|p| {
            json!({
                "id": p.id, "name": p.name, "last_used_at": at(p.last_used_at),
                "created_at": at(Some(p.created_at)),
            })
        })
        .collect();
    let activity_logs: Vec<Value> = ActivityLog::query()
        .filter(ActivityLog::actor_type.eq("user") & ActivityLog::actor_id.eq(user.id))
        .order_by(ActivityLog::id.desc())
        .get()
        .await?
        .into_iter()
        .map(|row| {
            json!({
                "id": row.id, "action": row.action, "subject_type": row.subject_type,
                "subject_id": row.subject_id, "team_id": row.team_id, "properties": row.properties,
                "ip": row.ip, "user_agent": row.user_agent, "created_at": at(Some(row.created_at)),
            })
        })
        .collect();
    let notes: Vec<Value> = Note::query()
        .filter(Note::user_id.eq(user.id))
        .order_by(Note::id.desc())
        .get()
        .await?
        .into_iter()
        .map(|n| {
            json!({
                "id": n.id, "team_id": n.team_id, "title": n.title, "body": n.body,
                "created_at": at(Some(n.created_at)), "updated_at": at(Some(n.updated_at)),
            })
        })
        .collect();
    let tasks: Vec<Value> = Task::query()
        .filter(Task::created_by.eq(user.id) | Task::assignee_id.eq(user.id))
        .order_by(Task::id.desc())
        .get()
        .await?
        .into_iter()
        .map(|t| {
            json!({
                "id": t.id, "team_id": t.team_id, "title": t.title, "description": t.description,
                "priority": t.priority, "created_by_me": t.created_by == Some(user.id),
                "assigned_to_me": t.assignee_id == Some(user.id), "due_on": t.due_on.map(|day| day.to_string()),
                "completed_at": at(t.completed_at), "created_at": at(Some(t.created_at)),
            })
        })
        .collect();
    let reminders: Vec<Value> = Reminder::query()
        .filter(Reminder::user_id.eq(user.id))
        .order_by(Reminder::id.desc())
        .get()
        .await?
        .into_iter()
        .map(|r| {
            json!({
                "id": r.id, "team_id": r.team_id, "title": r.title, "note": r.note, "audience": r.audience,
                "frequency": r.frequency, "next_run_at": at(r.next_run_at), "created_at": at(Some(r.created_at)),
            })
        })
        .collect();

    Ok(json!({
        "profile": {
            "id": user.id, "name": user.name, "email": user.email, "locale": user.locale,
            "timezone": zone, "current_team_id": user.current_team_id,
            "email_verified_at": at(user.email_verified_at), "last_login_at": at(user.last_login_at),
            "created_at": at(user.created_at.into()), "updated_at": at(user.updated_at.into()),
        },
        "consents": { "terms_accepted_at": at(user.terms_accepted_at) },
        "kyc": crate::services::kyc::export_rows(user, &zone).await?,
        "memberships": memberships,
        "invitations": invitations,
        "notifications": notifications,
        "api_tokens": api_tokens,
        "passkeys": passkeys,
        "activity_logs": activity_logs,
        "notes": notes,
        "tasks": tasks,
        "reminders": reminders,
    }))
}

#[derive(db::FromRow)]
struct Properties {
    id: u64,
    #[db(json)]
    properties: Option<Value>,
}

/// One UPDATE per distinct result and batch of ids, not per row: most rows
/// share their properties (none at all, typically).
async fn anonymize_activity(user_id: u64) -> laravel::Result<()> {
    let rows: Vec<Properties> = db::table("activity_logs")
        .select(["id", "properties"])
        .filter(col("actor_type").eq("user") & col("actor_id").eq(user_id))
        .get()
        .await?;
    let mut groups: BTreeMap<String, (Value, Vec<u64>)> = BTreeMap::new();
    for row in rows {
        let mut properties = row.properties.filter(Value::is_object).unwrap_or_else(|| json!({}));
        properties["anonymized"] = json!(true);
        groups
            .entry(properties.to_string())
            .or_insert_with(|| (properties, Vec::new()))
            .1
            .push(row.id);
    }
    for (properties, ids) in groups.into_values() {
        for chunk in ids.chunks(500) {
            update!(ActivityLog::query().filter(ActivityLog::id.is_in(chunk.to_vec())) {
                actor_id: None::<u64>,
                actor_type: "system",
                properties: properties.clone()
            })
            .await?;
        }
    }
    Ok(())
}

/// Hard delete with cascades; refused while the member owns a team. Their
/// audit rows stay, anonymized. `false` when a concurrent delete got there
/// first, so the caller does not announce it twice.
pub async fn delete(user: User) -> laravel::Result<Result<bool, AccountError>> {
    // Rows go with the account; the files only once that has committed, so
    // a failed delete keeps the images its rows point to.
    let files = db::transaction(async |_tx| {
        // The user's row is locked so a team created meanwhile is seen here,
        // and its address read again: an email change confirmed since the
        // request began moved the invitations to the new one.
        let Some(email) = db::table("users")
            .filter(col("id").eq(user.id))
            .lock_for_update()
            .value::<String>("email")
            .await?
        else {
            return Ok(Some(None));
        };
        if Team::query().filter(Team::owner_id.eq(user.id)).exists().await? {
            return Ok(None);
        }
        let files = crate::services::kyc::delete_rows_for(&user).await?;
        anonymize_activity(user.id).await?;
        // Their own reminders would have no one left to go to.
        Reminder::query()
            .filter(Reminder::user_id.eq(user.id) & Reminder::audience.eq(crate::services::reminders::AUDIENCE_ME))
            .delete()
            .await?;
        TeamInvitation::query()
            .filter(TeamInvitation::email.eq(&email))
            .delete()
            .await?;
        user.delete().await?;
        Ok(Some(Some(files)))
    })
    .await?;
    let Some(files) = files else {
        return Ok(Err(AccountError::OwnsTeams));
    };
    let Some(files) = files else {
        return Ok(Ok(false));
    };
    crate::services::kyc::remove_files(&files).await;
    Ok(Ok(true))
}
