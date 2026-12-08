//! `/admin/teams`: every team on the platform (Go `admin.TeamController`).

use laravel::auth::Authenticated;
use laravel::db::{self, col};
use laravel::prelude::*;
use laravel::time::Timestamp;
use laravel::time::civil::Date;
use serde::Serialize;

use super::users::{PER_PAGE, admin_zone};
use crate::models::{Admin, Team, TeamInvitation, TeamUser, User};

#[laravel::query]
#[derive(Serialize)]
pub struct Filters {
    #[validate(max_length(255))]
    q: Option<String>,
    /// "solo" (owner only) or "many" (2+ members).
    #[validate(one_of("solo", "many"))]
    members: Option<String>,
    from: Option<Date>,
    to: Option<Date>,
}

#[derive(Serialize)]
struct Row {
    #[serde(flatten)]
    team: Team,
    owner: Option<User>,
    members: usize,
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
        .paginate(PER_PAGE)
        .await?
        .appends(&filters);
    let ids: Vec<u64> = teams.items().iter().map(|t| t.id).collect();
    let memberships = TeamUser::query().filter(TeamUser::team_id.is_in(&ids)).get().await?;
    let owners = User::find_many(teams.items().iter().map(|t| t.owner_id).collect::<Vec<_>>()).await?;
    let teams = teams.map(|team| Row {
        owner: owners.iter().find(|u| u.id == team.owner_id).cloned(),
        members: memberships.iter().filter(|m| m.team_id == team.id).count(),
        team,
    });
    Ok(view("admin.teams.index", data! { teams, filters }).into_response())
}

pub async fn show(
    Authenticated(_admin): Authenticated<Admin>,
    Params(team_id): Params<u64>,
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
    Ok(view("admin.teams.show", data! { team, owner, pending, members }).into_response())
}
