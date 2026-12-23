//! Teams, roles and capabilities.

use laravel::db::{self, col};
use laravel::model::{create, update};

use crate::models::{ApiToken, Invoice, Team, TeamUser, User};
use crate::services::billing;
use crate::services::notifications::notify;
use crate::services::settings::Settings;
use crate::support::resubmit;

pub const ROLE_OWNER: &str = "owner";
pub const ROLE_ADMIN: &str = "admin";
pub const ROLE_EDITOR: &str = "editor";
pub const ROLE_VIEWER: &str = "viewer";
pub const ASSIGNABLE_ROLES: [&str; 3] = [ROLE_ADMIN, ROLE_EDITOR, ROLE_VIEWER];

/// Refusals; the message is the lang key shown to the member.
#[derive(Debug, thiserror::Error)]
pub enum TeamError {
    #[error("team.limit_reached")]
    LimitReached,
    #[error("team.forbidden")]
    Forbidden,
    #[error("team.owner_protected")]
    OwnerProtected,
    #[error("team.not_found")]
    NotFound,
    #[error("team.invalid_role")]
    InvalidRole,
    #[error("team.open_payment")]
    OpenPayment,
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

/// Whether the role adds and changes team content (every role but viewer).
pub fn can_contribute(role: &str) -> bool {
    role != ROLE_VIEWER
}

pub fn normalize_role(role: &str) -> Option<&'static str> {
    let role = role.trim().to_lowercase();
    ASSIGNABLE_ROLES.into_iter().find(|r| *r == role)
}

/// Only the owner assigns `admin`; admins assign editors and viewers.
pub fn can_assign_role(actor_role: &str, role: &str) -> bool {
    match normalize_role(role) {
        None => false,
        Some(_) if actor_role == ROLE_OWNER => true,
        Some(role) => actor_role == ROLE_ADMIN && role != ROLE_ADMIN,
    }
}

/// The owner is never managed; admins manage editors and viewers.
pub fn can_manage_member(actor_role: &str, member_role: &str) -> bool {
    match member_role {
        ROLE_OWNER => false,
        _ if actor_role == ROLE_OWNER => true,
        _ => actor_role == ROLE_ADMIN && member_role != ROLE_ADMIN,
    }
}

/// The team the member works in and their role there: the one they
/// last opened, else the first they joined.
pub async fn team_and_role_of(user: &User) -> laravel::Result<Option<(Team, String)>> {
    if let Some(id) = user.current_team_id
        && let Some(current) = membership(user, id).await?
    {
        return Ok(Some(current));
    }
    let Some(first) = TeamUser::query()
        .filter(TeamUser::user_id.eq(user.id))
        .order_by(TeamUser::id)
        .first()
        .await?
    else {
        return Ok(None);
    };
    membership(user, first.team_id).await
}

struct WithRole(Team, Option<String>);

impl db::FromRow for WithRole {
    fn from_row(row: &db::Row) -> laravel::Result<Self> {
        Ok(Self(Team::from_row(row)?, row.try_get("member_role")?))
    }
}

/// The team behind `/teams/{team}` with the member's role, or `None` for
/// strangers (the caller answers 403). Read once per request, by the shell
/// and the handler: after a write, ask `role_in` instead.
pub async fn membership(user: &User, team_id: u64) -> laravel::Result<Option<(Team, String)>> {
    laravel::once_for((user.id, team_id), async |(user_id, team_id)| {
        // Both in one query: every team page asks.
        let role = db::table("team_user")
            .select(["role"])
            .filter(col("team_id").eq(team_id) & col("user_id").eq(user_id))
            .limit(1);
        let found: Option<WithRole> = db::table("teams")
            .select(("teams.*", role.alias("member_role")))
            .filter(col("id").eq(team_id))
            .first()
            .await?;
        Ok(found.and_then(|WithRole(team, role)| {
            let role = if team.owner_id == user_id {
                Some(ROLE_OWNER.into())
            } else {
                role
            };
            role.map(|role| (team, role))
        }))
    })
    .await
}

/// Every team the member belongs to, by name.
pub async fn teams_of(user: &User) -> laravel::Result<Vec<Team>> {
    teams_of_id(user.id).await
}

async fn teams_of_id(user_id: u64) -> laravel::Result<Vec<Team>> {
    let mine = db::table("team_user")
        .select(["team_id"])
        .filter(col("user_id").eq(user_id));
    let mut teams = Team::query()
        .filter(Team::id.is_in(mine))
        .order_by(Team::id)
        .get()
        .await?;
    teams.sort_by_key(|team| team.name.to_lowercase());
    Ok(teams)
}

