//! `GET /teams/{team}/activity`: the team's full audit trail (PRD M8-4).

use laravel::auth::Authenticated;
use laravel::db::{self, col};
use laravel::prelude::*;
use laravel::time::civil::Date;
use serde::Serialize;

use crate::models::{ActivityLog, TeamUser, User};
use crate::services::activity;
use crate::services::settings::Settings;
use crate::services::team;
use crate::support::timezones;

#[laravel::query]
#[derive(Serialize)]
pub struct Filters {
    from: Option<Date>,
    to: Option<Date>,
    member: Option<u64>,
    #[validate(max_length(40))]
    category: Option<String>,
}

pub async fn index(
    Authenticated(user): Authenticated<User>,
    Params(team_id): Params<u64>,
    Query(mut filters): Query<Filters>,
) -> laravel::Result<Response> {
    let Some((team, _)) = team::membership(&user, team_id).await? else {
        laravel::abort!(403);
    };
    if let (Some(from), Some(to)) = (filters.from, filters.to)
        && from > to
    {
        (filters.from, filters.to) = (Some(to), Some(from));
    }
    let categories: Vec<String> = db::table("activity_logs")
        .select(["category"])
        .distinct()
        .filter(col("team_id").eq(team.id) & col("category").ne(""))
        .order_by("category")
        .pluck("category")
        .await?;
    if filters.category.as_ref().is_some_and(|c| !categories.contains(c)) {
        filters.category = None;
    }

    let zone = timezones::display_zone(&user.timezone, &Settings::load().await?.string("app.display_timezone"));
    let day_start = |day: Date| day.in_tz(&zone).map(|start| start.timestamp());
    let from = filters.from.map(day_start).transpose()?;
    let until = filters.to.map(|day| day_start(day.tomorrow()?)).transpose()?;

    let entries = ActivityLog::query()
        .filter(ActivityLog::team_id.eq(team.id))
        .filter(from.map(|from| ActivityLog::created_at.ge(from)))
        .filter(until.map(|until| ActivityLog::created_at.lt(until)))
        .filter(
            filters
                .member
                .map(|id| ActivityLog::actor_type.eq("user") & ActivityLog::actor_id.eq(id)),
        )
        .filter(filters.category.clone().map(|c| ActivityLog::category.eq(c)))
        .order_by(ActivityLog::id.desc())
        .paginate(25)
        .await?
        .appends(&filters);
    let actors = activity::Actors::of(entries.items()).await?;
    let entries = entries.map(|row| actors.entry(row));

    let member_ids = TeamUser::query()
        .filter(TeamUser::team_id.eq(team.id))
        .pluck(TeamUser::user_id)
        .await?;
    let members: Vec<serde_json::Value> = User::find_many(member_ids)
        .await?
        .into_iter()
        .map(|member| {
            let label = if member.name.is_empty() {
                member.email
            } else {
                member.name
            };
            serde_json::json!({ "id": member.id, "label": label })
        })
        .collect();

    Ok(view("teams.activity", data! { team, entries, categories, members, filters }).into_response())
}
