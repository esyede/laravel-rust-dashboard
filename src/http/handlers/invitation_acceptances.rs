//! `POST /invitations/{token}/accept`: the signed-in invitee joins (I3).

use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::models::User;
use crate::services::{activity, invitations};

pub async fn store(
    Authenticated(mut user): Authenticated<User>,
    session: Session,
    Params(token): Params<String>,
    request: Request,
) -> laravel::Result<Redirect> {
    match invitations::accept(&mut user, &token).await? {
        Ok(team) => {
            activity::log(&request, user.id, activity::Entry::team("invite.accept", team.id)).await;
            session.flash("flash.success", "invitation.accepted");
            Ok(Redirect::to(format!("/teams/{}/dashboard", team.id)))
        }
        Err(error) => {
            session.flash("flash.error", error.to_string());
            Ok(Redirect::to(format!("/invitations/{token}")))
        }
    }
}
