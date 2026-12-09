//! `POST /admin/kyc/{kyc}/approve` and `/reject`: the review decision; the
//! member is notified either way.

use laravel::auth::Authenticated;
use laravel::prelude::*;
use laravel::validation::ValidRequest;
use serde_json::json;

use crate::models::{Admin, KycSubmission};
use crate::services::{activity, kyc};
use crate::support::htmx;

async fn decided(
    request: &Request,
    admin: &Admin,
    row: &KycSubmission,
    outcome: Result<(), kyc::Error>,
    action: &str,
    properties: Option<serde_json::Value>,
    flash: &str,
) -> laravel::Result<Response> {
    let session = request.session()?;
    match outcome {
        Ok(()) => {
            let entry = activity::Entry {
                action,
                subject_type: "kyc",
                subject_id: row.id,
                team_id: None,
                properties,
            };
            activity::log_admin(request, admin.id, entry).await;
            session.flash("flash.success", flash);
        }
        Err(error) => session.flash("flash.error", error.to_string()),
    }
    Ok(back(request))
}

/// The list the dialog was opened on, with its filters.
fn back(request: &Request) -> Response {
    let list = request
        .header("Referer")
        .and_then(|referer| referer.find("/admin/kyc").map(|at| referer[at..].to_string()))
        .filter(|path| path == "/admin/kyc" || path.starts_with("/admin/kyc?"))
        .unwrap_or_else(|| "/admin/kyc".into());
    htmx::location(request, &list)
}

async fn find(id: u64) -> laravel::Result<KycSubmission> {
    match KycSubmission::find(id).await? {
        Some(row) => Ok(row),
        None => laravel::abort!(404),
    }
}

pub async fn approve(
    Authenticated(admin): Authenticated<Admin>,
    Params(id): Params<u64>,
    request: Request,
) -> laravel::Result<Response> {
    let row = find(id).await?;
    let outcome = kyc::approve(&admin, &row).await?;
    decided(
        &request,
        &admin,
        &row,
        outcome,
        "kyc.approved",
        None,
        "admin.kyc.approved",
    )
    .await
}

#[laravel::input]
#[validate(authenticated)]
pub struct Rejection {
    /// One of the listed reasons, or `other` with `other_reason`.
    reason: Option<String>,
    other_reason: Option<String>,
}

pub async fn reject(
    Authenticated(admin): Authenticated<Admin>,
    Params(id): Params<u64>,
    input: ValidRequest<Rejection>,
) -> laravel::Result<Response> {
    let (form, request) = input.into_parts();
    let row = find(id).await?;
    let chosen = form.reason.as_deref().unwrap_or_default().trim();
    let reason = if chosen == "other" {
        form.other_reason.as_deref().unwrap_or_default().trim()
    } else {
        chosen
    }
    .to_string();
    if reason.is_empty() || reason.chars().count() > 1000 {
        request.session()?.flash("flash.error", "admin.kyc.reason_required");
        return Ok(back(&request));
    }
    let outcome = kyc::reject(&admin, &row, &reason).await?;
    let properties = Some(json!({ "reason": reason }));
    decided(
        &request,
        &admin,
        &row,
        outcome,
        "kyc.rejected",
        properties,
        "admin.kyc.rejected",
    )
    .await
}
