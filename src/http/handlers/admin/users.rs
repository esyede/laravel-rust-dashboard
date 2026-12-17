//! `/admin/users`: the member accounts.

use laravel::auth::Authenticated;
use laravel::db::{self, Condition, col};
use laravel::prelude::*;
use laravel::time::civil::Date;
use laravel::time::{Timestamp, ToSpan};
use laravel::validation::ValidRequest;
use serde::Serialize;

use crate::models::{ActivityLog, Admin, KycSubmission, Team, TeamUser, User};
use crate::services::settings::Settings;
use crate::services::team::Permissions;
use crate::services::{accounts, activity, admin_users};
use crate::support::{lang, paging, timezones};

pub const PER_PAGE: u64 = 25;

/// The filters shared by the list and the CSV export.
#[laravel::query]
#[derive(Serialize, Default)]
pub struct Filters {
    #[validate(max_length(255))]
    pub q: Option<String>,
    #[validate(one_of(["active", "suspended"]))]
    pub status: Option<String>,
    /// Joined on or after this day (display zone).
    pub from: Option<Date>,
    /// Joined on or before this day.
    pub to: Option<Date>,
    #[validate(one_of(["yes", "no"]))]
    pub verified: Option<String>,
    /// "30" | "90" days without a sign-in (never counts), or "never".
    #[validate(one_of(["30", "90", "never"]))]
    pub inactive: Option<String>,
    pub team: Option<u64>,
    #[validate(one_of(["none", "pending", "approved", "rejected"]))]
    pub kyc: Option<String>,
    #[validate(one_of(["on", "off"]))]
    pub two_factor: Option<String>,
    pub per_page: Option<u64>,
}

impl Filters {
    pub async fn conditions(&self) -> laravel::Result<Vec<Condition>> {
        let zone = admin_zone().await?;
        let day_start = |day: Date| day.in_tz(&zone).map(Timestamp::from);
        let mut out = Vec::new();
        if let Some(q) = self.q.as_deref().map(str::trim).filter(|q| !q.is_empty()) {
            out.push(User::name.contains(q) | User::email.contains(q));
        }
        match self.status.as_deref() {
            Some("active") => out.push(User::suspended_at.is_null()),
            Some("suspended") => out.push(User::suspended_at.is_not_null()),
            _ => {}
        }
        let (from, to) = match (self.from, self.to) {
            (Some(from), Some(to)) if from > to => (Some(to), Some(from)),
            range => range,
        };
        if let Some(from) = from {
            out.push(User::created_at.ge(day_start(from)?));
        }
        if let Some(to) = to {
            out.push(User::created_at.lt(day_start(to.tomorrow()?)?));
        }
        match self.two_factor.as_deref() {
            Some("on") => out.push(User::totp_confirmed_at.is_not_null()),
            Some("off") => out.push(User::totp_confirmed_at.is_null()),
            _ => {}
        }
        match self.verified.as_deref() {
            Some("yes") => out.push(User::email_verified_at.is_not_null()),
            Some("no") => out.push(User::email_verified_at.is_null()),
            _ => {}
        }
        match self.inactive.as_deref() {
            Some("never") => out.push(User::last_login_at.is_null()),
            Some(days) => {
                let days: i64 = days.parse().unwrap_or(30);
                let since = Timestamp::from(laravel::now().minus(days.days()));
                out.push(User::last_login_at.is_null() | User::last_login_at.lt(since));
            }
            None => {}
        }
        match self.kyc.as_deref() {
            Some("none") => out.push(User::id.is_not_in(db::table("kyc_submissions").select(["user_id"]))),
            Some(status) => {
                let latest = db::table("kyc_submissions")
                    .select([col("id").max()])
                    .group_by(["user_id"]);
                let users = db::table("kyc_submissions")
                    .select(["user_id"])
                    .filter(col("status").eq(status) & col("id").is_in(latest));
                out.push(User::id.is_in(users));
            }
            None => {}
        }
        if let Some(team) = self.team {
            let members = db::table("team_user")
                .select(["user_id"])
                .filter(col("team_id").eq(team));
            out.push(User::id.is_in(members));
        }
        Ok(out)
    }
}

