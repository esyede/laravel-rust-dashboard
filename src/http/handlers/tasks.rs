//! `/teams/{team}/tasks`: the Tasks app. Members see the team's tasks;
//! everyone but viewers adds, edits, assigns and completes them; the
//! creator and the team's managers delete one.

use laravel::auth::Authenticated;
use laravel::prelude::*;
use laravel::time::ToSpan;
use laravel::time::civil::Date;
use laravel::validation::{InvalidInput, ValidRequest};
use serde::Serialize;
use serde_json::{Value, json};

use crate::models::{Task, Team, User};
use crate::services::applications::{self, TASKS};
use crate::services::tasks::{self as task_service, PRIORITIES, TaskInput};
use crate::services::{activity, team};
use crate::support::{lang, paging};

#[laravel::query]
#[derive(Serialize)]
pub struct Filters {
    status: Option<String>,
    assignee: Option<String>,
    priority: Option<String>,
    due: Option<String>,
    q: Option<String>,
    per_page: Option<u64>,
}

impl Filters {
    /// Unknown values are dropped, not refused: a stale link still lists.
    fn sanitized(mut self) -> Self {
        self.status = self.status.filter(|s| matches!(s.as_str(), "done" | "all"));
        self.assignee = self
            .assignee
            .filter(|a| a == "me" || a == "none" || a.parse::<u64>().is_ok());
        self.priority = self.priority.filter(|p| PRIORITIES.contains(&p.as_str()));
        self.due = self.due.filter(|d| matches!(d.as_str(), "overdue" | "today" | "week"));
        self.q = self
            .q
            .map(|q| q.trim().chars().take(100).collect::<String>())
            .filter(|q| !q.is_empty());
        self
    }

    fn active(&self) -> bool {
        self.status.is_some()
            || self.assignee.is_some()
            || self.priority.is_some()
            || self.due.is_some()
            || self.q.is_some()
    }
}

pub async fn index(
    Authenticated(user): Authenticated<User>,
    Params(team_id): Params<u64>,
    Query(filters): Query<Filters>,
) -> laravel::Result<Response> {
    let (team, role) = applications::workspace(&user, team_id, TASKS).await?;
    let filters = filters.sanitized();
    let tz = super::notes::zone(&user).await?;
    let today = laravel::now().in_tz(&tz)?.date();

    let status = match filters.status.as_deref() {
        Some("done") => Some(Task::completed_at.is_not_null()),
        Some(_) => None,
        None => Some(Task::completed_at.is_null()),
    };
    let assignee = match filters.assignee.as_deref() {
        Some("me") => Some(Task::assignee_id.eq(user.id)),
        Some("none") => Some(Task::assignee_id.is_null()),
        Some(id) => id.parse::<u64>().ok().map(|id| Task::assignee_id.eq(id)),
        None => None,
    };
    let due = match filters.due.as_deref() {
        Some("overdue") => Some(Task::due_on.lt(today)),
        Some("today") => Some(Task::due_on.eq(today)),
        Some("week") => Some(Task::due_on.ge(today) & Task::due_on.le(today.checked_add(6.days())?)),
        _ => None,
    };
    let query = Task::query()
        .filter(Task::team_id.eq(team.id))
        .filter(status)
        .filter(assignee)
        .filter(filters.priority.as_deref().map(|p| Task::priority.eq(p)))
        .filter(due)
        .filter(
            filters
                .q
                .as_deref()
                .map(|q| Task::title.contains(q) | Task::description.contains(q)),
        );
    let query = if filters.status.as_deref() == Some("done") {
        query.order_by(Task::completed_at.desc())
    } else {
        query.order_by(Task::id.desc())
    };
    let page = query
        .paginate(paging::per_page(filters.per_page))
        .await?
        .appends(&filters);
    let names = team::display_names(
        page.items()
            .iter()
            .flat_map(|task| task.assignee_id.into_iter().chain(task.created_by)),
    )
    .await?;
    let rows: Vec<Value> = page
        .items()
        .iter()
        .map(|task| {
            json!({
                "id": task.id,
                "title": task.title,
                "description": task.description,
                "priority": task.priority,
                "assignee": task.assignee_id.and_then(|id| names.get(&id).cloned()),
                "mine": task.assignee_id == Some(user.id),
                "due_on": task.due_on.map(|day| day.to_string()),
                "overdue": task.completed_at.is_none() && task.due_on.is_some_and(|day| day < today),
                "due_today": task.completed_at.is_none() && task.due_on == Some(today),
                "done": task.completed_at.is_some(),
                "completed_at": task.completed_at,
                "can_delete": task.can_delete(user.id, &role),
            })
        })
        .collect();
    // Without filters the pager has counted them.
    let open = if filters.active() {
        task_service::open_count(&team).await?
    } else {
        page.total() as i64
    };
    let limit = applications::limit(&team, applications::spec(TASKS).expect("registered")).await?;
    let assignee_options = assignee_options(&filters, &team, &user).await?;
    Ok(view(
        "apps.tasks.index",
        data! {
            team,
            rows,
            pager => paging::pager(&page),
            active => filters.active(),
            per_page => paging::per_page(filters.per_page),
            filters,
            assignee_options,
            open,
            limit,
            can_write => team::can_contribute(&role),
            today => today.to_string(),
            tz,
        },
    )
    .into_response())
}

