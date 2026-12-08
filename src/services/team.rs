//! Teams, roles and capabilities (PRD D3, D11, I1, I2, I7; Go
//! `team_service.go` + `team_permission.go`).

use laravel::db;
use laravel::model::{create, update};

use crate::models::{ApiToken, Team, TeamUser, User};
use crate::services::notifications::notify;

pub const ROLE_OWNER: &str = "owner";
pub const ROLE_ADMIN: &str = "admin";
pub const ROLE_EDITOR: &str = "editor";
pub const ROLE_VIEWER: &str = "viewer";
pub const ASSIGNABLE_ROLES: [&str; 3] = [ROLE_ADMIN, ROLE_EDITOR, ROLE_VIEWER];

/// Refusals; the message is the lang key shown to the member.
#[derive(Debug, thiserror::Error)]
pub enum TeamError {
    #[error("team.already_in_team")]
    AlreadyInTeam,
    #[error("team.forbidden")]
    Forbidden,
    #[error("team.owner_protected")]
    OwnerProtected,
    #[error("team.not_found")]
    NotFound,
    #[error("team.invalid_role")]
    InvalidRole,
}

/// Capabilities derived from a role (owner and admin hold all of them).
#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize)]
pub struct Permissions {
    pub manage_members: bool,
    pub manage_settings: bool,
}

impl Permissions {
    pub fn of(role: &str) -> Self {
        let all = role == ROLE_OWNER || role == ROLE_ADMIN;
        Self {
            manage_members: all,
            manage_settings: all,
        }
    }
}

pub fn normalize_role(role: &str) -> Option<&'static str> {
    let role = role.trim().to_lowercase();
    ASSIGNABLE_ROLES.into_iter().find(|r| *r == role)
}

/// Only the owner assigns `admin`; admins assign editors and viewers (I1).
pub fn can_assign_role(actor_role: &str, role: &str) -> bool {
    match normalize_role(role) {
        None => false,
        Some(_) if actor_role == ROLE_OWNER => true,
        Some(role) => actor_role == ROLE_ADMIN && role != ROLE_ADMIN,
    }
}

/// The owner is never managed; admins manage editors and viewers (I1, I2).
pub fn can_manage_member(actor_role: &str, member_role: &str) -> bool {
    match member_role {
        ROLE_OWNER => false,
        _ if actor_role == ROLE_OWNER => true,
        _ => actor_role == ROLE_ADMIN && member_role != ROLE_ADMIN,
    }
}

/// A member's team and role there (D3: at most one).
pub async fn team_and_role_of(user: &User) -> laravel::Result<Option<(Team, String)>> {
    let Some(membership) = TeamUser::first_where(TeamUser::user_id.eq(user.id)).await? else {
        return Ok(None);
    };
    let Some(team) = Team::find(membership.team_id).await? else {
        return Ok(None);
    };
    let role = if team.owner_id == user.id {
        ROLE_OWNER.to_string()
    } else {
        membership.role
    };
    Ok(Some((team, role)))
}

/// The team behind `/teams/{team}` with the member's role, or `None` for
/// strangers (the caller answers 403).
pub async fn membership(user: &User, team_id: u64) -> laravel::Result<Option<(Team, String)>> {
    Ok(team_and_role_of(user).await?.filter(|(team, _)| team.id == team_id))
}

pub async fn has_team(user: &User) -> laravel::Result<bool> {
    TeamUser::query().filter(TeamUser::user_id.eq(user.id)).exists().await
}

/// Creates a team owned by `user`, only while they have none (D3, I7).
pub async fn create_team(user: &mut User, name: &str) -> laravel::Result<Result<Team, TeamError>> {
    if has_team(user).await? {
        return Ok(Err(TeamError::AlreadyInTeam));
    }
    let team = db::transaction(async |_tx| {
        let team = create!(Team {
            name: name,
            owner_id: user.id
        })
        .await?;
        create!(TeamUser {
            team_id: team.id,
            user_id: user.id,
            role: ROLE_OWNER
        })
        .await?;
        update!(user {
            current_team_id: team.id
        })
        .await?;
        Ok(team)
    })
    .await?;
    // Heading a team voids every pending invitation (D3).
    crate::services::invitations::cancel_pending_for(&user.email).await?;
    Ok(Ok(team))
}

/// The head user's own team, named after them (D2). Skipped while they are
/// still unnamed (inside onboarding), already in a team, or invited
/// somewhere (they join by link instead, D3).
pub async fn auto_create(user: &mut User) -> laravel::Result<Option<Team>> {
    if user.name.is_empty()
        || has_team(user).await?
        || crate::services::invitations::has_pending_for(&user.email).await?
    {
        return Ok(None);
    }
    let name = crate::support::lang::get_with(&user.locale, "team.default_name", &[("name", user.name.clone())]);
    let name = if name.trim().is_empty() {
        user.name.clone()
    } else {
        name
    };
    // A double submit races the first one to the team: it already exists.
    Ok(create_team(user, &name).await?.ok())
}

/// The member's role in `team`, if they belong to it.
pub async fn role_in(team: &Team, user_id: u64) -> laravel::Result<Option<String>> {
    if team.owner_id == user_id {
        return Ok(Some(ROLE_OWNER.into()));
    }
    let membership = TeamUser::first_where(TeamUser::team_id.eq(team.id) & TeamUser::user_id.eq(user_id)).await?;
    Ok(membership.map(|m| m.role))
}

pub async fn rename_team(actor_role: &str, team: &mut Team, name: &str) -> laravel::Result<Result<(), TeamError>> {
    if !Permissions::of(actor_role).manage_settings {
        return Ok(Err(TeamError::Forbidden));
    }
    update!(team { name: name }).await?;
    Ok(Ok(()))
}

