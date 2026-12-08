//! `/invitations/received/{invitation}`: the in-app copy of an invitation,
//! opened from the `invite.received` notification by the signed-in invitee.

use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::http::handlers::invitation_links::{self, LOGIN_INTENT};
use crate::models::{Team, User};
use crate::services::{activity, invitations, team};

pub async fn show(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params(id): Params<u64>,
) -> laravel::Result<Response> {
    let Some(invitation) = invitations::received(&user, id).await? else {
        laravel::abort!(404);
    };
    let refused = if invitation.accepted_at.is_some() {
        Some("invitation.used")
    } else if invitations::expired(&invitation) {
        Some("invitation.expired")
    } else {
        None
    };
    if let Some(key) = refused {
        session.flash("flash.error", key);
        return Ok(Redirect::to("/").into_response());
    }
    let Some(team) = Team::find(invitation.team_id).await? else {
        laravel::abort!(404);
    };
    invitation_links::page(
        &session,
        Some(user),
        format!("/invitations/received/{id}"),
        &invitation,
        &team,
    )
    .await
}

pub async fn accept(
    Authenticated(mut user): Authenticated<User>,
    session: Session,
    Params(id): Params<u64>,
    request: Request,
) -> laravel::Result<Redirect> {
    let Some(invitation) = invitations::received(&user, id).await? else {
        session.flash("flash.error", "invitation.not_found");
        return Ok(Redirect::to(format!("/invitations/received/{id}")));
    };
    match invitations::accept_invitation(&mut user, invitation).await? {
        Ok(team) => {
            activity::log(&request, user.id, activity::Entry::team("invite.accept", team.id)).await;
            session.flash("flash.success", "invitation.accepted");
            Ok(Redirect::to(format!("/teams/{}/dashboard", team.id)))
        }
        Err(error) => {
            session.flash("flash.error", error.to_string());
            Ok(Redirect::to(format!("/invitations/received/{id}")))
        }
    }
}

pub async fn decline(
    Authenticated(mut user): Authenticated<User>,
    session: Session,
    Params(id): Params<u64>,
    request: Request,
) -> laravel::Result<Redirect> {
    let Some(invitation) = invitations::received(&user, id).await? else {
        session.flash("flash.error", "invitation.not_found");
        return Ok(Redirect::to("/"));
    };
    let invitation = match invitations::decline_invitation(invitation).await? {
        Ok(invitation) => invitation,
        Err(error) => {
            session.flash("flash.error", error.to_string());
            return Ok(Redirect::to("/"));
        }
    };
    let entry = activity::Entry::team("invite.decline", invitation.team_id)
        .with(serde_json::json!({ "email": invitation.email }));
    activity::log(&request, user.id, entry).await;
    if session.get::<String>(LOGIN_INTENT).as_deref() == Some(&format!("/invitations/received/{id}")) {
        session.forget(LOGIN_INTENT);
    }
    session.flash("flash.success", "invitation.declined");
    if user.suspended_at.is_none() {
        team::auto_create(&mut user).await?;
    }
    Ok(Redirect::to("/dashboard"))
}