#[laravel::input]
#[validate(authenticated)]
pub struct TaskForm {
    #[validate(required, max_length(200))]
    title: String,
    #[validate(max_length(5000))]
    description: Option<String>,
    #[validate(max_length(10))]
    priority: Option<String>,
    #[validate(max_length(20))]
    assignee_id: Option<String>,
    #[validate(max_length(10))]
    due_on: Option<String>,
}

pub async fn store(
    Authenticated(user): Authenticated<User>,
    Params(team_id): Params<u64>,
    input: ValidRequest<TaskForm>,
) -> laravel::Result<Redirect> {
    let (team, role) = applications::workspace(&user, team_id, TASKS).await?;
    let (form, request) = input.into_parts();
    let session = request.session()?;
    let page = format!("/teams/{}/tasks", team.id);
    if !team::can_contribute(&role) {
        session.flash("flash.error", "team.forbidden");
        return Ok(Redirect::to(page));
    }
    let input = read(&team, form).await?;
    match task_service::create(&team, &user, input).await? {
        Ok(task) => {
            log(&request, &user, "task.created", &task).await;
            session.flash("flash.success", "apps.tasks.created");
        }
        Err(limit) => {
            let message = lang::get_with(&user.locale, "apps.tasks.limit_reached", &[("n", limit.0.to_string())]);
            session.flash("flash.error", message);
        }
    }
    Ok(Redirect::to(page))
}

pub async fn edit(
    Authenticated(user): Authenticated<User>,
    Params((team_id, task_id)): Params<(u64, u64)>,
) -> laravel::Result<Response> {
    let (team, role) = applications::workspace(&user, team_id, TASKS).await?;
    if !team::can_contribute(&role) {
        laravel::abort!(403);
    }
    let task = find(&team, task_id).await?;
    let assignee = match task.assignee_id {
        Some(id) => User::find(id).await?,
        None => None,
    };
    Ok(view(
        "apps.tasks.edit",
        data! {
            team,
            task => json!({
                "id": task.id,
                "title": task.title,
                "description": task.description.clone().unwrap_or_default(),
                "priority": task.priority,
                "assignee_id": task.assignee_id.map(|id| id.to_string()).unwrap_or_default(),
                "assignee": assignee.as_ref().map(|user| user.display_name().to_string()),
                "due_on": task.due_on.map(|day| day.to_string()).unwrap_or_default(),
            }),
        },
    )
    .into_response())
}

