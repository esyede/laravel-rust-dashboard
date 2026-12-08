//! `GET /admin/activity-logs`: the whole audit trail (PRD M8-2).

use laravel::auth::Authenticated;
use laravel::db::{self, col};
use laravel::prelude::*;
use laravel::time::Timestamp;
use laravel::time::civil::Date;
use serde::Serialize;

use super::users::admin_zone;
use crate::models::{ActivityLog, Admin, Team, User};
use crate::services::activity::Actors;

const PER_PAGE: u64 = 50;

#[laravel::query]
#[derive(Serialize)]
pub struct Filters {
    #[validate(max_length(100))]
    action: Option<String>,
    #[validate(one_of("user", "admin", "system"))]
    actor: Option<String>,
    #[validate(max_length(40))]
    category: Option<String>,
    #[validate(max_length(255))]
    q: Option<String>,
    from: Option<Date>,
    to: Option<Date>,
    team: Option<u64>,
    user: Option<u64>,
}

#[derive(Serialize)]
struct Row {
    #[serde(flatten)]
    log: ActivityLog,
    actor_name: String,
    team_name: Option<String>,
}

pub async fn index(
    Authenticated(_admin): Authenticated<Admin>,
    Query(filters): Query<Filters>,
) -> laravel::Result<Response> {
    let zone = admin_zone().await?;
    let day_start = |day: Date| day.in_tz(&zone).map(Timestamp::from);
    let (from, to) = match (filters.from, filters.to) {
        (Some(from), Some(to)) if from > to => (Some(to), Some(from)),
        range => range,
    };
    let since = from.map(day_start).transpose()?;
    let until = to.map(|day| day.tomorrow()).transpose()?.map(day_start).transpose()?;
    let search = filters.q.as_deref().map(str::trim).filter(|q| !q.is_empty()).map(|q| {
        let people = |table| {
            db::table(table)
                .select(["id"])
                .filter(col("name").contains(q) | col("email").contains(q))
        };
        let teams = db::table("teams").select(["id"]).filter(col("name").contains(q));
        ActivityLog::action.contains(q)
            | (ActivityLog::actor_type.eq("user") & ActivityLog::actor_id.is_in(people("users")))
            | (ActivityLog::actor_type.eq("admin") & ActivityLog::actor_id.is_in(people("admins")))
            | ActivityLog::team_id.is_in(teams)
    });

    let entries = ActivityLog::query()
        .filter(filters.action.clone().map(|action| ActivityLog::action.eq(action)))
        .filter(filters.actor.clone().map(|actor| ActivityLog::actor_type.eq(actor)))
        .filter(
            filters
                .category
                .clone()
                .map(|category| ActivityLog::category.eq(category)),
        )
        .filter(search)
        .filter(since.map(|at| ActivityLog::created_at.ge(at)))
        .filter(until.map(|at| ActivityLog::created_at.lt(at)))
        .filter(filters.team.map(|team| ActivityLog::team_id.eq(team)))
        .filter(
            filters
                .user
                .map(|user| ActivityLog::actor_type.eq("user") & ActivityLog::actor_id.eq(user)),
        )
        .order_by(ActivityLog::id.desc())
        .paginate(PER_PAGE)
        .await?
        .appends(&filters);
    let actors = Actors::of(entries.items()).await?;
    let teams = Team::find_many(entries.items().iter().filter_map(|row| row.team_id).collect::<Vec<_>>()).await?;
    let entries = entries.map(|log| Row {
        actor_name: actors.name(&log),
        team_name: log
            .team_id
            .and_then(|id| teams.iter().find(|t| t.id == id).map(|t| t.name.clone())),
        log,
    });

    let distinct = |column: &'static str| {
        db::table("activity_logs")
            .select([column])
            .distinct()
            .filter(col(column).ne(""))
            .order_by(column)
            .pluck::<String>(column)
    };
    let actions = distinct("action").await?;
    let categories = distinct("category").await?;
    let selected_user = match filters.user {
        Some(id) => User::find(id).await?,
        None => None,
    };
    let selected_team = match filters.team {
        Some(id) => Team::find(id).await?,
        None => None,
    };
    Ok(view(
        "admin.activity_logs.index",
        data! { entries, filters, actions, categories, selected_user, selected_team },
    )
    .into_response())
}