/// `teams_of`, read once per page: the sidebar and the page share it.
pub async fn my_teams(user: &User) -> laravel::Result<Vec<Team>> {
    laravel::once_for(user.id, teams_of_id).await
}

/// Whether the member may join another team under
/// `limits.teams_joined_per_user` (teams they own do not count).
pub async fn can_join_team(user: &User) -> laravel::Result<bool> {
    let joined = TeamUser::query().filter(TeamUser::user_id.eq(user.id)).count().await?
        - Team::query().filter(Team::owner_id.eq(user.id)).count().await?;
    Ok((joined as i64) < Settings::load().await?.int("limits.teams_joined_per_user"))
}

/// Display names by user id, for lists that name their authors.
pub async fn display_names(
    ids: impl IntoIterator<Item = u64>,
) -> laravel::Result<std::collections::HashMap<u64, String>> {
    let mut ids: Vec<u64> = ids.into_iter().collect();
    ids.sort_unstable();
    ids.dedup();
    if ids.is_empty() {
        return Ok(Default::default());
    }
    Ok(User::find_many(ids)
        .await?
        .into_iter()
        .map(|user| (user.id, user.display_name().to_string()))
        .collect())
}

pub async fn has_team(user: &User) -> laravel::Result<bool> {
    TeamUser::query().filter(TeamUser::user_id.eq(user.id)).exists().await
}

/// Whether the member may start another team under `limits.teams_per_user`.
pub async fn can_create_team(user: &User) -> laravel::Result<bool> {
    // The sidebar lists them anyway, and an owner is a member of each.
    let owned = my_teams(user)
        .await?
        .iter()
        .filter(|team| team.owner_id == user.id)
        .count() as i64;
    Ok(owned < Settings::load().await?.int("limits.teams_per_user"))
}

/// Creates a team owned by `user` and makes it their current one.
pub async fn create_team(user: &mut User, name: &str) -> laravel::Result<Result<Team, TeamError>> {
    create_owned(user, name, false).await
}

/// With `first_only`, refuses (as `LimitReached`) once the user is in any
/// team, so a repeated onboarding submit makes one team.
async fn create_owned(user: &mut User, name: &str, first_only: bool) -> laravel::Result<Result<Team, TeamError>> {
    let limit = Settings::load().await?.int("limits.teams_per_user");
    let team = db::transaction(async |_tx| {
        // The user's row is locked so a double submit cannot pass the limit.
        db::table("users")
            .filter(col("id").eq(user.id))
            .lock_for_update()
            .value::<u64>("id")
            .await?;
        // Checked before the limit: the first submit may have taken the last slot.
        let resubmitted = Team::query()
            .filter(Team::owner_id.eq(user.id) & Team::name.eq(name))
            .filter(Team::created_at.gt(resubmit::cutoff()))
            .order_by(Team::id.desc())
            .first()
            .await?;
        if let Some(team) = resubmitted {
            return Ok(Some(team));
        }
        if (first_only && has_team(user).await?)
            || Team::query().filter(Team::owner_id.eq(user.id)).count().await? as i64 >= limit
        {
            return Ok(None);
        }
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
        Ok(Some(team))
    })
    .await?;
    Ok(team.ok_or(TeamError::LimitReached))
}

/// Makes `team` the one `/dashboard` and the header open.
pub async fn switch_to(user: &mut User, team: &Team) -> laravel::Result<()> {
    if user.current_team_id != Some(team.id) {
        update!(user {
            current_team_id: team.id
        })
        .await?;
    }
    Ok(())
}