/// The options a remote team select starts with: the team filtered by, if
/// it still exists (the "any" option is the template's).
pub async fn team_option(id: Option<u64>) -> laravel::Result<Vec<[String; 2]>> {
    Ok(match id {
        Some(id) => Team::find(id)
            .await?
            .map(|team| vec![[team.id.to_string(), team.name]])
            .unwrap_or_default(),
        None => Vec::new(),
    })
}

/// The zone admin pages read times in (the app's display zone).
pub async fn admin_zone() -> laravel::Result<String> {
    Ok(timezones::display_zone(
        "",
        &Settings::load().await?.string("app.display_timezone"),
    ))
}

#[derive(Serialize)]
struct Row {
    #[serde(flatten)]
    user: User,
    teams: Vec<Team>,
    kyc: String,
}

/// Each user's latest KYC status ("none" without a submission).
async fn kyc_statuses(ids: &[u64]) -> laravel::Result<Vec<(u64, String)>> {
    let rows = KycSubmission::query()
        .filter(KycSubmission::user_id.is_in(ids))
        .order_by(KycSubmission::id.desc())
        .get()
        .await?;
    Ok(ids
        .iter()
        .map(|id| {
            let status = rows
                .iter()
                .find(|row| row.user_id == *id)
                .map_or("none", |row| row.status.as_str());
            (*id, status.to_string())
        })
        .collect())
}

pub async fn index(
    Authenticated(_admin): Authenticated<Admin>,
    Query(filters): Query<Filters>,
    request: Request,
) -> laravel::Result<Response> {
    let users = User::query()
        .filter(db::all(filters.conditions().await?))
        .order_by(User::id)
        .paginate(paging::per_page(filters.per_page))
        .await?
        .appends(&filters);
    let pager = paging::pager(&users);
    let ids: Vec<u64> = users.items().iter().map(|u| u.id).collect();
    let memberships = TeamUser::query().filter(TeamUser::user_id.is_in(&ids)).get().await?;
    let teams = Team::find_many(memberships.iter().map(|m| m.team_id).collect::<Vec<_>>()).await?;
    let statuses = kyc_statuses(&ids).await?;
    let users = users.map(|user| Row {
        kyc: statuses
            .iter()
            .find(|(id, _)| *id == user.id)
            .map(|(_, status)| status.clone())
            .unwrap_or_default(),
        teams: memberships
            .iter()
            .filter(|m| m.user_id == user.id)
            .filter_map(|m| teams.iter().find(|t| t.id == m.team_id).cloned())
            .collect(),
        user,
    });
    let team_options = team_option(filters.team).await?;
    let active = filters.q.as_deref().is_some_and(|q| !q.trim().is_empty())
        || filters.status.is_some()
        || filters.from.is_some()
        || filters.to.is_some()
        || filters.verified.is_some()
        || filters.inactive.is_some()
        || filters.team.is_some()
        || filters.kyc.is_some()
        || filters.two_factor.is_some();
    let export_query = request.uri().query().unwrap_or_default().to_string();
    Ok(view(
        "admin.users.index",
        data! {
            users => users.into_items(),
            pager,
            filters,
            team_options,
            active,
            per_page => paging::per_page(filters.per_page),
            export_query,
        },
    )
    .into_response())
}

/// `?page=` and `?per_page=` of the user's activity.
#[laravel::query]
#[derive(Serialize)]
pub struct ActivityPage {
    per_page: Option<u64>,
}

