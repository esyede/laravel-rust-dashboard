//! `POST /admin/kyc/{kyc}/approve` and `/reject`: the review decision; the
//! member is notified either way.

use laravel::auth::Authenticated;
use laravel::prelude::*;
use laravel::validation::{InvalidInput, ValidRequest};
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
    Ok(htmx::location(request, &format!("/admin/kyc/{}", row.id)))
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
    reason: Option<String>,
}

pub async fn reject(
    Authenticated(admin): Authenticated<Admin>,
    Params(id): Params<u64>,
    input: ValidRequest<Rejection>,
) -> laravel::Result<Response> {
    let (form, request) = input.into_parts();
    let row = find(id).await?;
    let reason = form.reason.as_deref().unwrap_or_default().trim().to_string();
    if reason.is_empty() || reason.len() > 1000 {
        let mut invalid = InvalidInput::new();
        invalid.add("reason", "admin.kyc.reason_required");
        return Err(invalid.into());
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
