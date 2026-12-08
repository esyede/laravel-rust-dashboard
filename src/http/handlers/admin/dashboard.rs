//! `GET /admin/dashboard`: KPIs and the signup chart (PRD M6-3).

use laravel::auth::Authenticated;
use laravel::db::{self, col};
use laravel::prelude::*;
use laravel::time::{Timestamp, ToSpan};
use serde::Serialize;

use crate::models::{ActivityLog, Admin, Team, User};
use crate::services::settings::Settings;
use crate::services::{activity, log_files};
use crate::support::timezones;

const CHART_DAYS: i64 = 30;

#[derive(Serialize)]
struct Bar {
    day: String,
    count: usize,
    percent: usize,
}

pub async fn show(Authenticated(admin): Authenticated<Admin>) -> laravel::Result<Response> {
    let zone = timezones::display_zone("", &Settings::load().await?.string("app.display_timezone"));
    let today = laravel::now().in_tz(&zone)?.start_of_day()?;
    let current = Timestamp::from(today.minus((CHART_DAYS - 1).days()));
    let previous = Timestamp::from(today.minus((2 * CHART_DAYS - 1).days()));

    let total_users = User::query().count().await?;
    let new_users = User::query().filter(User::created_at.ge(current)).count().await?;
    let previous_users = User::query()
        .filter(User::created_at.ge(previous) & User::created_at.lt(current))
        .count()
        .await?;
    let new_users_delta =
        (previous_users > 0).then(|| (new_users as i64 - previous_users as i64) * 100 / previous_users as i64);
    let suspended = User::query().filter(User::suspended_at.is_not_null()).count().await?;
    let active_users = User::query().filter(User::last_login_at.ge(current)).count().await?;
    let total_teams = Team::query().count().await?;

    let signups = signup_chart(&zone, current).await?;
    let recent_signups = User::query().order_by(User::id.desc()).limit(5).get().await?;
    let recent_activity = activity::feed(
        ActivityLog::query()
            .order_by(ActivityLog::id.desc())
            .limit(10)
            .get()
            .await?,
    )
    .await?;
    let top_teams = top_teams().await?;
    let settings = Settings::load().await?;
    let status = serde_json::json!({
        "maintenance": settings.bool("app.maintenance"),
        "signup": settings.bool("auth.signup_enabled"),
        "log_size": log_files::total_size(),
        "version": env!("CARGO_PKG_VERSION"),
    });

    Ok(view(
        "admin.dashboard",
        data! {
            admin,
            total_users,
            new_users,
            new_users_delta,
            suspended,
            active_users,
            total_teams,
            signups,
            recent_signups,
            recent_activity,
            top_teams,
            status,
        },
    )
    .into_response())
}

/// Daily signups for the last 30 days of the display zone, oldest first.
async fn signup_chart(zone: &str, since: Timestamp) -> laravel::Result<Vec<Bar>> {
    let joined: Vec<Timestamp> = User::query()
        .filter(User::created_at.ge(since))
        .pluck(User::created_at)
        .await?;
    let first = since.in_tz(zone)?.date();
    let mut counts = vec![0usize; CHART_DAYS as usize];
    for at in joined {
        let offset = at.in_tz(zone)?.date().since(first)?.get_days();
        if let Some(slot) = usize::try_from(offset).ok().and_then(|i| counts.get_mut(i)) {
            *slot += 1;
        }
    }
    let peak = counts.iter().copied().max().unwrap_or(0).max(1);
    let mut bars = Vec::with_capacity(counts.len());
    for (i, count) in counts.into_iter().enumerate() {
        bars.push(Bar {
            day: first.checked_add((i as i64).days())?.to_string(),
            count,
            percent: count * 100 / peak,
        });
    }
    Ok(bars)
}

#[derive(db::FromRow)]
struct TeamSize {
    team_id: u64,
    members: i64,
}

/// The five biggest teams by members, the owner included.
async fn top_teams() -> laravel::Result<Vec<serde_json::Value>> {
    let sizes: Vec<TeamSize> = db::table("team_user")
        .select(("team_id", col("id").count().alias("members")))
        .group_by(["team_id"])
        .order_by(col("id").count().desc())
        .order_by("team_id")
        .limit(5)
        .get()
        .await?;
    let teams = Team::find_many(sizes.iter().map(|s| s.team_id).collect::<Vec<_>>()).await?;
    Ok(sizes
        .iter()
        .filter_map(|size| {
            let team = teams.iter().find(|t| t.id == size.team_id)?;
            Some(serde_json::json!({ "id": team.id, "name": team.name, "members": size.members }))
        })
        .collect())
}
