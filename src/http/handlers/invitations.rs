//! Sending and revoking a team's invitations.

use laravel::auth::Authenticated;
use laravel::prelude::*;
use laravel::validation::ValidRequest;

use crate::models::{Team, TeamInvitation, User};
use crate::services::entitlements;
use crate::services::team::{self, ROLE_EDITOR};
use crate::services::{activity, invitations, mail};

#[laravel::input]
#[validate(authenticated)]
pub struct StoreInvitation {
    #[transform(lowercase)]
    #[validate(required, email, max_length(255))]
    email: String,
    #[serde(default)]
    role: String,
}

fn members_page(team_id: u64) -> Redirect {
    Redirect::to(format!("/teams/{team_id}/settings/members"))
}

pub async fn store(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params(team_id): Params<u64>,
    input: ValidRequest<StoreInvitation>,
) -> laravel::Result<Redirect> {
    let (form, request) = input.into_parts();
    let (team, role) = entitled_membership(&user, team_id).await?;
    let invite_role = if form.role.is_empty() {
        ROLE_EDITOR
    } else {
        form.role.as_str()
    };
    match invitations::invite(&user, &role, &team, &form.email, invite_role).await? {
        Ok(raw) => {
            let link = send_mail(&user, &team, &form.email, &raw).await;
            let entry = activity::Entry::team("invite.create", team.id)
                .with(serde_json::json!({ "email": form.email, "role": team::normalize_role(invite_role) }));
            activity::log(&request, user.id, entry).await;
            session.flash("flash.success", "invitation.sent");
            session.flash("invite.link", link);
        }
        Err(error) => session.flash("flash.error", error.to_string()),
    }
    Ok(members_page(team_id))
}

/// `DELETE /teams/{team}/invitations/{invitation}`
pub async fn destroy(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params((team_id, invitation_id)): Params<(u64, u64)>,
    request: Request,
) -> laravel::Result<Redirect> {
    let (team, role) = entitled_membership(&user, team_id).await?;
    let Some(invitation) = find_in(&team, invitation_id).await? else {
        session.flash("flash.error", invitations::InvitationError::NotFound.to_string());
        return Ok(members_page(team_id));
    };
    let email = invitation.email.clone();
    match invitations::revoke(&role, &team, invitation).await? {
        Ok(()) => {
            let entry = activity::Entry::team("invite.revoke", team.id).with(serde_json::json!({ "email": email }));
            activity::log(&request, user.id, entry).await;
            session.flash("flash.success", "invitation.revoked");
        }
        Err(error) => session.flash("flash.error", error.to_string()),
    }
    Ok(members_page(team_id))
}

/// The member's team and role, when the team's plan includes invitations;
/// 403 otherwise.
pub async fn entitled_membership(user: &User, team_id: u64) -> laravel::Result<(Team, String)> {
    let Some((team, role)) = team::membership(user, team_id).await? else {
        laravel::abort!(403);
    };
    if !entitlements::team_allows(&team, "invitations").await? {
        laravel::abort!(403);
    }
    Ok((team, role))
}

pub async fn find_in(team: &Team, invitation_id: u64) -> laravel::Result<Option<TeamInvitation>> {
    TeamInvitation::first_where(TeamInvitation::id.eq(invitation_id) & TeamInvitation::team_id.eq(team.id)).await
}

/// Mails the join link in the invitee's language (else the inviter's) and
/// returns it for the one-time "copy link" box.
pub async fn send_mail(actor: &User, team: &Team, email: &str, raw: &str) -> String {
    let link = crate::support::links::mailed(&format!("/invitations/{raw}"));
    let locale = match User::first_where(User::email.eq(email)).await {
        Ok(Some(invitee)) if !invitee.locale.is_empty() => invitee.locale,
        _ if !actor.locale.is_empty() => actor.locale.clone(),
        _ => "en".into(),
    };
    let data = [
        ("team", team.name.clone()),
        ("email", email.to_string()),
        ("link", link.clone()),
    ];
    if let Err(error) = mail::send("invite.member", &locale, email, &data).await {
        tracing::error!(%error, "invitation mail failed");
    }
    link
}