pub async fn update(
    Authenticated(user): Authenticated<User>,
    Params((team_id, task_id)): Params<(u64, u64)>,
    input: ValidRequest<TaskForm>,
) -> laravel::Result<Redirect> {
    let (team, role) = applications::workspace(&user, team_id, TASKS).await?;
    if !team::can_contribute(&role) {
        laravel::abort!(403);
    }
    let mut task = find(&team, task_id).await?;
    let (form, request) = input.into_parts();
    let input = read(&team, form).await?;
    task_service::save(&team, &mut task, &user, input).await?;
    request.session()?.flash("flash.success", "apps.tasks.saved");
    Ok(Redirect::to(format!("/teams/{}/tasks", team.id)))
}

pub async fn destroy(
    Authenticated(user): Authenticated<User>,
    Params((team_id, task_id)): Params<(u64, u64)>,
    request: Request,
) -> laravel::Result<Response> {
    let (team, role) = applications::workspace(&user, team_id, TASKS).await?;
    let task = find(&team, task_id).await?;
    let session = request.session()?;
    let page = format!("/teams/{}/tasks", team.id);
    if !task.can_delete(user.id, &role) {
        session.flash("flash.error", "team.forbidden");
        return Ok(crate::support::htmx::location(&request, &page));
    }
    task.clone().delete().await?;
    log(&request, &user, "task.deleted", &task).await;
    session.flash("flash.success", "apps.tasks.deleted");
    Ok(crate::support::htmx::location(&request, &page))
}

/// The task of the team, or 404 (another team's id included).
pub async fn find(team: &Team, task_id: u64) -> laravel::Result<Task> {
    match Task::first_where(Task::team_id.eq(team.id) & Task::id.eq(task_id)).await? {
        Some(task) => Ok(task),
        None => laravel::abort!(404),
    }
}

pub async fn log(request: &Request, user: &User, action: &str, task: &Task) {
    let entry = activity::Entry {
        action,
        subject_type: "task",
        subject_id: task.id,
        team_id: Some(task.team_id),
        properties: Some(json!({ "title": task.title })),
    };
    activity::log(request, user.id, entry).await;
}

/// The form as a task: the assignee must be in the team and the due day a
/// real date.
async fn read(team: &Team, form: TaskForm) -> laravel::Result<TaskInput> {
    let invalid = |field: &str, key: &str| -> laravel::Error {
        let mut errors = InvalidInput::new();
        errors.add(field, key.to_string());
        errors.into()
    };
    let priority = form
        .priority
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .unwrap_or("normal");
    let Some(priority) = PRIORITIES.into_iter().find(|p| *p == priority) else {
        return Err(invalid("priority", "apps.tasks.errors.priority"));
    };
    let assignee = match form.assignee_id.as_deref().map(str::trim).filter(|id| !id.is_empty()) {
        None => None,
        Some(id) => {
            let member = match id.parse::<u64>() {
                Ok(id) => task_service::assignable(team, id).await?,
                Err(_) => None,
            };
            let Some(member) = member else {
                return Err(invalid("assignee_id", "apps.tasks.errors.assignee"));
            };
            Some(member)
        }
    };
    let due_on = match form.due_on.as_deref().map(str::trim).filter(|day| !day.is_empty()) {
        None => None,
        Some(day) => match day.parse::<Date>() {
            Ok(day) => Some(day),
            Err(_) => return Err(invalid("due_on", "apps.tasks.errors.due_on")),
        },
    };
    let description = form
        .description
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty());
    Ok(TaskInput {
        title: form.title.trim().to_string(),
        description,
        priority,
        assignee,
        due_on,
    })
}

/// The assignee filter's options: anyone, me, unassigned, and the member
/// picked (the rest load as the member types).
async fn assignee_options(filters: &Filters, team: &Team, user: &User) -> laravel::Result<Vec<[String; 2]>> {
    let mut options = Vec::new();
    if let Some(id) = filters.assignee.as_deref().and_then(|a| a.parse::<u64>().ok())
        && id != user.id
        && team::role_in(team, id).await?.is_some()
        && let Some(member) = User::find(id).await?
    {
        options.push(super::member_options::option(&member));
    }
    Ok(options)
}
