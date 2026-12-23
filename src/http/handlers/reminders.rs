//! `/teams/{team}/reminders`: the Reminders app. Members see the team's
//! reminders; everyone but viewers schedules their own; only the team's
//! managers schedule one for the whole team. The author and the managers
//! change or delete a reminder.

use laravel::auth::Authenticated;
use laravel::prelude::*;
use laravel::validation::{InvalidInput, ValidRequest};
use serde::Serialize;
use serde_json::{Value, json};

use crate::models::{Reminder, Team, User};
use crate::services::applications::{self, REMINDERS};
use crate::services::reminders::{self as reminder_service, AUDIENCE_ME, AUDIENCES, FREQUENCIES, ONCE, ReminderInput};
use crate::services::team::{self, Permissions};
use crate::services::{activity, content};
use crate::support::{lang, paging};

#[laravel::query]
#[derive(Serialize)]
pub struct Filters {
    status: Option<String>,
    per_page: Option<u64>,
}

pub async fn index(
    Authenticated(user): Authenticated<User>,
    Params(team_id): Params<u64>,
    Query(mut filters): Query<Filters>,
) -> laravel::Result<Response> {
    let (team, role) = applications::workspace(&user, team_id, REMINDERS).await?;
    filters.status = filters.status.filter(|status| status == "stopped");
    let stopped = filters.status.is_some();
    let query = Reminder::query().filter(Reminder::team_id.eq(team.id));
    let query = if stopped {
        query
            .filter(Reminder::next_run_at.is_null())
            .order_by(Reminder::updated_at.desc())
    } else {
        query
            .filter(Reminder::next_run_at.is_not_null())
            .order_by(Reminder::next_run_at)
    };
    let page = query
        .order_by(Reminder::id.desc())
        .paginate(paging::per_page(filters.per_page))
        .await?
        .appends(&filters);
    let names = team::display_names(page.items().iter().flat_map(|reminder| reminder.user_id)).await?;
    let rows: Vec<Value> = page
        .items()
        .iter()
        .map(|reminder| {
            json!({
                "id": reminder.id,
                "title": reminder.title,
                "note": reminder.note,
                "audience": reminder.audience,
                "frequency": reminder.frequency,
                "timezone": reminder.timezone,
                "next_run_at": reminder.next_run_at,
                "last_sent_at": reminder.last_sent_at,
                "author": reminder.user_id.and_then(|id| names.get(&id).cloned()),
                "can_manage": reminder.can_manage(user.id, &role),
            })
        })
        .collect();
    let active = reminder_service::active_count(&team).await?;
    let limit = applications::limit(&team, applications::spec(REMINDERS).expect("registered")).await?;
    let tz = super::notes::zone(&user).await?;
    let min = laravel::now().in_tz(&tz)?.date().to_string();
    Ok(view(
        "apps.reminders.index",
        data! {
            team,
            rows,
            pager => paging::pager(&page),
            status => filters.status.clone().unwrap_or_default(),
            per_page => paging::per_page(filters.per_page),
            active,
            limit,
            can_write => team::can_contribute(&role),
            can_address_team => Permissions::of(&role).manage_settings,
            tz,
            min,
        },
    )
    .into_response())
}

#[laravel::input]
#[validate(authenticated)]
pub struct ReminderForm {
    #[validate(required, max_length(200))]
    title: String,
    #[validate(max_length(1000))]
    note: Option<String>,
    #[validate(max_length(10))]
    audience: Option<String>,
    #[validate(max_length(10))]
    frequency: Option<String>,
    #[validate(required, max_length(20))]
    starts_at: String,
}

pub async fn store(
    Authenticated(user): Authenticated<User>,
    Params(team_id): Params<u64>,
    input: ValidRequest<ReminderForm>,
) -> laravel::Result<Redirect> {
    let (team, role) = applications::workspace(&user, team_id, REMINDERS).await?;
    let (form, request) = input.into_parts();
    let session = request.session()?;
    let page = format!("/teams/{}/reminders", team.id);
    if !team::can_contribute(&role) {
        session.flash("flash.error", "team.forbidden");
        return Ok(Redirect::to(page));
    }
    let input = read(&user, &role, form, None).await?;
    match reminder_service::create(&team, &user, input).await? {
        Ok(reminder) => {
            log(&request, &user, "reminder.created", &reminder).await;
            session.flash("flash.success", "apps.reminders.created");
        }
        Err(limit) => {
            let message = lang::get_with(
                &user.locale,
                "apps.reminders.limit_reached",
                &[("n", limit.0.to_string())],
            );
            session.flash("flash.error", message);
        }
    }
    Ok(Redirect::to(page))
}

