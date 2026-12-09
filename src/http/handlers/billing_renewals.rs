//! `POST /teams/{team}/billing/cancel` and `/resume`: stop or restart the
//! renewal at period end.

use laravel::auth::Authenticated;
use laravel::prelude::*;

use super::billing::{billing_path, flash_error, log, outcome, owned_for_action};
use crate::models::User;
use crate::services::billing;

pub async fn destroy(
    Authenticated(user): Authenticated<User>,
    Params(team_id): Params<u64>,
    request: Request,
) -> laravel::Result<Response> {
    renewal(user, team_id, request, true).await
}

pub async fn store(
    Authenticated(user): Authenticated<User>,
    Params(team_id): Params<u64>,
    request: Request,
) -> laravel::Result<Response> {
    renewal(user, team_id, request, false).await
}

async fn renewal(user: User, team_id: u64, request: Request, cancel: bool) -> laravel::Result<Response> {
    let team = match owned_for_action(&user, team_id, &request).await? {
        Ok(team) => team,
        Err(refused) => return Ok(refused),
    };
    match outcome(billing::cancel_renewal(&user, &team, cancel).await) {
        Ok(()) if cancel => {
            log(&request, &user, &team, "billing.renewal_canceled").await;
            request.session()?.flash("flash.success", "billing.flash.canceled");
        }
        Ok(()) => {
            log(&request, &user, &team, "billing.renewal_resumed").await;
            request.session()?.flash("flash.success", "billing.flash.resumed");
        }
        Err(error) => flash_error(&request, error)?,
    }
    Ok(Redirect::to(billing_path(&team)).into_response())
}
