//! `POST /admin/billing/teams/{team}/grant` and `/end`: give a team a plan
//! for some days, or end its plan now.

use laravel::auth::Authenticated;
use laravel::prelude::*;
use laravel::validation::ValidRequest;
use serde_json::json;

use crate::models::{Admin, Team};
use crate::services::{activity, billing};

const BACK: &str = "/admin/billing/subscriptions";

#[laravel::input]
#[validate(authenticated)]
pub struct Grant {
    plan: Option<String>,
    days: Option<String>,
}

pub async fn store(
    Authenticated(admin): Authenticated<Admin>,
    Params(team_id): Params<u64>,
    input: ValidRequest<Grant>,
) -> laravel::Result<Response> {
    let team = find(team_id).await?;
    let (grant, request) = input.into_parts();
    let plan: u64 = grant.plan.and_then(|plan| plan.trim().parse().ok()).unwrap_or(0);
    let days: i64 = grant.days.and_then(|days| days.trim().parse().ok()).unwrap_or(0);
    let entry = entry(
        "admin.billing_granted",
        &team,
        Some(json!({ "plan": plan, "days": days })),
    );
    let granted = billing::grant(&team, plan, days);
    if activity::audited_admin(&request, admin.id, entry, granted)
        .await?
        .is_err()
    {
        request.session()?.flash("flash.error", "billing.admin.grant_invalid");
        return Ok(Redirect::to(BACK).into_response());
    }
    request.session()?.flash("flash.success", "billing.admin.granted");
    Ok(Redirect::to(BACK).into_response())
}

pub async fn destroy(
    Authenticated(admin): Authenticated<Admin>,
    Params(team_id): Params<u64>,
    request: Request,
) -> laravel::Result<Response> {
    let team = find(team_id).await?;
    let entry = entry("admin.billing_ended", &team, None);
    if let Err(error) = activity::audited_admin(&request, admin.id, entry, billing::end(&team)).await? {
        request.session()?.flash("flash.error", error.to_string());
        return Ok(Redirect::to(BACK).into_response());
    }
    request.session()?.flash("flash.success", "billing.admin.ended");
    Ok(Redirect::to(BACK).into_response())
}

async fn find(id: u64) -> laravel::Result<Team> {
    match Team::find(id).await? {
        Some(team) => Ok(team),
        None => laravel::abort!(404),
    }
}

fn entry<'a>(action: &'a str, team: &Team, properties: Option<serde_json::Value>) -> activity::Entry<'a> {
    activity::Entry {
        action,
        subject_type: "team",
        subject_id: team.id,
        team_id: None,
        properties,
    }
}
