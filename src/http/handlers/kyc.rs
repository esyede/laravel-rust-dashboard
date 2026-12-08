//! `/settings/kyc`: the member's identity verification status and upload
//! form (PRD M17).

use std::collections::HashMap;

use laravel::auth::Authenticated;
use laravel::http::UploadedFile;
use laravel::prelude::*;
use laravel::validation::ValidRequest;
use serde_json::{Value, json};

use crate::models::User;
use crate::services::{activity, kyc};
use crate::support::htmx;

async fn state(user: &User) -> laravel::Result<Value> {
    Ok(match kyc::latest(user).await? {
        None => json!({ "status": "none" }),
        Some(row) => json!({
            "status": row.status, "submitted_at": row.created_at,
            "reviewed_at": row.reviewed_at, "reason": row.rejection_reason,
        }),
    })
}

fn can_submit(state: &Value) -> bool {
    matches!(state["status"].as_str(), Some("none" | "rejected"))
}

async fn page(user: &User, errors: HashMap<&str, &str>, status: u16) -> laravel::Result<Response> {
    let state = state(user).await?;
    let mut response = view(
        "settings.kyc",
        data! { kyc => &state, can_submit => can_submit(&state), errors, max_mb => kyc::max_bytes().await? >> 20 },
    )
    .into_response();
    *response.status_mut() = laravel::http::StatusCode::from_u16(status).unwrap_or_default();
    Ok(response)
}

pub async fn show(Authenticated(user): Authenticated<User>) -> laravel::Result<Response> {
    page(&user, HashMap::new(), 200).await
}

#[laravel::input]
#[validate(authenticated)]
pub struct Submission {
    document: Option<UploadedFile>,
    selfie: Option<UploadedFile>,
}

/// Checks both uploads and saves a pending submission. A bad upload
/// answers 422: htmx swaps only the form, a plain request gets the page.
pub async fn store(
    Authenticated(user): Authenticated<User>,
    input: ValidRequest<Submission>,
) -> laravel::Result<Response> {
    let (form, request) = input.into_parts();
    let session = request.session()?;
    if !can_submit(&state(&user).await?) {
        session.flash("flash.error", "kyc.errors.already_active");
        return Ok(Redirect::to("/settings/kyc").into_response());
    }
    let max = kyc::max_bytes().await?;
    let mut errors = HashMap::new();
    let mut files = Vec::new();
    for (field, upload) in [("document", form.document), ("selfie", form.selfie)] {
        let bytes = match upload {
            Some(file) => file.bytes().await?.to_vec(),
            None => Vec::new(),
        };
        match kyc::sniff(&bytes, max) {
            Ok(mime) => files.push((bytes, mime)),
            Err(problem) => {
                errors.insert(field, problem);
            }
        }
    }
    if !errors.is_empty() {
        if htmx::is_htmx(&request) {
            let mut response = view("settings.kyc_form", data! { errors, max_mb => max >> 20 }).into_response();
            *response.status_mut() = laravel::http::StatusCode::UNPROCESSABLE_ENTITY;
            return Ok(response);
        }
        return page(&user, errors, 422).await;
    }
    let (selfie, document) = (files.pop().unwrap(), files.pop().unwrap());
    match kyc::submit(&user, (&document.0, document.1), (&selfie.0, selfie.1)).await? {
        Ok(row) => {
            let entry = activity::Entry {
                action: "kyc.submitted",
                subject_type: "kyc",
                subject_id: row.id,
                team_id: None,
                properties: None,
            };
            activity::log(&request, user.id, entry).await;
            session.flash("flash.success", "kyc.submitted");
        }
        Err(error) => session.flash("flash.error", error.to_string()),
    }
    Ok(htmx::location(&request, "/settings/kyc"))
}
