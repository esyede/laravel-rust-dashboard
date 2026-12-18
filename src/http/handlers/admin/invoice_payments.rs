//! `POST /admin/billing/invoices/{invoice}/payment`: record a payment made
//! outside the gateway.

use laravel::auth::Authenticated;
use laravel::prelude::*;
use laravel::validation::ValidRequest;
use serde_json::json;

use super::billing_invoices::find;
use crate::http::handlers::billing::outcome;
use crate::models::Admin;
use crate::services::{activity, billing};

#[laravel::input]
#[validate(authenticated)]
pub struct Payment {
    reason: Option<String>,
}

pub async fn store(
    Authenticated(admin): Authenticated<Admin>,
    Params(key): Params<String>,
    input: ValidRequest<Payment>,
) -> laravel::Result<Redirect> {
    let (form, request) = input.into_parts();
    let session = request.session()?;
    let invoice = find(&key).await?;
    let back = Redirect::to(format!("/admin/billing/invoices/{}", invoice.number));
    let reason = form.reason.as_deref().unwrap_or_default().trim().to_string();
    if reason.is_empty() || reason.chars().count() > 255 {
        session.flash("flash.error", "billing.admin.reason_required");
        return Ok(back);
    }
    // The payment event, written in the payment's own transaction, already
    // records this with the reason; this row adds the admin to the trail.
    let answer = match outcome(billing::mark_paid_by_hand(&invoice, &reason).await) {
        Ok(answer) => answer,
        Err(key) => {
            session.flash("flash.error", key);
            return Ok(back);
        }
    };
    let entry = activity::Entry {
        action: "admin.invoice_marked_paid",
        subject_type: "team",
        subject_id: invoice.team_id.unwrap_or_default(),
        team_id: None,
        properties: Some(json!({ "invoice": invoice.number, "reason": reason })),
    };
    activity::log_admin(&request, admin.id, entry).await;
    let done = if answer == billing::outcome::SUPERSEDED {
        "billing.admin.marked_superseded"
    } else {
        "billing.admin.marked_paid"
    };
    session.flash("flash.success", done);
    Ok(back)
}
