//! `POST /teams/{team}/invitations/{invitation}/resend`: a fresh link (M3-2).

use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::http::handlers::invitations::{find_in, send_mail};
use crate::models::User;
use crate::services::{invitations, team};

pub async fn store(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params((team_id, invitation_id)): Params<(u64, u64)>,
) -> laravel::Result<Redirect> {
    let Some((team, role)) = team::membership(&user, team_id).await? else {
        laravel::abort!(403);
    };
    let result = match find_in(&team, invitation_id).await? {
        Some(invitation) => invitations::resend(&role, &team, invitation).await?,
        None => Err(invitations::InvitationError::NotFound),
    };
    match result {
        Ok((raw, invitation)) => {
            send_mail(&user, &team, &invitation.email, &raw).await;
            session.flash("flash.success", "invitation.resent");
        }
        Err(error) => session.flash("flash.error", error.to_string()),
    }
    Ok(Redirect::to(format!("/teams/{team_id}/settings/members")))
}
