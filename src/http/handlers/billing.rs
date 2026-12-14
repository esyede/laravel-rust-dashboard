//! `/teams/{team}/billing`: the team's plan, the plans on sale and its
//! invoices. Only the owner sees it.

use laravel::auth::Authenticated;
use laravel::prelude::*;
use serde::Serialize;
use serde_json::{Value, json};

use crate::models::{Invoice, Plan, Subscription, Team, User};
use crate::services::billing::{self, ACTIVE, FREE, GRACE};
use crate::services::{activity, plans, team};
use crate::support::paging;

#[laravel::query]
#[derive(Serialize)]
pub struct Filters {
    period: Option<String>,
    invoice_status: Option<String>,
    per_page: Option<u64>,
}

pub async fn show(
    Authenticated(user): Authenticated<User>,
    Params(team_id): Params<u64>,
    Query(mut filters): Query<Filters>,
) -> laravel::Result<Response> {
    let team = owned_team(&user, team_id).await?;
    let period = if filters.period.as_deref() == Some(plans::YEARLY) {
        plans::YEARLY
    } else {
        plans::MONTHLY
    };
    filters.period = (period == plans::YEARLY).then(|| period.to_string());
    filters.invoice_status = filters
        .invoice_status
        .filter(|status| matches!(status.as_str(), "unpaid" | "paid" | "expired" | "canceled"));
    let status = billing::status(&team).await?;
    let current = status_view(&team, &status).await?;
    let cards: Vec<Value> = plans::for_sale()
        .await?
        .iter()
        .map(|plan| plan_card(plan, &status, period))
        .collect();
    let page = Invoice::query()
        .filter(Invoice::team_id.eq(team.id))
        .filter(
            filters
                .invoice_status
                .as_deref()
                .map(|status| Invoice::status.eq(status)),
        )
        .order_by(Invoice::id.desc())
        .paginate(paging::per_page(filters.per_page))
        .await?
        .appends(&filters);
    let pager = paging::pager(&page);
    let invoices: Vec<Value> = page
        .items()
        .iter()
        .map(|invoice| invoice_row(team.id, invoice))
        .collect();
    Ok(view(
        "billing.show",
        data! { team, period, current, plans => cards, invoices, pager, filters,
        active => filters.invoice_status.is_some(), per_page => paging::per_page(filters.per_page) },
    )
    .into_response())
}

/// For an action: the member's team when they own it; another member is
/// told only the owner manages billing (`billing.errors.forbidden`) and
/// sent back; a stranger gets 403.
pub async fn owned_for_action(user: &User, team_id: u64, request: &Request) -> laravel::Result<Result<Team, Response>> {
    match team::membership(user, team_id).await? {
        Some((team, _)) if team.owner_id == user.id => Ok(Ok(team)),
        Some((team, _)) => {
            request.session()?.flash("flash.error", "billing.errors.forbidden");
            Ok(Err(Redirect::to(billing_path(&team)).into_response()))
        }
        None => laravel::abort!(403),
    }
}

/// The member's team when they own it; others get 403.
pub async fn owned_team(user: &User, team_id: u64) -> laravel::Result<Team> {
    match team::membership(user, team_id).await? {
        Some((team, _)) if team.owner_id == user.id => Ok(team),
        _ => laravel::abort!(403),
    }
}

async fn status_view(team: &Team, status: &billing::Status) -> laravel::Result<Value> {
    let sub = status.subscription.as_ref().filter(|_| status.state != FREE);
    let open = Invoice::query()
        .filter(Invoice::team_id.eq(team.id) & Invoice::status.eq(billing::UNPAID))
        .order_by(Invoice::id.desc())
        .first()
        .await?;
    Ok(json!({
        "state": status.state,
        "plan_name": status.plan.as_ref().map(|plan| plan.name.clone()),
        "can_trial": status.can_trial(),
        "trial_days": status.trial_days,
        "ends_at": sub.and_then(|sub| sub.ends_at),
        "grace_ends_at": sub.and(status.grace_ends_at),
        "period": sub.map(|sub| sub.period.clone()),
        "cancel_at_period_end": sub.is_some_and(|sub| sub.cancel_at_period_end),
        "next_plan": status.next_plan.as_ref().map(|plan| plan.name.clone()),
        "open": open.map(|invoice| invoice_row(team.id, &invoice)),
        "progress": sub.and_then(period_progress),
    }))
}

