//! The Tasks app: a team's to-dos with an assignee, a priority and a due
//! day. The assignee is told when a task is given to them and once it
//! falls due (the day starting in their own timezone).

use std::collections::{HashMap, HashSet};

use laravel::db::{col, values};
use laravel::model::{create, update};
use laravel::time::civil::Date;
use laravel::time::{Timestamp, ToSpan};
use serde_json::json;

use crate::models::{Task, Team, User};
use crate::services::applications::{self, LimitReached, TASKS};
use crate::services::notifications::notify;
use crate::services::settings::Settings;
use crate::services::team;
use crate::support::sql::write_once;

pub const PRIORITIES: [&str; 3] = ["low", "normal", "high"];

/// What a member fills in; the assignee is a member of the team.
pub struct TaskInput {
    pub title: String,
    pub description: Option<String>,
    pub priority: &'static str,
    pub assignee: Option<User>,
    pub due_on: Option<Date>,
}

pub async fn open_count(team: &Team) -> laravel::Result<i64> {
    Ok(Task::query()
        .filter(Task::team_id.eq(team.id) & Task::completed_at.is_null())
        .count()
        .await? as i64)
}

pub async fn create(team: &Team, actor: &User, input: TaskInput) -> laravel::Result<Result<Task, LimitReached>> {
    let limit = open_limit(team).await?;
    let task = laravel::db::transaction(async |_| {
        applications::lock_team(team.id).await?;
        if open_count(team).await? >= limit {
            return Ok(None);
        }
        Ok(Some(
            create!(Task {
                team_id: team.id,
                title: input.title.trim(),
                description: input.description.clone(),
                priority: input.priority,
                assignee_id: input.assignee.as_ref().map(|user| user.id),
                created_by: actor.id,
                due_on: input.due_on
            })
            .await?,
        ))
    })
    .await?;
    let Some(task) = task else {
        return Ok(Err(LimitReached(limit)));
    };
    if let Some(assignee) = &input.assignee {
        tell_assignee(team, &task, actor, assignee).await;
    }
    Ok(Ok(task))
}

pub async fn save(team: &Team, task: &mut Task, actor: &User, input: TaskInput) -> laravel::Result<()> {
    let reassigned = input.assignee.as_ref().map(|user| user.id) != task.assignee_id;
    let redated = input.due_on != task.due_on;
    let mut values = values! {
        title: input.title.trim(),
        description: input.description.clone(),
        priority: input.priority,
        assignee_id: input.assignee.as_ref().map(|user| user.id),
        due_on: input.due_on,
        updated_at: laravel::now().timestamp(),
    };
    // Not through the model: it skips a column that was empty when the task
    // was read, and the notifier may have claimed it since.
    if reassigned || redated {
        values = values.set("due_notified_at", None::<Timestamp>);
    }
    laravel::db::table("tasks")
        .filter(col("id").eq(task.id))
        .update(values)
        .await?;
    // Deleted meanwhile: 404, not "saved".
    *task = Task::find_or_fail(task.id).await?;
    if reassigned && let Some(assignee) = &input.assignee {
        tell_assignee(team, task, actor, assignee).await;
    }
    Ok(())
}

pub async fn complete(task: &mut Task, actor: &User) -> laravel::Result<()> {
    if task.completed_at.is_some() {
        return Ok(());
    }
    // Of two members finishing it together the first one is kept.
    let now = laravel::now().timestamp();
    laravel::db::table("tasks")
        .filter(col("id").eq(task.id) & col("completed_at").is_null())
        .update(values! { completed_at: now, completed_by: actor.id, updated_at: now })
        .await?;
    *task = Task::find_or_fail(task.id).await?;
    Ok(())
}

