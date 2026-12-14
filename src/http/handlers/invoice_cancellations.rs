//! `POST /teams/{team}/billing/invoices/{invoice}/cancel`.

use laravel::auth::Authenticated;
use laravel::prelude::*;

use super::billing::{billing_path, flash_error, outcome, owned_for_action};
use super::invoices::find;
use crate::models::User;
use crate::services::billing;

pub async fn store(
    Authenticated(user): Authenticated<User>,
    Params((team_id, invoice_key)): Params<(u64, String)>,
    request: Request,
) -> laravel::Result<Response> {
    let team = match owned_for_action(&user, team_id, &request).await? {
        Ok(team) => team,
        Err(refused) => return Ok(refused),
    };
    let invoice = find(&team, &invoice_key).await?;
    if let Err(error) = outcome(billing::cancel_invoice(&user, &team, &invoice).await) {
        flash_error(&request, error)?;
        return Ok(Redirect::to(billing::invoice_path(team.id, &invoice)).into_response());
    }
    request
        .session()?
        .flash("flash.success", "billing.flash.invoice_canceled");
    Ok(Redirect::to(billing_path(&team)).into_response())
}