/// How much of the paid (or trial) period is used, and the days left in it.
fn period_progress(sub: &Subscription) -> Option<Value> {
    let (starts, ends) = (sub.starts_at?.as_second(), sub.ends_at?.as_second());
    let total = (ends - starts).max(1);
    let left = (ends - laravel::now().timestamp().as_second()).clamp(0, total);
    Some(json!({ "days_left": (left + 86_399) / 86_400, "used": (total - left) * 100 / total }))
}

fn monthly(plan: &Plan, period: &str) -> u64 {
    if period == plans::YEARLY {
        plan.price_yearly / 12
    } else {
        plan.price_monthly
    }
}

fn plan_card(plan: &Plan, status: &billing::Status, period: &str) -> Value {
    let entitlements = plans::entitlements(Some(plan));
    let price = plans::price(plan, period);
    let current = status.state != FREE && status.plan.as_ref().is_some_and(|current| current.id == plan.id);
    let paid = matches!(status.state, ACTIVE | GRACE);
    let downgrade = match (paid, status.subscription.as_ref(), status.plan.as_ref()) {
        (true, Some(sub), Some(current_plan)) => {
            !current && price > 0 && monthly(plan, period) < monthly(current_plan, &sub.period)
        }
        _ => false,
    };
    json!({
        "id": plan.id, "name": plan.name, "description": plan.description, "period": period,
        "price_label": (price > 0).then(|| plans::idr(price)),
        "current": current, "can_trial": status.can_trial(), "downgrade": downgrade,
        "limits": entitlements.limits, "allows": entitlements.allows,
    })
}

/// An invoice as lists and the invoice page show it.
pub fn invoice_row(team_id: u64, invoice: &Invoice) -> Value {
    json!({
        "id": invoice.id, "number": invoice.number, "plan_name": invoice.plan_name, "period": invoice.period,
        "kind": invoice.kind, "status": invoice.status, "amount": plans::idr(invoice.amount),
        "total": (invoice.total_amount > 0).then(|| plans::idr(invoice.total_amount)),
        "fee": (invoice.total_amount > 0).then(|| plans::idr(invoice.fee_customer)),
        "url": billing::invoice_path(team_id, invoice.id),
        "created_at": invoice.created_at, "due_at": invoice.due_at, "paid_at": invoice.paid_at,
        "method": invoice.payment_name, "pay_code": invoice.pay_code, "checkout_url": invoice.checkout_url,
        "qr_url": invoice.qr_url, "tx_status": invoice.gateway_status, "tx_expires_at": invoice.transaction_expires_at,
    })
}

/// A billing action's result, its failure as the flash key to show: the
/// refusal's own, or the generic one for an unexpected error.
pub fn outcome<T>(result: laravel::Result<Result<T, billing::Error>>) -> Result<T, String> {
    match result {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(refusal)) => Err(refusal.to_string()),
        Err(error) => {
            tracing::error!(%error, "billing");
            Err("app.errors.server".into())
        }
    }
}

pub fn flash_error(request: &Request, key: String) -> laravel::Result<()> {
    request.session()?.flash("flash.error", key);
    Ok(())
}

pub async fn log(request: &Request, user: &User, team: &Team, action: &str) {
    activity::log(request, user.id, activity::Entry::team(action, team.id)).await;
}

pub fn billing_path(team: &Team) -> String {
    format!("/teams/{}/billing", team.id)
}
