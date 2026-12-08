//! `POST /invitations/{token}/decline`: works signed in or not (PRD M3-2).

use laravel::auth::Auth;
use laravel::prelude::*;

use crate::http::handlers::invitation_links::LOGIN_INTENT;
use crate::models::User;
use crate::services::auth::normalize_email;
use crate::services::{activity, invitations, team};

pub async fn store(
    auth_guard: Auth<User>,
    session: Session,
    Params(token): Params<String>,
    request: Request,
) -> laravel::Result<Redirect> {
    let invitation = match invitations::decline(&token).await? {
        Ok(invitation) => invitation,
        Err(error) => {
            session.flash("flash.error", error.to_string());
            return Ok(Redirect::to("/"));
        }
    };
    let entry = activity::Entry::team("invite.decline", invitation.team_id)
        .with(serde_json::json!({ "email": invitation.email }));
    let user = auth_guard.user().await?;
    match &user {
        Some(user) => activity::log(&request, user.id, entry).await,
        None => activity::log_system(&request, entry).await,
    }
    // A dead link must never auto-accept after the next login (M3-2).
    if session.get::<String>(LOGIN_INTENT).as_deref() == Some(&format!("/invitations/{token}")) {
        session.forget(LOGIN_INTENT);
    }
    session.flash("flash.success", "invitation.declined");
    let Some(mut user) = user else {
        return Ok(Redirect::to("/login"));
    };
    // Only the invitee becomes a head user here, not someone holding a
    // forwarded link, and not a suspended account.
    if user.suspended_at.is_none() && normalize_email(&user.email) == normalize_email(&invitation.email) {
        team::auto_create(&mut user).await?;
    }
    Ok(Redirect::to("/dashboard"))
}
