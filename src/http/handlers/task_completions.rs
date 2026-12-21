//! `/teams/{team}/tasks/{task}/completion`: marks a task done (`store`)
//! or opens it again (`destroy`, within the open-task limit).

use laravel::auth::Authenticated;
use laravel::prelude::*;

use super::tasks;
use crate::models::User;
use crate::services::applications::{self, TASKS};
use crate::services::{tasks as task_service, team};
use crate::support::{htmx, lang};

pub async fn store(
    Authenticated(user): Authenticated<User>,
    Params((team_id, task_id)): Params<(u64, u64)>,
    request: Request,
) -> laravel::Result<Response> {
    let (team, role) = applications::workspace(&user, team_id, TASKS).await?;
    let mut task = tasks::find(&team, task_id).await?;
    let session = request.session()?;
    let back = back(&request, team.id);
    if !team::can_contribute(&role) {
        session.flash("flash.error", "team.forbidden");
        return Ok(htmx::location(&request, &back));
    }
    if task.completed_at.is_none() {
        task_service::complete(&mut task, &user).await?;
        tasks::log(&request, &user, "task.completed", &task).await;
    }
    session.flash("flash.success", "apps.tasks.completed");
    Ok(htmx::location(&request, &back))
}

pub async fn destroy(
    Authenticated(user): Authenticated<User>,
    Params((team_id, task_id)): Params<(u64, u64)>,
    request: Request,
) -> laravel::Result<Response> {
    let (team, role) = applications::workspace(&user, team_id, TASKS).await?;
    let mut task = tasks::find(&team, task_id).await?;
    let session = request.session()?;
    let back = back(&request, team.id);
    if !team::can_contribute(&role) {
        session.flash("flash.error", "team.forbidden");
        return Ok(htmx::location(&request, &back));
    }
    match task_service::reopen(&team, &mut task).await? {
        Ok(()) => session.flash("flash.success", "apps.tasks.reopened"),
        Err(limit) => {
            let message = lang::get_with(&user.locale, "apps.tasks.limit_reached", &[("n", limit.0.to_string())]);
            session.flash("flash.error", message);
        }
    }
    Ok(htmx::location(&request, &back))
}

/// The list the member came from, filters kept; the plain list otherwise.
fn back(request: &Request, team_id: u64) -> String {
    let list = format!("/teams/{team_id}/tasks");
    request
        .header("referer")
        .and_then(|referer| referer.find(&list).map(|at| referer[at..].to_string()))
        .filter(|path| path == &list || path.starts_with(&format!("{list}?")))
        .unwrap_or(list)
}