/// The head user's own team, named after them. Skipped while they are
/// still unnamed (inside onboarding), already in a team, or invited
/// somewhere (they join by link instead).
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
    Ok(create_owned(user, &name, true).await?.ok())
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
/// pointers, then tells every member. Its invoices stay as the record.
/// Refused while a bill is unpaid or a payment is still open at the gateway
/// (a canceled invoice's payment can still settle), so no money lands on a
/// team that is gone.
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
    let deleted = db::transaction(async |_tx| {
        // A concurrent delete got there first and tells the members itself.
        let exists = db::table("teams")
            .filter(col("id").eq(team_id))
            .lock_for_update()
            .value::<u64>("id")
            .await?;
        if exists.is_none() {
            return Ok(Ok(false));
        }
        let open = Invoice::query()
            .filter(
                Invoice::team_id.eq(team_id)
                    & (Invoice::status.eq(billing::UNPAID)
                        | (Invoice::status.ne(billing::PAID)
                            & Invoice::transaction_expires_at.gt(laravel::now().timestamp()))),
            )
            .exists()
            .await?;
        if open {
            return Ok(Err(TeamError::OpenPayment));
        }
        ApiToken::query().filter(ApiToken::team_id.eq(team_id)).delete().await?;
        update!(User::query().filter(User::current_team_id.eq(team_id)) { current_team_id: None::<u64> }).await?;
        team.delete().await?;
        Ok(Ok(true))
    })
    .await?;
    let deleted = match deleted {
        Ok(deleted) => deleted,
        Err(error) => return Ok(Err(error)),
    };
    if !deleted {
        return Ok(Ok(()));
    }
    for member in &members {
        notify(member, "team.deleted", &[("team", name.clone())], None).await;
    }
    Ok(Ok(()))
}

/// Owner only, never on the owner.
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
    let changed = db::transaction(async |_| {
        let Some(membership) = TeamUser::query()
            .filter(TeamUser::team_id.eq(team.id) & TeamUser::user_id.eq(member.id))
            .lock_for_update()
            .first()
            .await?
        else {
            return Ok(Err(TeamError::NotFound));
        };
        // A resubmit of the same role changes nothing and tells no one.
        if membership.role == role {
            return Ok(Ok(false));
        }
        update!(TeamUser::query().filter(TeamUser::team_id.eq(team.id) & TeamUser::user_id.eq(member.id)) {
            role: role,
        })
        .await?;
        if !Permissions::of(role).manage_settings {
            revoke_api_tokens(member.id, team.id).await?;
        }
        Ok(Ok(true))
    })
    .await?;
    match changed {
        Err(error) => return Ok(Err(error)),
        Ok(false) => return Ok(Ok(())),
        Ok(true) => {}
    }
    let url = serde_json::json!({ "url": format!("/teams/{}/dashboard", team.id) });
    notify(member, "permissions.changed", &[("team", team.name.clone())], Some(url)).await;
    Ok(Ok(()))
}

/// Removing someone else needs the right to manage their role.
pub async fn remove_member(actor_role: &str, team: &Team, member: &User) -> laravel::Result<Result<(), TeamError>> {
    if team.owner_id == member.id {
        return Ok(Err(TeamError::OwnerProtected));
    }
    // The role is read under a lock, so a promotion committed meanwhile is
    // the one checked.
    let removed = db::transaction(async |_| {
        let Some(membership) = TeamUser::query()
            .filter(TeamUser::team_id.eq(team.id) & TeamUser::user_id.eq(member.id))
            .lock_for_update()
            .first()
            .await?
        else {
            return Ok(Err(TeamError::NotFound));
        };
        if !can_manage_member(actor_role, &membership.role) {
            return Ok(Err(TeamError::Forbidden));
        }
        drop_membership(team, member).await?;
        Ok(Ok(()))
    })
    .await?;
    if let Err(error) = removed {
        return Ok(Err(error));
    }
    notify(member, "member.removed", &[("team", team.name.clone())], None).await;
    Ok(Ok(()))
}

/// Anyone but the owner may leave.
pub async fn leave_team(user: &User, team: &Team) -> laravel::Result<Result<(), TeamError>> {
    if team.owner_id == user.id {
        return Ok(Err(TeamError::OwnerProtected));
    }
    // Left already (a double submit): the owner was told once.
    if drop_membership(team, user).await? == 0 {
        return Ok(Ok(()));
    }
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

/// The number of memberships removed: 0 when it was already gone.
async fn drop_membership(team: &Team, member: &User) -> laravel::Result<u64> {
    db::transaction(async |_| {
        let removed = TeamUser::query()
            .filter(TeamUser::team_id.eq(team.id) & TeamUser::user_id.eq(member.id))
            .delete()
            .await?;
        revoke_api_tokens(member.id, team.id).await?;
        crate::services::tasks::unassign(team.id, member.id).await?;
        crate::services::reminders::stop_personal(team.id, member.id).await?;
        update!(User::query().filter(User::id.eq(member.id) & User::current_team_id.eq(team.id)) {
            current_team_id: None::<u64>,
        })
        .await?;
        Ok(removed)
    })
    .await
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
