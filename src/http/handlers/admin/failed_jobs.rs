//! `/admin/failed-jobs`: queued jobs that failed for good, with the queue's
//! depth.

use laravel::auth::Authenticated;
use laravel::prelude::*;
use serde::Serialize;
use serde_json::{Value, json};

use crate::models::{Admin, FailedJob};
use crate::services::{activity, failed_jobs};
use crate::support::{htmx, paging};

/// How much of an error the list shows before its details.
const ERROR_PREVIEW: usize = 160;

#[laravel::query]
#[derive(Serialize)]
pub struct Filters {
    #[validate(max_length(255))]
    q: Option<String>,
    per_page: Option<u64>,
}

pub async fn index(
    Authenticated(_admin): Authenticated<Admin>,
    Query(filters): Query<Filters>,
) -> laravel::Result<Response> {
    let q = filters.q.as_deref().map(str::trim).filter(|q| !q.is_empty());
    let search =
        q.map(|q| FailedJob::payload.contains(q) | FailedJob::error.contains(q) | FailedJob::queue.contains(q));
    let page = FailedJob::query()
        .filter(search)
        .order_by(FailedJob::id.desc())
        .paginate(paging::per_page(filters.per_page))
        .await?
        .appends(&filters);
    let pager = paging::pager(&page);
    let rows: Vec<Value> = page
        .items()
        .iter()
        .map(|job| {
            let summary: String = job
                .error
                .lines()
                .next()
                .unwrap_or_default()
                .chars()
                .take(ERROR_PREVIEW)
                .collect();
            json!({
                "id": job.id, "job_id": job.job_id, "name": failed_jobs::name(&job.payload),
                "queue": format!("{}:{}", job.connection, job.queue), "summary": summary, "error": job.error,
                "failed_at": job.failed_at, "retryable": failed_jobs::retryable(job),
            })
        })
        .collect();
    let failed = FailedJob::query().count().await?;
    let depth = failed_jobs::depth().await.unwrap_or_else(|error| {
        tracing::warn!(%error, "queue depth");
        None
    });
    let depth = depth.map(|sizes| {
        json!({ "pending": sizes.pending, "delayed": sizes.delayed, "reserved": sizes.reserved,
                "oldest": sizes.oldest_pending, "approximate": sizes.approximate })
    });
    let active = q.is_some();
    Ok(view(
        "admin.failed_jobs.index",
        data! { rows, pager, filters, active, failed, depth, per_page => paging::per_page(filters.per_page) },
    )
    .into_response())
}

/// Drops a failed job for good.
pub async fn destroy(
    Authenticated(admin): Authenticated<Admin>,
    Params(id): Params<u64>,
    session: Session,
    request: Request,
) -> laravel::Result<Response> {
    let Some(job) = FailedJob::find(id).await? else {
        laravel::abort!(404);
    };
    let name = failed_jobs::name(&job.payload);
    job.delete().await?;
    let entry = activity::Entry::panel("admin.failed_job_deleted").with(json!({ "job": name }));
    activity::log_admin(&request, admin.id, entry).await;
    session.flash("flash.success", "admin.failed_jobs.deleted");
    Ok(htmx::location(&request, "/admin/failed-jobs"))
}