pub async fn edit(
    Authenticated(user): Authenticated<User>,
    Params((team_id, reminder_id)): Params<(u64, u64)>,
) -> laravel::Result<Response> {
    let (team, role) = applications::workspace(&user, team_id, REMINDERS).await?;
    let reminder = find(&team, reminder_id).await?;
    if !reminder.can_manage(user.id, &role) {
        laravel::abort!(403);
    }
    let tz = super::notes::zone(&user).await?;
    let min = laravel::now().in_tz(&tz)?.date().to_string();
    Ok(view(
        "apps.reminders.edit",
        data! {
            team,
            reminder => json!({
                "id": reminder.id,
                "title": reminder.title,
                "note": reminder.note.clone().unwrap_or_default(),
                "audience": reminder.audience,
                "frequency": reminder.frequency,
                "starts_at": content::format_time(Some(reminder.starts_at), &tz),
                "stopped": reminder.next_run_at.is_none(),
            }),
            can_address_team => Permissions::of(&role).manage_settings,
            tz,
            min,
        },
    )
    .into_response())
}

pub async fn update(
    Authenticated(user): Authenticated<User>,
    Params((team_id, reminder_id)): Params<(u64, u64)>,
    input: ValidRequest<ReminderForm>,
) -> laravel::Result<Redirect> {
    let (team, role) = applications::workspace(&user, team_id, REMINDERS).await?;
    let mut reminder = find(&team, reminder_id).await?;
    if !reminder.can_manage(user.id, &role) {
        laravel::abort!(403);
    }
    let (form, request) = input.into_parts();
    let session = request.session()?;
    let input = read(&user, &role, form, Some(&reminder)).await?;
    match reminder_service::save(&team, &mut reminder, input).await? {
        Ok(()) => session.flash("flash.success", "apps.reminders.saved"),
        Err(limit) => {
            let message = lang::get_with(
                &user.locale,
                "apps.reminders.limit_reached",
                &[("n", limit.0.to_string())],
            );
            session.flash("flash.error", message);
        }
    }
    Ok(Redirect::to(format!("/teams/{}/reminders", team.id)))
}

pub async fn destroy(
    Authenticated(user): Authenticated<User>,
    Params((team_id, reminder_id)): Params<(u64, u64)>,
    request: Request,
) -> laravel::Result<Response> {
    let (team, role) = applications::workspace(&user, team_id, REMINDERS).await?;
    let reminder = find(&team, reminder_id).await?;
    let session = request.session()?;
    let page = format!("/teams/{}/reminders", team.id);
    if !reminder.can_manage(user.id, &role) {
        session.flash("flash.error", "team.forbidden");
        return Ok(crate::support::htmx::location(&request, &page));
    }
    reminder.clone().delete().await?;
    log(&request, &user, "reminder.deleted", &reminder).await;
    session.flash("flash.success", "apps.reminders.deleted");
    Ok(crate::support::htmx::location(&request, &page))
}

async fn find(team: &Team, reminder_id: u64) -> laravel::Result<Reminder> {
    match Reminder::first_where(Reminder::team_id.eq(team.id) & Reminder::id.eq(reminder_id)).await? {
        Some(reminder) => Ok(reminder),
        None => laravel::abort!(404),
    }
}

async fn log(request: &Request, user: &User, action: &str, reminder: &Reminder) {
    let entry = activity::Entry {
        action,
        subject_type: "reminder",
        subject_id: reminder.id,
        team_id: Some(reminder.team_id),
        properties: Some(json!({ "title": reminder.title, "audience": reminder.audience })),
    };
    activity::log(request, user.id, entry).await;
}

/// The form as a schedule, read in the member's timezone. A one-off time
/// must be ahead; a repeat may start in the past (it goes on from now).
/// Only managers address the whole team; an author who lost that right
/// keeps a team reminder they already had.
async fn read(
    user: &User,
    role: &str,
    form: ReminderForm,
    existing: Option<&Reminder>,
) -> laravel::Result<ReminderInput> {
    let invalid = |field: &str, key: &str| -> laravel::Error {
        let mut errors = InvalidInput::new();
        errors.add(field, key.to_string());
        errors.into()
    };
    let audience = form.audience.as_deref().unwrap_or(AUDIENCE_ME);
    let Some(audience) = AUDIENCES.into_iter().find(|a| *a == audience) else {
        return Err(invalid("audience", "apps.reminders.errors.audience"));
    };
    let kept = existing.is_some_and(|reminder| reminder.audience == audience);
    if audience != AUDIENCE_ME && !Permissions::of(role).manage_settings && !kept {
        return Err(invalid("audience", "apps.reminders.errors.audience_team"));
    }
    let frequency = form.frequency.as_deref().unwrap_or(ONCE);
    let Some(frequency) = FREQUENCIES.into_iter().find(|f| *f == frequency) else {
        return Err(invalid("frequency", "apps.reminders.errors.frequency"));
    };
    let timezone = super::notes::zone(user).await?;
    let Some(starts_at) = content::parse_time(&form.starts_at, &timezone) else {
        return Err(invalid("starts_at", "apps.reminders.errors.starts_at"));
    };
    if frequency == ONCE && starts_at <= laravel::now().timestamp() {
        return Err(invalid("starts_at", "apps.reminders.errors.past"));
    }
    let note = form
        .note
        .map(|note| note.trim().to_string())
        .filter(|note| !note.is_empty());
    Ok(ReminderInput {
        title: form.title.trim().to_string(),
        note,
        audience,
        frequency,
        timezone,
        starts_at,
    })
}
