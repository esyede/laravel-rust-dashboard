//! `POST /admin/billing/invoices/{invoice}/cancel`: close an unpaid invoice.

use laravel::auth::Authenticated;
use laravel::prelude::*;
use serde_json::json;

use super::billing_invoices::find;
use crate::http::handlers::billing::outcome;
use crate::models::Admin;
use crate::services::{activity, billing};

pub async fn store(
    Authenticated(admin): Authenticated<Admin>,
    Params(key): Params<String>,
    request: Request,
) -> laravel::Result<Redirect> {
    let session = request.session()?;
    let invoice = find(&key).await?;
    match outcome(billing::void_invoice(&invoice).await) {
        Ok(()) => {
            let entry = activity::Entry {
                action: "admin.invoice_canceled",
                subject_type: "team",
                subject_id: invoice.team_id.unwrap_or_default(),
                team_id: None,
                properties: Some(json!({ "invoice": invoice.number })),
            };
            activity::log_admin(&request, admin.id, entry).await;
            session.flash("flash.success", "billing.admin.voided");
        }
        Err(key) => session.flash("flash.error", key),
    }
    Ok(Redirect::to(format!("/admin/billing/invoices/{}", invoice.number)))
}
