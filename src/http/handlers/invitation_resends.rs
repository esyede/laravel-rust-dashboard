//! `POST /teams/{team}/invitations/{invitation}/resend`: a fresh link.

use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::http::handlers::invitations::{entitled_membership, find_in, send_mail};
use crate::models::User;
use crate::services::invitations;

pub async fn store(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params((team_id, invitation_id)): Params<(u64, u64)>,
) -> laravel::Result<Redirect> {
    let (team, role) = entitled_membership(&user, team_id).await?;
    let result = match find_in(&team, invitation_id).await? {
        Some(invitation) => invitations::resend(&role, &team, invitation).await?,
        None => Err(invitations::InvitationError::NotFound),
    };
    match result {
        Ok(renewed) => {
            if let Some((raw, invitation)) = renewed {
                send_mail(&user, &team, &invitation.email, &raw).await;
            }
            session.flash("flash.success", "invitation.resent");
        }
        Err(error) => session.flash("flash.error", error.to_string()),
    }
    Ok(Redirect::to(format!("/teams/{team_id}/settings/members")))
}
