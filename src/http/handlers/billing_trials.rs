//! `POST /teams/{team}/billing/trial`: the one free trial of a plan.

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
    match outcome(billing::start_trial(&user, &team, plan).await) {
        Ok(()) => {
            log(&request, &user, &team, "billing.trial_started").await;
            request.session()?.flash("flash.success", "billing.flash.trial_started");
        }
        Err(error) => flash_error(&request, error)?,
    }
    Ok(Redirect::to(billing_path(&team)).into_response())
}
