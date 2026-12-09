//! `GET /invitations/{token}`: the landing page an invitation mail opens. It
//! works signed out; joining happens only on the Accept button (POST).

use laravel::prelude::*;

use crate::models::{Team, TeamInvitation, User};
use crate::services::{auth::normalize_email, invitations, team};

pub const LOGIN_INTENT: &str = "login.intent";

pub async fn show(Params(token): Params<String>, request: Request) -> laravel::Result<Response> {
    let session = request.session()?;
    let refuse = |key: &str| {
        session.flash("flash.error", key);
        Ok(Redirect::to("/").into_response())
    };
    let Some(invitation) = invitations::find_by_token(&token).await? else {
        return refuse("invitation.not_found");
    };
    if invitation.accepted_at.is_some() {
        return refuse("invitation.used");
    }
    if invitation.expires_at < laravel::time::Timestamp::from(laravel::now()) {
        return refuse("invitation.expired");
    }
    let Some(team) = Team::find(invitation.team_id).await? else {
        return refuse("invitation.not_found");
    };

    let viewer = request.user::<User>().await?;
    let path = format!("/invitations/{token}");
    page(session, viewer, path, &invitation, &team).await
}

/// Renders the landing page for `path` (a token link or the received copy).
pub async fn page(
    session: &Session,
    viewer: Option<User>,
    path: String,
    invitation: &TeamInvitation,
    team: &Team,
) -> laravel::Result<Response> {
    let (viewer_email, mismatch, already_member, join_limit) = match &viewer {
        None => {
            session.put(LOGIN_INTENT, &path);
            (None, false, false, false)
        }
        Some(viewer) => {
            if session.get::<String>(LOGIN_INTENT).as_deref() == Some(path.as_str()) {
                session.forget(LOGIN_INTENT);
            }
            let mismatch = normalize_email(&viewer.email) != normalize_email(&invitation.email);
            let already_member = !mismatch && team::role_in(team, viewer.id).await?.is_some();
            let join_limit = !mismatch && !already_member && !team::can_join_team(viewer).await?;
            (Some(viewer.email.clone()), mismatch, already_member, join_limit)
        }
    };

    Ok(view(
        "invitations.show",
        data! {
            path,
            team_name => &team.name,
            team_id => team.id,
            email => &invitation.email,
            role => &invitation.role,
            viewer_email,
            mismatch,
            already_member,
            join_limit,
            signup_open => crate::services::settings::Settings::load().await?.bool("auth.signup_enabled"),
        },
    )
    .into_response())
}
