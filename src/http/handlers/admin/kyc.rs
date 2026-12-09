//! `/admin/kyc`: identity verification submissions to review. Approving,
//! rejecting and the details are dialogs on the list.

use laravel::auth::Authenticated;
use laravel::db::{self, col};
use laravel::prelude::*;
use laravel::time::civil::Date;
use serde::Serialize;
use serde_json::json;

use super::users::admin_zone;
use crate::models::{Admin, KycSubmission, User};
use crate::services::kyc;
use crate::services::settings::Settings;
use crate::support::{paging, timezones};

#[laravel::query]
#[derive(Serialize)]
pub struct Filters {
    status: Option<String>,
    #[validate(max_length(255))]
    q: Option<String>,
    from: Option<Date>,
    to: Option<Date>,
    per_page: Option<u64>,
}

pub async fn index(
    Authenticated(admin): Authenticated<Admin>,
    Query(mut filters): Query<Filters>,
) -> laravel::Result<Response> {
    let status = filters
        .status
        .clone()
        .filter(|status| matches!(status.as_str(), "all" | "pending" | "approved" | "rejected"))
        .unwrap_or_else(|| "pending".into());
    // Pending is the default: it stays out of the URL.
    filters.status = (status != "pending").then(|| status.clone());
    let (since, until) = timezones::day_bounds(&admin_zone().await?, filters.from, filters.to)?;
    let search = filters.q.as_deref().map(str::trim).filter(|q| !q.is_empty()).map(|q| {
        let people = db::table("users")
            .select(["id"])
            .filter(col("name").contains(q) | col("email").contains(q));
        KycSubmission::user_id.is_in(people)
    });
    let page = KycSubmission::query()
        .filter((status != "all").then(|| KycSubmission::status.eq(&status)))
        .filter(search)
        .filter(since.map(|at| KycSubmission::created_at.ge(at)))
        .filter(until.map(|at| KycSubmission::created_at.lt(at)))
        .order_by(KycSubmission::id.desc())
        .paginate(paging::per_page(filters.per_page))
        .await?
        .appends(&filters);
    let pager = paging::pager(&page);
    let users = User::find_many(page.items().iter().map(|row| row.user_id).collect::<Vec<_>>()).await?;
    let reviewers = Admin::find_many(
        page.items()
            .iter()
            .filter_map(|row| row.reviewed_by)
            .collect::<Vec<_>>(),
    )
    .await?;
    let rows: Vec<_> = page
        .items()
        .iter()
        .map(|row| {
            let user = users.iter().find(|user| user.id == row.user_id);
            json!({
                "id": row.id, "user_id": row.user_id, "status": row.status,
                "name": user.map(|u| u.name.clone()).unwrap_or_default(),
                "email": user.map(|u| u.email.clone()).unwrap_or_default(),
                "created_at": row.created_at, "reviewed_at": row.reviewed_at,
                "reviewer": reviewers.iter().find(|a| Some(a.id) == row.reviewed_by).map(|a| a.name.clone()),
                "note": row.rejection_reason,
            })
        })
        .collect();
    let active = status != "pending"
        || filters.q.as_deref().is_some_and(|q| !q.trim().is_empty())
        || filters.from.is_some()
        || filters.to.is_some();
    Ok(view(
        "admin.kyc.index",
        data! {
            rows, pager, filters, status, active,
            per_page => paging::per_page(filters.per_page),
            reasons => kyc::rejection_reasons(&Settings::load().await?, &admin.locale),
        },
    )
    .into_response())
}
