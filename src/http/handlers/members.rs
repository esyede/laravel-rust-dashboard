//! A team's members: list, change a role, remove or leave (PRD M2-5, I1, I2).

use laravel::auth::Authenticated;
use laravel::prelude::*;
use laravel::time::Timestamp;
use laravel::validation::ValidRequest;
use serde::Serialize;

use crate::models::{TeamUser, User};
use crate::services::team::{self, Permissions, TeamError};
use crate::services::{activity, entitlements, invitations};
use crate::support::paging;

#[derive(Serialize)]
struct MemberRow {
    id: u64,
    name: String,
    email: String,
    role: String,
    is_self: bool,
    can_manage: bool,
    joined: Timestamp,
    last_login: Option<Timestamp>,
}

#[laravel::query]
#[derive(Serialize)]
pub struct Filters {
    #[validate(one_of("owner", "admin", "editor", "viewer"))]
    role: Option<String>,
    per_page: Option<u64>,
}

#[derive(Serialize)]
struct PendingRow {
    id: u64,
    email: String,
    role: String,
    expired: bool,
    can_manage: bool,
}

#[laravel::input]
#[validate(authenticated)]
pub struct ChangeRole {
    #[validate(required)]
    role: String,
}

/// `GET /teams/{team}/settings/members`
pub async fn index(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params(team_id): Params<u64>,
    Query(filters): Query<Filters>,
) -> laravel::Result<Response> {
    let Some((team, role)) = team::membership(&user, team_id).await? else {
        laravel::abort!(403);
    };
    // "owner" is the team's owner; any other role leaves the owner out.
    let by_role = filters.role.as_deref().map(|wanted| match wanted {
        team::ROLE_OWNER => TeamUser::user_id.eq(team.owner_id),
        other => TeamUser::role.eq(other.to_string()) & TeamUser::user_id.ne(team.owner_id),
    });
    let per_page = paging::per_page(filters.per_page);
    let memberships = TeamUser::query()
        .filter(TeamUser::team_id.eq(team.id))
        .filter(by_role)
        .order_by(TeamUser::id)
        .paginate(per_page)
        .await?
        .appends(&filters);
    let pager = paging::pager(&memberships);
    let users = User::find_many(memberships.items().iter().map(|m| m.user_id).collect::<Vec<_>>()).await?;
    let members: Vec<MemberRow> = memberships
        .items()
        .iter()
        .filter_map(|membership| {
            let member = users.iter().find(|u| u.id == membership.user_id)?;
            let member_role = if member.id == team.owner_id {
                team::ROLE_OWNER
            } else {
                membership.role.as_str()
            };
            Some(MemberRow {
                id: member.id,
                name: member.name.clone(),
                email: member.email.clone(),
                role: member_role.to_string(),
                is_self: member.id == user.id,
                can_manage: member.id != user.id && team::can_manage_member(&role, member_role),
                joined: membership.created_at,
                last_login: member.last_login_at,
            })
        })
        .collect();
    let is_owner = role == team::ROLE_OWNER;
    let invitations_on = entitlements::team_allows(&team, "invitations").await?;
    let can_invite = Permissions::of(&role).manage_members && invitations_on;
    let invite_roles: Vec<&str> = team::ASSIGNABLE_ROLES
        .into_iter()
        .filter(|r| team::can_assign_role(&role, r))
        .collect();
    let pending: Vec<PendingRow> = invitations::pending(&team)
        .await?
        .into_iter()
        .map(|invitation| PendingRow {
            can_manage: team::can_manage_member(&role, &invitation.role),
            expired: invitation.expires_at < laravel::time::Timestamp::from(laravel::now()),
            id: invitation.id,
            email: invitation.email,
            role: invitation.role,
        })
        .collect();
    let slots_used = invitations::slots_used(&team).await?;
    let slots_limit = entitlements::team_limit(&team, entitlements::LIMIT_TEAM_INVITES).await?;
    let invite_link: Option<String> = session.get("invite.link");
    let roles = team::ASSIGNABLE_ROLES;
    Ok(view(
        "teams.members",
        data! { team, members, pager, filters, per_page, is_owner, roles, can_invite, invitations_on, invite_roles, pending, slots_used, slots_limit, invite_link },
    )
    .into_response())
}

/// `PATCH /teams/{team}/members/{user}`: the owner sets a role.
pub async fn update(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params((team_id, member_id)): Params<(u64, u64)>,
    input: ValidRequest<ChangeRole>,
) -> laravel::Result<Redirect> {
    let (form, request) = input.into_parts();
    let Some((team, _)) = team::membership(&user, team_id).await? else {
        laravel::abort!(403);
    };
    let result = match User::find(member_id).await? {
        Some(member) => team::set_role(&user, &team, &member, &form.role).await?,
        None => Err(TeamError::NotFound),
    };
    if result.is_ok() {
        let role = team::normalize_role(&form.role).unwrap_or_default();
        log_member(
            &request,
            &user,
            "member.permissions_changed",
            member_id,
            team.id,
            Some(serde_json::json!({ "role": role })),
        )
        .await;
    }
    flash(&session, result, "team.permissions_updated");
    Ok(Redirect::to(format!("/teams/{team_id}/settings/members")))
}

/// `DELETE /teams/{team}/members/{user}`: remove someone, or leave (self).
pub async fn destroy(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params((team_id, member_id)): Params<(u64, u64)>,
    request: Request,
) -> laravel::Result<Redirect> {
    let Some((team, role)) = team::membership(&user, team_id).await? else {
        laravel::abort!(403);
    };
    if member_id == user.id {
        return Ok(match team::leave_team(&user, &team).await? {
            Ok(()) => {
                log_member(&request, &user, "member.left", user.id, team.id, None).await;
                session.flash("flash.success", "team.member_removed");
                Redirect::to("/dashboard")
            }
            Err(error) => {
                session.flash("flash.error", error.to_string());
                Redirect::to(format!("/teams/{team_id}/settings/members"))
            }
        });
    }
    let result = match User::find(member_id).await? {
        Some(member) => team::remove_member(&role, &team, &member).await?,
        None => Err(TeamError::NotFound),
    };
    if result.is_ok() {
        log_member(&request, &user, "member.remove", member_id, team.id, None).await;
    }
    flash(&session, result, "team.member_removed");
    Ok(Redirect::to(format!("/teams/{team_id}/settings/members")))
}

async fn log_member(
    request: &Request,
    actor: &User,
    action: &str,
    member_id: u64,
    team_id: u64,
    properties: Option<serde_json::Value>,
) {
    let entry = activity::Entry {
        action,
        subject_type: "user",
        subject_id: member_id,
        team_id: Some(team_id),
        properties,
    };
    activity::log(request, actor.id, entry).await;
}

fn flash(session: &Session, result: Result<(), TeamError>, success: &str) {
    match result {
        Ok(()) => session.flash("flash.success", success),
        Err(error) => session.flash("flash.error", error.to_string()),
    }
}
