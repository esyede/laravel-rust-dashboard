//! `POST /teams/{team}/billing/checkout`: an invoice for a plan, or a
//! downgrade scheduled for the period end.

use laravel::auth::Authenticated;
use laravel::prelude::*;
use laravel::validation::ValidRequest;

use super::billing::{billing_path, flash_error, log, outcome, owned_for_action};
use crate::models::User;
use crate::services::billing;

#[laravel::input]
#[validate(authenticated)]
pub struct Choice {
    plan: Option<String>,
    period: Option<String>,
}

pub async fn store(
    Authenticated(user): Authenticated<User>,
    Params(team_id): Params<u64>,
    input: ValidRequest<Choice>,
) -> laravel::Result<Response> {
    let (choice, request) = input.into_parts();
    let team = match owned_for_action(&user, team_id, &request).await? {
        Ok(team) => team,
        Err(refused) => return Ok(refused),
    };
    let plan = choice.plan.and_then(|plan| plan.parse().ok()).unwrap_or(0);
    let period = choice.period.unwrap_or_default();
    Ok(match outcome(billing::checkout(&user, &team, plan, &period).await) {
        Ok(Some(invoice)) => Redirect::to(billing::invoice_path(team.id, invoice.id)).into_response(),
        Ok(None) => {
            log(&request, &user, &team, "billing.downgrade_scheduled").await;
            request.session()?.flash("flash.success", "billing.flash.scheduled");
            Redirect::to(billing_path(&team)).into_response()
        }
        Err(error) => {
            flash_error(&request, error)?;
            Redirect::to(billing_path(&team)).into_response()
        }
    })
}
