//! `/admin/mail-logs`: every mail the app sent and what became of it.

use laravel::auth::Authenticated;
use laravel::prelude::*;
use laravel::time::civil::Date;
use serde::Serialize;

use super::users::admin_zone;
use crate::models::{Admin, MailLog};
use crate::services::mail_log::status;
use crate::support::{paging, timezones};

#[laravel::query]
#[derive(Serialize)]
pub struct Filters {
    #[validate(max_length(255))]
    q: Option<String>,
    status: Option<String>,
    from: Option<Date>,
    to: Option<Date>,
    per_page: Option<u64>,
}

pub async fn index(
    Authenticated(_admin): Authenticated<Admin>,
    Query(filters): Query<Filters>,
) -> laravel::Result<Response> {
    let (since, until) = timezones::day_bounds(&admin_zone().await?, filters.from, filters.to)?;
    let q = filters.q.as_deref().map(str::trim).filter(|q| !q.is_empty());
    let search =
        q.map(|q| MailLog::recipient.contains(q) | MailLog::subject.contains(q) | MailLog::template.contains(q));
    let state = filters.status.as_deref().filter(|state| status::ALL.contains(state));
    let rows = MailLog::query()
        .filter(search)
        .filter(state.map(|state| MailLog::status.eq(state)))
        .filter(since.map(|at| MailLog::created_at.ge(at)))
        .filter(until.map(|at| MailLog::created_at.lt(at)))
        .order_by(MailLog::id.desc())
        .paginate(paging::per_page(filters.per_page))
        .await?
        .appends(&filters);
    let pager = paging::pager(&rows);
    let active = q.is_some() || state.is_some() || filters.from.is_some() || filters.to.is_some();
    Ok(view(
        "admin.mail_logs.index",
        data! {
            rows => rows.items(), pager, filters, active, statuses => status::ALL,
            per_page => paging::per_page(filters.per_page),
        },
    )
    .into_response())
}
