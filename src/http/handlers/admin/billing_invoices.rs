//! `/admin/billing/invoices`: every team's invoices, and one with its
//! payment timeline.

use std::collections::HashMap;

use laravel::auth::Authenticated;
use laravel::prelude::*;
use serde::Serialize;
use serde_json::{Value, json};

use crate::http::handlers::billing::invoice_row;
use crate::models::{Admin, Invoice, PaymentEvent, Team};
use crate::services::billing;
use crate::services::payment_gateways::Gateway;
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
                "url": format!("/admin/billing/invoices/{}", row.number),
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

/// How much of an invoice's history the page lists, newest first.
const EVENTS_SHOWN: u64 = 200;

pub async fn show(
    Authenticated(_admin): Authenticated<Admin>,
    Params(key): Params<String>,
) -> laravel::Result<Response> {
    let invoice = find(&key).await?;
    let team = Team::find(invoice.team_id).await?;
    let events: Vec<Value> = PaymentEvent::query()
        .filter(PaymentEvent::invoice_id.eq(invoice.id))
        .order_by(PaymentEvent::id.desc())
        .limit(EVENTS_SHOWN)
        .get()
        .await?
        .into_iter()
        .map(|event| {
            json!({
                "created_at": event.created_at, "source": event.source, "outcome": event.outcome,
                "status": event.status, "reference": event.reference, "merchant_ref": event.merchant_ref,
                "total": (event.total_amount > 0).then(|| plans::idr(event.total_amount)),
                "message": event.message, "ip": event.ip, "payload": event.payload,
            })
        })
        .collect();
    let payment = json!({
        "gateway": invoice.gateway, "reference": invoice.gateway_reference, "merchant_ref": invoice.gateway_merchant_ref,
        "status": invoice.gateway_status, "attempts": invoice.attempts, "checked_at": invoice.gateway_checked_at,
    });
    let syncable = invoice.gateway_reference.is_some() && invoice.gateway.as_deref().and_then(Gateway::find).is_some();
    let payable = matches!(invoice.status.as_str(), billing::UNPAID | billing::EXPIRED);
    let cancelable = invoice.status == billing::UNPAID;
    let row = invoice_row(invoice.team_id, &invoice);
    Ok(view(
        "admin.billing.invoice",
        data! { invoice => row, id => invoice.id, team, payment, events, syncable, payable, cancelable },
    )
    .into_response())
}

/// An invoice by its number, or by its id (older links).
pub async fn find(key: &str) -> laravel::Result<Invoice> {
    match billing::find_invoice(key).await? {
        Some(invoice) => Ok(invoice),
        None => laravel::abort!(404),
    }
}
