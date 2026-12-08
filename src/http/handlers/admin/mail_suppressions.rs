//! `/admin/mail-suppressions`: the addresses the mail server refused for
//! good, which get no more mail (Go `MailSuppressionController`).

use laravel::auth::Authenticated;
use laravel::prelude::*;
use laravel::time::civil::Date;
use serde::Serialize;

use super::users::admin_zone;
use crate::models::{Admin, MailSuppression};
use crate::services::activity;
use crate::support::{htmx, paging, timezones};

#[laravel::query]
#[derive(Serialize)]
pub struct Filters {
    #[validate(max_length(255))]
    q: Option<String>,
    from: Option<Date>,
    to: Option<Date>,
    per_page: Option<u64>,
}

pub async fn index(
    Authenticated(_admin): Authenticated<Admin>,
    Query(filters): Query<Filters>,
) -> laravel::Result<Response> {
    let (since, until) = timezones::day_bounds(&admin_zone().await?, filters.from, filters.to)?;
    let search = filters
        .q
        .as_deref()
        .map(str::trim)
        .filter(|q| !q.is_empty())
        .map(|q| MailSuppression::email.contains(q) | MailSuppression::reason.contains(q));
    let rows = MailSuppression::query()
        .filter(search)
        .filter(since.map(|at| MailSuppression::created_at.ge(at)))
        .filter(until.map(|at| MailSuppression::created_at.lt(at)))
        .order_by(MailSuppression::id.desc())
        .paginate(paging::per_page(filters.per_page))
        .await?
        .appends(&filters);
    let pager = paging::pager(&rows);
    let active =
        filters.q.as_deref().is_some_and(|q| !q.trim().is_empty()) || filters.from.is_some() || filters.to.is_some();
    Ok(view(
        "admin.mail_suppressions.index",
        data! { rows => rows.items(), pager, filters, active, per_page => paging::per_page(filters.per_page) },
    )
    .into_response())
}

/// Lets mail go to an address again.
pub async fn destroy(
    Authenticated(admin): Authenticated<Admin>,
    Params(id): Params<u64>,
    session: Session,
    request: Request,
) -> laravel::Result<Response> {
    let Some(row) = MailSuppression::find(id).await? else {
        laravel::abort!(404);
    };
    let email = row.email.clone();
    row.delete().await?;
    let entry =
        activity::Entry::admin("admin.mail_suppression_removed", admin.id).with(serde_json::json!({ "email": email }));
    activity::log_admin(&request, admin.id, entry).await;
    session.flash("flash.success", "admin.suppressions.removed");
    Ok(htmx::location(&request, "/admin/mail-suppressions"))
}
