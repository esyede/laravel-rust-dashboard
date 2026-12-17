//! `GET /admin/dashboard`: KPI cards, the signup chart, system status, top
//! teams, recent signups and activity.

use laravel::auth::Authenticated;
use laravel::cache;
use laravel::db::{self, col};
use laravel::prelude::*;
use laravel::time::{Timestamp, ToSpan};
use serde::{Deserialize, Serialize};

use crate::models::{ActivityLog, Admin, Team, User};
use crate::services::settings::Settings;
use crate::services::{activity, admin_alerts, kyc, log_files, login_guard};
use crate::support::series::{self, Series, Trend};
use crate::support::timezones;

const DAYS: usize = 30;

/// As many audit rows as fit beside the five recent signups (5 list items
/// of 63px over rows of 37px).
const ACTIVITY_ROWS: u64 = 5 * 63 / 37;

/// Whole-table counts and daily series: cached for a minute, they need not
/// be second-accurate.
#[derive(Deserialize, Serialize)]
struct Aggregates {
    total_users: u64,
    new_users: u64,
    new_users_delta: Option<i64>,
    suspended: u64,
    total_teams: u64,
    active_users: u64,
    signups: Series,
    teams: Series,
    sign_ins: Series,
    activity: Series,
    top_teams: Vec<TopTeam>,
}

#[derive(Deserialize, Serialize)]
struct TopTeam {
    id: u64,
    name: String,
    members: i64,
    /// The bar's width against the biggest team.
    percent: i64,
}

pub async fn show(Authenticated(admin): Authenticated<Admin>) -> laravel::Result<Response> {
    let settings = Settings::load().await?;
    let zone = timezones::display_zone("", &settings.string("app.display_timezone"));
    let data = cache::remember("admin.dashboard.aggregates", 60.seconds(), || aggregates(&zone)).await?;

    let recent_signups = User::query().order_by(User::id.desc()).limit(5).get().await?;
    let recent_activity = activity::feed(
        ActivityLog::query()
            .order_by(ActivityLog::id.desc())
            .limit(ACTIVITY_ROWS)
            .get()
            .await?,
    )
    .await?;

    let alerts: Vec<serde_json::Value> = if settings.feature("alerts") {
        admin_alerts::recent()
            .await?
            .into_iter()
            .map(|alert| {
                serde_json::json!({ "kind": alert.kind, "count": alert.count,
                    "at": alert.created_at, "link": admin_alerts::link(&alert.kind) })
            })
            .collect()
    } else {
        Vec::new()
    };

    Ok(view(
        "admin.dashboard",
        data! {
            admin,
            users_trend => Trend::month(data.new_users_delta, data.new_users as i64),
            signups_spark => data.signups.sparkline(),
            signups_week => data.signups.window(7, 0),
            signups_week_trend => data.signups.week_trend(),
            signups_total => data.signups.total(),
            signups_busiest => data.signups.busiest(),
            signups_chart => data.signups.chart(&lang_label(&admin, "admin.dashboard.chart_title"), 240),
            teams_spark => data.teams.sparkline(),
            teams_added => data.teams.total(),
            teams_trend => data.teams.added(),
            sign_ins_spark => data.sign_ins.sparkline(),
            sign_ins_week => data.sign_ins.window(7, 0),
            sign_ins_trend => data.sign_ins.week_trend(),
            activity_spark => data.activity.sparkline(),
            activity_total => data.activity.total(),
            activity_week => data.activity.window(7, 0),
            activity_trend => data.activity.week_trend(),
            data,
            recent_signups,
            recent_activity,
            activity_rows => ACTIVITY_ROWS,
            maintenance => settings.bool("app.maintenance"),
            signup_open => settings.bool("auth.signup_enabled"),
            log_size => log_files::total_size(),
            log_viewer => settings.feature("log_viewer"),
            version => env!("APP_VERSION"),
            login_refused => login_guard::refused_today(login_guard::MailForm::Login, &settings).await,
            signup_refused => login_guard::refused_today(login_guard::MailForm::Signup, &settings).await,
            alerts,
            kyc_waiting => if settings.feature("kyc") { kyc::pending_count().await } else { 0 },
        },
    )
    .into_response())
}

fn lang_label(admin: &Admin, key: &str) -> String {
    crate::support::lang::get(&admin.locale, key)
}

async fn aggregates(zone: &str) -> laravel::Result<Aggregates> {
    // The KPI windows are display-zone days, like the chart buckets, so the
    // two never disagree.
    let today = laravel::now().in_tz(zone)?.start_of_day()?;
    let current = Timestamp::from(today.minus((DAYS as i64 - 1).days()));
    let previous = Timestamp::from(today.minus((2 * DAYS as i64 - 1).days()));

    let new_users = User::query().filter(User::created_at.ge(current)).count().await?;
    let previous_users = User::query()
        .filter(User::created_at.ge(previous) & User::created_at.lt(current))
        .count()
        .await?;
    let sign_ins = col("action").eq("auth.login") & col("actor_type").eq("user");
    Ok(Aggregates {
        total_users: User::query().count().await?,
        new_users,
        new_users_delta: (previous_users > 0)
            .then(|| (new_users as i64 - previous_users as i64) * 100 / previous_users as i64),
        suspended: User::query().filter(User::suspended_at.is_not_null()).count().await?,
        total_teams: Team::query().count().await?,
        active_users: User::query().filter(User::last_login_at.ge(current)).count().await?,
        signups: series::daily_counts("users", zone, "users", None, DAYS).await?,
        teams: series::daily_counts("teams", zone, "teams", None, DAYS).await?,
        sign_ins: series::daily_counts("sign-ins", zone, "activity_logs", Some(sign_ins), DAYS).await?,
        activity: series::daily_counts("activity", zone, "activity_logs", None, DAYS).await?,
        top_teams: top_teams().await?,
    })
}

#[derive(db::FromRow)]
struct TeamSize {
    team_id: u64,
    members: i64,
}

/// The five biggest teams by members, the owner included.
async fn top_teams() -> laravel::Result<Vec<TopTeam>> {
    let sizes: Vec<TeamSize> = db::table("team_user")
        .select(("team_id", col("id").count().alias("members")))
        .group_by(["team_id"])
        .order_by(col("id").count().desc())
        .order_by("team_id")
        .limit(5)
        .get()
        .await?;
    let teams = Team::find_many(sizes.iter().map(|s| s.team_id).collect::<Vec<_>>()).await?;
    let peak = sizes.first().map_or(1, |size| size.members.max(1));
    Ok(sizes
        .iter()
        .filter_map(|size| {
            let team = teams.iter().find(|t| t.id == size.team_id)?;
            Some(TopTeam {
                id: team.id,
                name: team.name.clone(),
                members: size.members,
                percent: size.members * 100 / peak,
            })
        })
        .collect())
}
