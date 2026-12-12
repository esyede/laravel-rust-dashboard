//! `POST /admin/failed-jobs/{job}/retry`: put a failed job back on its queue.

use laravel::auth::Authenticated;
use laravel::prelude::*;
use serde_json::json;

use crate::models::{Admin, FailedJob};
use crate::services::{activity, failed_jobs};

pub async fn store(
    Authenticated(admin): Authenticated<Admin>,
    Params(id): Params<u64>,
    session: Session,
    request: Request,
) -> laravel::Result<Redirect> {
    let back = Redirect::to("/admin/failed-jobs");
    let Some(job) = FailedJob::find(id).await? else {
        session.flash("flash.error", "admin.failed_jobs.gone");
        return Ok(back);
    };
    if let Err(error) = failed_jobs::retry(&job).await? {
        session.flash("flash.error", error.to_string());
        return Ok(back);
    }
    let name = failed_jobs::name(&job.payload);
    let entry = activity::Entry::panel("admin.failed_job_retried").with(json!({ "job": name }));
    activity::log_admin(&request, admin.id, entry).await;
    session.flash("flash.success", "admin.failed_jobs.retried");
    Ok(back)
}
