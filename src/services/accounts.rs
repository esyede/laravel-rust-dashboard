//! Self-service data export and account deletion (PRD M13, I17).

use laravel::db;
use laravel::model::update;
use serde_json::{Value, json};

use crate::models::{ActivityLog, ApiToken, Notification, Team, TeamInvitation, TeamUser, User};

#[derive(Debug, thiserror::Error)]
pub enum AccountError {
    #[error("settings.profile.delete_owns_teams")]
    OwnsTeams,
}

/// Everything stored about the member, and nothing about anyone else.
pub async fn export(user: &User) -> laravel::Result<Value> {
    let mut memberships = Vec::new();
    for membership in TeamUser::query()
        .filter(TeamUser::user_id.eq(user.id))
        .order_by(TeamUser::id.desc())
        .get()
        .await?
    {
        if let Some(team) = Team::find(membership.team_id).await? {
            memberships.push(json!({
                "team_id": team.id,
                "team_name": team.name,
                "role": membership.role,
                "joined_at": membership.created_at,
            }));
        }
    }
    let invitations: Vec<Value> = TeamInvitation::query()
        .filter(TeamInvitation::email.eq(&user.email))
        .order_by(TeamInvitation::id.desc())
        .get()
        .await?
        .into_iter()
        .map(|i| {
            json!({
                "team_id": i.team_id, "email": i.email, "role": i.role, "invited_by": i.invited_by,
                "expires_at": i.expires_at, "accepted_at": i.accepted_at, "created_at": i.created_at,
            })
        })
        .collect();
    let notifications = Notification::query()
        .filter(Notification::user_id.eq(user.id))
        .order_by(Notification::id.desc())
        .get()
        .await?;
    let api_tokens: Vec<Value> = ApiToken::query()
        .filter(ApiToken::user_id.eq(user.id))
        .order_by(ApiToken::id.desc())
        .get()
        .await?
        .into_iter()
        .map(|t| {
            json!({
                "id": t.id, "team_id": t.team_id, "name": t.name, "last_used_at": t.last_used_at,
                "expires_at": t.expires_at, "revoked_at": t.revoked_at, "created_at": t.created_at,
            })
        })
        .collect();
    let activity_logs = ActivityLog::query()
        .filter(ActivityLog::actor_type.eq("user") & ActivityLog::actor_id.eq(user.id))
        .order_by(ActivityLog::id.desc())
        .get()
        .await?;

    Ok(json!({
        "profile": {
            "id": user.id, "name": user.name, "email": user.email, "locale": user.locale,
            "timezone": user.timezone, "current_team_id": user.current_team_id,
            "email_verified_at": user.email_verified_at, "last_login_at": user.last_login_at,
            "created_at": user.created_at, "updated_at": user.updated_at,
        },
        "consents": { "terms_accepted_at": user.terms_accepted_at },
        "memberships": memberships,
        "invitations": invitations,
        "notifications": notifications,
        "api_tokens": api_tokens,
        "activity_logs": activity_logs,
        "kyc": crate::services::kyc::export_rows(user).await?,
    }))
}

/// Hard delete with cascades; refused while the member owns a team. Their
/// audit rows stay, anonymized.
pub async fn delete(user: User) -> laravel::Result<Result<(), AccountError>> {
    if Team::query().filter(Team::owner_id.eq(user.id)).exists().await? {
        return Ok(Err(AccountError::OwnsTeams));
    }
    crate::services::kyc::delete_for_user(&user).await?;
    db::transaction(async |_tx| {
        let rows = ActivityLog::query()
            .filter(ActivityLog::actor_type.eq("user") & ActivityLog::actor_id.eq(user.id))
            .get()
            .await?;
        for mut row in rows {
            let mut properties = row
                .properties
                .clone()
                .filter(Value::is_object)
                .unwrap_or_else(|| json!({}));
            properties["anonymized"] = json!(true);
            update!(row {
                actor_id: None::<u64>,
                actor_type: "system",
                properties: properties
            })
            .await?;
        }
        TeamInvitation::query()
            .filter(TeamInvitation::email.eq(&user.email))
            .delete()
            .await?;
        user.delete().await?;
        Ok(())
    })
    .await?;
    Ok(Ok(()))
}
