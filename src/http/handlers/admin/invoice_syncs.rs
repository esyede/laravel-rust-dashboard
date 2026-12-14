//! `POST /admin/billing/invoices/{invoice}/sync`: ask the gateway where the
//! invoice's payment stands and apply the answer, for a lost callback.

use laravel::auth::Authenticated;
use laravel::prelude::*;

use super::billing_invoices::find;
use crate::http::handlers::billing::outcome;
use crate::models::Admin;
use crate::services::billing;

pub async fn store(
    Authenticated(_admin): Authenticated<Admin>,
    session: Session,
    Params(key): Params<String>,
) -> laravel::Result<Redirect> {
    let invoice = find(&key).await?;
    match outcome(billing::sync_invoice(&invoice).await) {
        Ok(billing::outcome::PAID) => session.flash("flash.success", "billing.admin.synced_paid"),
        Ok(_) => session.flash("flash.success", "billing.admin.synced"),
        Err(key) => session.flash("flash.error", key),
    }
    Ok(Redirect::to(format!("/admin/billing/invoices/{}", invoice.number)))
}