/// Opens a done task again, within the open-task limit.
pub async fn reopen(team: &Team, task: &mut Task) -> laravel::Result<Result<(), LimitReached>> {
    if task.completed_at.is_none() {
        return Ok(Ok(()));
    }
    let limit = open_limit(team).await?;
    let reopened = laravel::db::transaction(async |_| {
        applications::lock_team(team.id).await?;
        if open_count(team).await? >= limit {
            return Ok(false);
        }
        laravel::db::table("tasks")
            .filter(col("id").eq(task.id))
            .update(values! { completed_at: None::<Timestamp>, completed_by: None::<u64> })
            .await?;
        Ok(true)
    })
    .await?;
    if !reopened {
        return Ok(Err(LimitReached(limit)));
    }
    task.completed_at = None;
    task.completed_by = None;
    Ok(Ok(()))
}

/// Leaves the member's tasks in the team unassigned (they left it).
pub async fn unassign(team_id: u64, user_id: u64) -> laravel::Result<()> {
    update!(Task::query().filter(Task::team_id.eq(team_id) & Task::assignee_id.eq(user_id)) {
        assignee_id: None::<u64>,
    })
    .await?;
    Ok(())
}

/// Tells assignees about the open tasks due today or overdue in their
/// timezone, once per task (`due_notified_at` claims it). Answers how many
/// were told.
pub async fn notify_due() -> laravel::Result<u64> {
    let settings = Settings::load().await?;
    // No zone is a day ahead of UTC by more than one day.
    let horizon = laravel::time::today().checked_add(1.day())?;
    let due = Task::query()
        .filter(
            Task::completed_at.is_null()
                & Task::due_notified_at.is_null()
                & Task::assignee_id.is_not_null()
                & Task::due_on.le(horizon),
        )
        .order_by(Task::due_on)
        .order_by(Task::id)
        .limit(500)
        .get()
        .await?;
    let teams: HashMap<u64, Team> = Team::find_many(due.iter().map(|task| task.team_id).collect::<HashSet<_>>())
        .await?
        .into_iter()
        .map(|team| (team.id, team))
        .collect();
    let assignees: HashMap<u64, User> =
        User::find_many(due.iter().filter_map(|task| task.assignee_id).collect::<HashSet<_>>())
            .await?
            .into_iter()
            .map(|user| (user.id, user))
            .collect();
    let mut told = 0;
    for task in due {
        let (Some(team), Some(assignee)) = (
            teams.get(&task.team_id),
            assignees.get(&task.assignee_id.unwrap_or_default()),
        ) else {
            continue;
        };
        let zone = settings.member_zone(&assignee.timezone);
        let today = laravel::now().in_tz(&zone)?.date();
        if task.due_on.is_none_or(|day| day > today) {
            continue;
        }
        let claimed = write_once(
            laravel::db::table("tasks")
                .filter(col("id").eq(task.id) & col("due_notified_at").is_null())
                .update(values! { due_notified_at: laravel::now().timestamp() }),
        )
        .await?;
        if claimed == 0 || assignee.suspended_at.is_some() || !applications::is_enabled(team, TASKS).await? {
            continue;
        }
        let kind = if task.due_on == Some(today) {
            "apps.task_due"
        } else {
            "apps.task_overdue"
        };
        notify(
            assignee,
            kind,
            &[("task", task.title.clone()), ("team", team.name.clone())],
            Some(json!({ "url": tasks_url(team) })),
        )
        .await;
        told += 1;
    }
    Ok(told)
}

async fn open_limit(team: &Team) -> laravel::Result<i64> {
    let app = applications::spec(TASKS).expect("tasks is registered");
    applications::limit(team, app).await
}

async fn tell_assignee(team: &Team, task: &Task, actor: &User, assignee: &User) {
    if assignee.id == actor.id {
        return;
    }
    notify(
        assignee,
        "apps.task_assigned",
        &[
            ("name", actor.display_name().to_string()),
            ("task", task.title.clone()),
            ("team", team.name.clone()),
        ],
        Some(json!({ "url": tasks_url(team) })),
    )
    .await;
}

fn tasks_url(team: &Team) -> String {
    format!("/teams/{}/tasks?assignee=me", team.id)
}

/// The member `user_id` of the team, to assign a task to.
pub async fn assignable(team: &Team, user_id: u64) -> laravel::Result<Option<User>> {
    if team::role_in(team, user_id).await?.is_none() {
        return Ok(None);
    }
    User::find(user_id).await
}
