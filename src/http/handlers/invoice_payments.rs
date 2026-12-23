//! `POST /teams/{team}/billing/invoices/{invoice}/pay`: opens a gateway
//! payment through the chosen method.

use laravel::auth::Authenticated;
use laravel::prelude::*;
use laravel::validation::ValidRequest;

use super::billing::{flash_error, outcome, owned_for_action};
use super::invoices::find;
use crate::models::User;
use crate::services::billing;

#[laravel::input]
#[validate(authenticated)]
pub struct Method {
    method: Option<String>,
}

pub async fn store(
    Authenticated(user): Authenticated<User>,
    Params((team_id, invoice_key)): Params<(u64, String)>,
    input: ValidRequest<Method>,
) -> laravel::Result<Response> {
    let (method, request) = input.into_parts();
    let team = match owned_for_action(&user, team_id, &request).await? {
        Ok(team) => team,
        Err(refused) => return Ok(refused),
    };
    let invoice = find(&team, &invoice_key).await?;
    let code = method.method.unwrap_or_default();
    // On a task of its own: a payer who leaves now must not leave an opened
    // payment unrecorded.
    let paid = {
        let (user, team, invoice) = (user.clone(), team.clone(), invoice.clone());
        laravel::task::spawn(Box::pin(
            async move { billing::pay(&user, &team, &invoice, &code).await },
        ))
    };
    if let Err(error) = outcome(paid.await?) {
        tracing::error!(invoice = %invoice.number, %error, "billing pay");
        flash_error(&request, error)?;
    }
    Ok(Redirect::to(billing::invoice_path(team.id, &invoice)).into_response())
}