/// Owner only: drops memberships (cascade), API tokens and current-team
/// pointers, then tells every member.
pub async fn delete_team(actor: &User, team: Team) -> laravel::Result<Result<(), TeamError>> {
    if team.owner_id != actor.id {
        return Ok(Err(TeamError::Forbidden));
    }
    let member_ids = TeamUser::query()
        .filter(TeamUser::team_id.eq(team.id))
        .pluck(TeamUser::user_id)
        .await?;
    let members = User::find_many(member_ids).await?;
    let (team_id, name) = (team.id, team.name.clone());
    db::transaction(async |_tx| {
        ApiToken::query().filter(ApiToken::team_id.eq(team_id)).delete().await?;
        update!(User::query().filter(User::current_team_id.eq(team_id)) { current_team_id: None::<u64> }).await?;
        team.delete().await?;
        Ok(())
    })
    .await?;
    for member in &members {
        notify(member, "team.deleted", &[("team", name.clone())], None).await;
    }
    Ok(Ok(()))
}

/// Owner only, never on the owner (I1).
pub async fn set_role(actor: &User, team: &Team, member: &User, role: &str) -> laravel::Result<Result<(), TeamError>> {
    if team.owner_id != actor.id {
        return Ok(Err(TeamError::Forbidden));
    }
    if team.owner_id == member.id {
        return Ok(Err(TeamError::OwnerProtected));
    }
    let Some(role) = normalize_role(role) else {
        return Ok(Err(TeamError::InvalidRole));
    };
    let changed = update!(TeamUser::query().filter(TeamUser::team_id.eq(team.id) & TeamUser::user_id.eq(member.id)) {
        role: role,
    })
    .await?;
    if changed == 0 {
        return Ok(Err(TeamError::NotFound));
    }
    if !Permissions::of(role).manage_settings {
        revoke_api_tokens(member.id, team.id).await?;
    }
    let url = serde_json::json!({ "url": format!("/teams/{}/dashboard", team.id) });
    notify(member, "permissions.changed", &[("team", team.name.clone())], Some(url)).await;
    Ok(Ok(()))
}

/// Removing someone else needs the right to manage their role (I2).
pub async fn remove_member(actor_role: &str, team: &Team, member: &User) -> laravel::Result<Result<(), TeamError>> {
    let Some(member_role) = role_in(team, member.id).await? else {
        return Ok(Err(TeamError::NotFound));
    };
    if member_role == ROLE_OWNER {
        return Ok(Err(TeamError::OwnerProtected));
    }
    if !can_manage_member(actor_role, &member_role) {
        return Ok(Err(TeamError::Forbidden));
    }
    drop_membership(team, member).await?;
    notify(member, "member.removed", &[("team", team.name.clone())], None).await;
    Ok(Ok(()))
}

/// Anyone but the owner may leave (I1, I2).
pub async fn leave_team(user: &User, team: &Team) -> laravel::Result<Result<(), TeamError>> {
    if team.owner_id == user.id {
        return Ok(Err(TeamError::OwnerProtected));
    }
    drop_membership(team, user).await?;
    if let Some(owner) = User::find(team.owner_id).await? {
        let name = if user.name.is_empty() {
            user.email.clone()
        } else {
            user.name.clone()
        };
        let url = serde_json::json!({ "url": format!("/teams/{}/settings/members", team.id) });
        notify(
            &owner,
            "member.left",
            &[("name", name), ("team", team.name.clone())],
            Some(url),
        )
        .await;
    }
    Ok(Ok(()))
}

async fn drop_membership(team: &Team, member: &User) -> laravel::Result<()> {
    TeamUser::query()
        .filter(TeamUser::team_id.eq(team.id) & TeamUser::user_id.eq(member.id))
        .delete()
        .await?;
    revoke_api_tokens(member.id, team.id).await?;
    update!(User::query().filter(User::id.eq(member.id) & User::current_team_id.eq(team.id)) {
        current_team_id: None::<u64>,
    })
    .await?;
    Ok(())
}

pub async fn revoke_api_tokens(user_id: u64, team_id: u64) -> laravel::Result<()> {
    update!(ApiToken::query().filter(
        ApiToken::user_id.eq(user_id) & ApiToken::team_id.eq(team_id) & ApiToken::revoked_at.is_null()
    ) {
        revoked_at: laravel::now(),
    })
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_grant_capabilities() {
        assert_eq!(
            Permissions::of(ROLE_OWNER),
            Permissions {
                manage_members: true,
                manage_settings: true
            }
        );
        assert_eq!(
            Permissions::of(ROLE_ADMIN),
            Permissions {
                manage_members: true,
                manage_settings: true
            }
        );
        assert_eq!(Permissions::of(ROLE_EDITOR), Permissions::default());
        assert_eq!(Permissions::of(ROLE_VIEWER), Permissions::default());
    }

    #[test]
    fn only_the_owner_assigns_admin() {
        assert!(can_assign_role(ROLE_OWNER, "admin"));
        assert!(!can_assign_role(ROLE_ADMIN, "admin"));
        assert!(can_assign_role(ROLE_ADMIN, " Viewer "));
        assert!(!can_assign_role(ROLE_EDITOR, "viewer"));
        assert!(!can_assign_role(ROLE_OWNER, "owner"));
    }

    #[test]
    fn the_owner_is_never_managed() {
        assert!(!can_manage_member(ROLE_OWNER, ROLE_OWNER));
        assert!(can_manage_member(ROLE_OWNER, ROLE_ADMIN));
        assert!(!can_manage_member(ROLE_ADMIN, ROLE_ADMIN));
        assert!(can_manage_member(ROLE_ADMIN, ROLE_EDITOR));
        assert!(!can_manage_member(ROLE_VIEWER, ROLE_EDITOR));
    }
}
