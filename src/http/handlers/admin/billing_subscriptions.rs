//! `/admin/billing/subscriptions`: every team's plan, with grant and end.

use std::collections::HashMap;

use laravel::auth::Authenticated;
use laravel::db::{self, col};
use laravel::prelude::*;
use serde::Serialize;
use serde_json::{Value, json};

use crate::models::{Admin, Plan, Subscription, Team};
use crate::services::billing;
use crate::services::settings::Settings;
use crate::support::paging;

#[laravel::query]
#[derive(Serialize)]
pub struct Filters {
    #[validate(max_length(255))]
    q: Option<String>,
    per_page: Option<u64>,
}

pub async fn index(
    Authenticated(_admin): Authenticated<Admin>,
    Query(filters): Query<Filters>,
) -> laravel::Result<Response> {
    let q = filters.q.as_deref().map(str::trim).filter(|q| !q.is_empty());
    let teams = q.map(|q| db::table("teams").select(["id"]).filter(col("name").contains(q)));
    let page = Subscription::query()
        .filter(teams.map(|ids| Subscription::team_id.is_in(ids)))
        .order_by(Subscription::updated_at.desc())
        .order_by(Subscription::id.desc())
        .paginate(paging::per_page(filters.per_page))
        .await?
        .appends(&filters);
    let pager = paging::pager(&page);
    let team_names: HashMap<u64, String> =
        Team::find_many(page.items().iter().map(|row| row.team_id).collect::<Vec<_>>())
            .await?
            .into_iter()
            .map(|team| (team.id, team.name))
            .collect();
    let plan_names: HashMap<u64, String> =
        Plan::find_many(page.items().iter().map(|row| row.plan_id).collect::<Vec<_>>())
            .await?
            .into_iter()
            .map(|plan| (plan.id, plan.name))
            .collect();
    let grace = Settings::load().await?.int("billing.grace_days");
    let rows: Vec<Value> = page
        .items()
        .iter()
        .map(|row| {
            json!({
                "team_id": row.team_id, "team": team_names.get(&row.team_id), "plan": plan_names.get(&row.plan_id),
                "period": row.period, "state": billing::state(Some(row), grace), "ends_at": row.ends_at,
                "cancel": row.cancel_at_period_end,
            })
        })
        .collect();
    let grantable: Vec<Value> = Plan::query()
        .filter(Plan::is_default.eq(false))
        .order_by(Plan::sort_order)
        .order_by(Plan::id)
        .get()
        .await?
        .iter()
        .map(|plan| json!([plan.id.to_string(), plan.name]))
        .collect();
    Ok(view(
        "admin.billing.subscriptions",
        data! { rows, pager, filters, grantable, active => q.is_some(), per_page => paging::per_page(filters.per_page) },
    )
    .into_response())
}