pub async fn show(
    Authenticated(_admin): Authenticated<Admin>,
    Params(user_id): Params<u64>,
    Query(paging_query): Query<ActivityPage>,
) -> laravel::Result<Response> {
    let Some(user) = User::find(user_id).await? else {
        laravel::abort!(404);
    };
    let memberships = TeamUser::query()
        .filter(TeamUser::user_id.eq(user.id))
        .order_by(TeamUser::id)
        .get()
        .await?;
    let teams = Team::find_many(memberships.iter().map(|m| m.team_id).collect::<Vec<_>>()).await?;
    let memberships: Vec<serde_json::Value> = memberships
        .iter()
        .filter_map(|m| {
            let team = teams.iter().find(|t| t.id == m.team_id)?;
            let is_owner = team.owner_id == user.id;
            let role = if is_owner { "owner" } else { m.role.as_str() };
            let permissions = Permissions::of(role);
            Some(serde_json::json!({
                "team": team,
                "role": role,
                "is_owner": is_owner,
                "manage_members": permissions.manage_members,
                "manage_settings": permissions.manage_settings,
            }))
        })
        .collect();
    // What they did and what was done to their account, newest first.
    let page = ActivityLog::query()
        .filter(
            (ActivityLog::actor_type.eq("user") & ActivityLog::actor_id.eq(user.id))
                | (ActivityLog::subject_type.eq("user") & ActivityLog::subject_id.eq(user.id)),
        )
        .order_by(ActivityLog::id.desc())
        .paginate(paging::per_page(paging_query.per_page))
        .await?
        .appends(&paging_query);
    let activity_pager = paging::pager(&page);
    let activity = activity::feed(page.into_items()).await?;
    let locales = lang::LOCALES;
    let devices: Vec<serde_json::Value> = crate::services::devices::active(&user)
        .await?
        .iter()
        .map(|row| {
            serde_json::json!({
                "id": row.id, "name": crate::services::devices::name(row), "os": row.os, "ip": row.ip,
                "created_at": row.created_at, "last_seen_at": row.last_seen_at, "current": false,
            })
        })
        .collect();
    let kyc = KycSubmission::query()
        .filter(KycSubmission::user_id.eq(user.id))
        .order_by(KycSubmission::id.desc())
        .first()
        .await?;
    Ok(view(
        "admin.users.show",
        data! { user, memberships, activity, activity_pager, locales, devices, kyc },
    )
    .into_response())
}

#[laravel::input]
#[validate(anyone)]
pub struct UpdateUser {
    #[validate(required, max_length(255))]
    name: String,
    #[transform(lowercase)]
    #[validate(required, email, max_length(255))]
    email: String,
    #[validate(required, one_of(["en", "id"]))]
    locale: String,
}

/// Edits name, email and language (the timezone is the member's own). An admin's email change is
/// trusted: unlike a member's own change, it is marked verified at once and logged.
pub async fn update(
    Authenticated(admin): Authenticated<Admin>,
    session: Session,
    Params(user_id): Params<u64>,
    input: ValidRequest<UpdateUser>,
) -> laravel::Result<Redirect> {
    let (form, request) = input.into_parts();
    let back = format!("/admin/users/{user_id}");
    let Some(mut user) = User::find(user_id).await? else {
        laravel::abort!(404);
    };
    let zone = user.timezone.clone();
    match admin_users::update(&mut user, form.name.trim(), &form.email, &form.locale, &zone).await? {
        Ok(email_changed) => {
            let entry = activity::Entry::on_user("admin.user_edited", user.id)
                .with(serde_json::json!({ "email_changed": email_changed }));
            activity::log_admin(&request, admin.id, entry).await;
            session.flash("flash.success", "admin.users.updated");
        }
        Err(error) => session.flash("flash.error", error.to_string()),
    }
    Ok(Redirect::to(back))
}

/// Hard delete, refused while the member owns a team.
pub async fn destroy(
    Authenticated(admin): Authenticated<Admin>,
    session: Session,
    Params(user_id): Params<u64>,
    request: Request,
) -> laravel::Result<Redirect> {
    let Some(user) = User::find(user_id).await? else {
        laravel::abort!(404);
    };
    match accounts::delete(user).await? {
        Ok(removed) => {
            if removed {
                activity::log_admin(&request, admin.id, activity::Entry::on_user("user.deleted", user_id)).await;
            }
            session.flash("flash.success", "admin.users.deleted");
            Ok(Redirect::to("/admin/users"))
        }
        Err(_) => {
            session.flash("flash.error", "admin.users.delete_owns_teams");
            Ok(Redirect::to(format!("/admin/users/{user_id}")))
        }
    }
}
