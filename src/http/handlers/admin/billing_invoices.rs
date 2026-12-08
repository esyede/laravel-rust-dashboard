//! `/admin/billing/invoices`: every team's invoices.

use std::collections::HashMap;

use laravel::auth::Authenticated;
use laravel::prelude::*;
use serde::Serialize;
use serde_json::{Value, json};

use crate::models::{Admin, Invoice, Team};
use crate::services::plans;
use crate::support::paging;

#[laravel::query]
#[derive(Serialize)]
pub struct Filters {
    #[validate(max_length(255))]
    q: Option<String>,
    status: Option<String>,
    per_page: Option<u64>,
}

pub async fn index(
    Authenticated(_admin): Authenticated<Admin>,
    Query(mut filters): Query<Filters>,
) -> laravel::Result<Response> {
    filters.status = filters
        .status
        .filter(|status| matches!(status.as_str(), "unpaid" | "paid" | "expired" | "canceled"));
    let q = filters.q.as_deref().map(str::trim).filter(|q| !q.is_empty());
    let search = match q {
        Some(q) => {
            let teams = Team::query().filter(Team::name.contains(q)).pluck(Team::id).await?;
            Some(Invoice::number.contains(q) | Invoice::team_id.is_in(teams))
        }
        None => None,
    };
    let page = Invoice::query()
        .filter(filters.status.as_deref().map(|status| Invoice::status.eq(status)))
        .filter(search)
        .order_by(Invoice::id.desc())
        .paginate(paging::per_page(filters.per_page))
        .await?
        .appends(&filters);
    let pager = paging::pager(&page);
    let teams: HashMap<u64, String> = Team::find_many(page.items().iter().map(|row| row.team_id).collect::<Vec<_>>())
        .await?
        .into_iter()
        .map(|team| (team.id, team.name))
        .collect();
    let rows: Vec<Value> = page
        .items()
        .iter()
        .map(|row| {
            json!({
                "number": row.number, "plan_name": row.plan_name, "period": row.period, "status": row.status,
                "amount": plans::idr(row.amount), "created_at": row.created_at,
                "team": teams.get(&row.team_id), "team_url": format!("/admin/teams/{}", row.team_id),
            })
        })
        .collect();
    let active = filters.status.is_some() || q.is_some();
    Ok(view(
        "admin.billing.invoices",
        data! { rows, pager, filters, active, per_page => paging::per_page(filters.per_page) },
    )
    .into_response())
}
