//! `/admin/teams`: every team on the platform.

use laravel::auth::Authenticated;
use laravel::db::{self, col};
use laravel::prelude::*;
use laravel::time::Timestamp;
use laravel::time::civil::Date;
use serde::Serialize;
use serde_json::json;

use super::users::admin_zone;
use crate::models::{Admin, Team, TeamInvitation, TeamUser, User};
use crate::services::{billing, team_timeline};
use crate::support::paging;

#[laravel::query]
#[derive(Serialize)]
pub struct Filters {
    #[validate(max_length(255))]
    q: Option<String>,
    /// "solo" (owner only) or "many" (2+ members).
    #[validate(one_of(["solo", "many"]))]
    members: Option<String>,
    from: Option<Date>,
    to: Option<Date>,
    per_page: Option<u64>,
}

#[derive(Serialize)]
struct Row {
    #[serde(flatten)]
    team: Team,
    owner: Option<User>,
    members: usize,
    pending: usize,
    last_activity: Option<Timestamp>,
}

pub async fn index(
    Authenticated(_admin): Authenticated<Admin>,
    Query(filters): Query<Filters>,
) -> laravel::Result<Response> {
    let zone = admin_zone().await?;
    let day_start = |day: Date| day.in_tz(&zone).map(Timestamp::from);
    let mut conditions = Vec::new();
    if let Some(q) = filters.q.as_deref().map(str::trim).filter(|q| !q.is_empty()) {
        let owners = db::table("users")
            .select(["id"])
            .filter(col("name").contains(q) | col("email").contains(q));
        conditions.push(Team::name.contains(q) | Team::owner_id.is_in(owners));
    }
    let crowded = db::table("team_user")
        .select(["team_id"])
        .group_by(["team_id"])
        .having(col("id").count().gt(1));
    match filters.members.as_deref() {
        Some("solo") => conditions.push(Team::id.is_not_in(crowded)),
        Some("many") => conditions.push(Team::id.is_in(crowded)),
        _ => {}
    }
    let (from, to) = match (filters.from, filters.to) {
        (Some(from), Some(to)) if from > to => (Some(to), Some(from)),
        range => range,
    };
    if let Some(from) = from {
        conditions.push(Team::created_at.ge(day_start(from)?));
    }
    if let Some(to) = to {
        conditions.push(Team::created_at.lt(day_start(to.tomorrow()?)?));
    }

    let teams = Team::query()
        .filter(db::all(conditions))
        .order_by(Team::id.desc())
        .paginate(paging::per_page(filters.per_page))
        .await?
        .appends(&filters);
    let pager = paging::pager(&teams);
    let ids: Vec<u64> = teams.items().iter().map(|t| t.id).collect();
    let members: Vec<(u64, i64)> = db::table("team_user")
        .select(("team_id", col("*").count().alias("members")))
        .filter(col("team_id").is_in(&ids))
        .group_by(["team_id"])
        .get()
        .await?;
    let owners = User::find_many(teams.items().iter().map(|t| t.owner_id).collect::<Vec<_>>()).await?;
    let pending: Vec<(u64, i64)> = db::table("team_invitations")
        .select(("team_id", col("*").count().alias("open")))
        .filter(col("team_id").is_in(&ids))
        .filter(col("accepted_at").is_null())
        .filter(col("expires_at").gt(Timestamp::from(laravel::now())))
        .group_by(["team_id"])
        .get()
        .await?;
    let last_activity: Vec<(u64, Timestamp)> = db::table("activity_logs")
        .select(("team_id", col("created_at").max().alias("last")))
        .filter(col("team_id").is_in(&ids))
        .group_by(["team_id"])
        .get()
        .await?;
    let teams: Vec<Row> = teams
        .into_items()
        .into_iter()
        .map(|team| Row {
            owner: owners.iter().find(|u| u.id == team.owner_id).cloned(),
            members: members
                .iter()
                .find(|(id, _)| *id == team.id)
                .map_or(0, |(_, count)| *count as usize),
            pending: pending
                .iter()
                .find(|(id, _)| *id == team.id)
                .map_or(0, |(_, open)| *open as usize),
            last_activity: last_activity.iter().find(|(id, _)| *id == team.id).map(|(_, at)| *at),
            team,
        })
        .collect();
    let active = filters.q.as_deref().is_some_and(|q| !q.trim().is_empty())
        || filters.members.is_some()
        || filters.from.is_some()
        || filters.to.is_some();
    Ok(view(
        "admin.teams.index",
        data! { teams, pager, filters, active, per_page => paging::per_page(filters.per_page) },
    )
    .into_response())
}

#[laravel::query]
pub struct Older {
    #[validate(max_length(40))]
    before: Option<String>,
    skip: Option<usize>,
}

pub async fn show(
    Authenticated(_admin): Authenticated<Admin>,
    Params(team_id): Params<u64>,
    Query(older): Query<Older>,
) -> laravel::Result<Response> {
    let Some(team) = Team::find(team_id).await? else {
        laravel::abort!(404);
    };
    let owner = User::find(team.owner_id).await?;
    let pending = TeamInvitation::query()
        .filter(TeamInvitation::team_id.eq(team.id))
        .filter(TeamInvitation::accepted_at.is_null())
        .filter(TeamInvitation::expires_at.gt(Timestamp::from(laravel::now())))
        .count()
        .await?;
    let memberships = TeamUser::query()
        .filter(TeamUser::team_id.eq(team.id))
        .order_by(TeamUser::id)
        .get()
        .await?;
    let users = User::find_many(memberships.iter().map(|m| m.user_id).collect::<Vec<_>>()).await?;
    let members: Vec<serde_json::Value> = memberships
        .iter()
        .filter_map(|m| {
            let user = users.iter().find(|u| u.id == m.user_id)?;
            let role = if user.id == team.owner_id {
                "owner"
            } else {
                m.role.as_str()
            };
            Some(serde_json::json!({ "user": user, "role": role, "joined_at": m.created_at }))
        })
        .collect();
    let cursor = older
        .before
        .and_then(|at| at.parse::<Timestamp>().ok())
        .map(|at| team_timeline::Cursor {
            at,
            skip: older.skip.unwrap_or(0).min(10_000),
        });
    let (events, next) = team_timeline::page(&team, cursor).await?;
    let billing = billing::status(&team).await?;
    let subscription = json!({
        "state": billing.state,
        "plan": billing.plan.map(|plan| plan.name),
        "period": billing.subscription.as_ref().map(|sub| sub.period.clone()),
        "ends_at": billing.subscription.as_ref().and_then(|sub| sub.ends_at),
        "cancel": billing.subscription.as_ref().is_some_and(|sub| sub.cancel_at_period_end),
        "grace_ends_at": billing.grace_ends_at,
    });
    let older_url = next.map(|next| {
        let at = next.at.to_string();
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("before", &at)
            .append_pair("skip", &next.skip.to_string())
            .finish();
        format!("/admin/teams/{}?{query}#timeline", team.id)
    });
    Ok(view(
        "admin.teams.show",
        data! { team, owner, pending, members, events, older_url, subscription, paged => cursor.is_some() },
    )
    .into_response())
}
