//! `POST /admin/failed-jobs/retry-all`: put every failed job the panel can
//! back on its queue, oldest first.

use laravel::auth::Authenticated;
use laravel::prelude::*;
use serde_json::json;

use crate::models::Admin;
use crate::services::{activity, failed_jobs};

pub async fn store(
    Authenticated(admin): Authenticated<Admin>,
    session: Session,
    request: Request,
) -> laravel::Result<Redirect> {
    let (retried, skipped) = failed_jobs::retry_all().await?;
    if retried > 0 {
        let entry =
            activity::Entry::panel("admin.failed_jobs_retried").with(json!({ "retried": retried, "skipped": skipped }));
        activity::log_admin(&request, admin.id, entry).await;
    }
    let message = match (retried, skipped) {
        (0, 0) => "admin.failed_jobs.none",
        (0, _) => "admin.failed_jobs.not_retryable",
        (_, 0) => "admin.failed_jobs.retried_all",
        _ => "admin.failed_jobs.retried_some",
    };
    session.flash(if retried > 0 { "flash.success" } else { "flash.error" }, message);
    Ok(Redirect::to("/admin/failed-jobs"))
}
