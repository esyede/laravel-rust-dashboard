//! `POST /invitations/{token}/decline`: works signed in or not (PRD M3-2).

use laravel::auth::Auth;
use laravel::prelude::*;

use crate::http::handlers::invitation_links::LOGIN_INTENT;
use crate::models::User;
use crate::services::settings::Settings;
use crate::services::{activity, invitations};

pub async fn store(
    auth_guard: Auth<User>,
    session: Session,
    Params(token): Params<String>,
    request: Request,
) -> laravel::Result<Redirect> {
    if !Settings::load().await?.feature("invitations") {
        laravel::abort!(404);
    }
    let invitation = match invitations::decline(&token).await? {
        Ok(invitation) => invitation,
        Err(error) => {
            session.flash("flash.error", error.to_string());
            return Ok(Redirect::to("/"));
        }
    };
    if let Some(actor) = auth_guard.id().await? {
        let entry = activity::Entry::team("invite.decline", invitation.team_id)
            .with(serde_json::json!({ "email": invitation.email }));
        activity::log(&request, actor, entry).await;
    }
    // A dead link must never auto-accept after the next login (M3-2).
    if session.get::<String>(LOGIN_INTENT).as_deref() == Some(&format!("/invitations/{token}")) {
        session.forget(LOGIN_INTENT);
    }
    session.flash("flash.success", "invitation.declined");
    Ok(Redirect::to(if auth_guard.check().await? {
        "/dashboard"
    } else {
        "/login"
    }))
}
