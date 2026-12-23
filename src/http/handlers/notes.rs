//! `/teams/{team}/notes`: the Notes app. Members read the team's notes;
//! everyone but viewers writes and edits them; the author and the team's
//! managers delete one.

use std::collections::{BTreeMap, HashMap};

use laravel::auth::Authenticated;
use laravel::prelude::*;
use laravel::validation::ValidRequest;
use serde::Serialize;
use serde_json::{Value, json};

use crate::models::{Note, Team, User};
use crate::services::applications::{self, NOTES};
use crate::services::settings::Settings;
use crate::services::{activity, content, notes, team};
use crate::support::{lang, paging};

const MAX_TITLE: usize = 200;

#[laravel::query]
#[derive(Serialize)]
pub struct Filters {
    q: Option<String>,
    per_page: Option<u64>,
}

pub async fn index(
    Authenticated(user): Authenticated<User>,
    Params(team_id): Params<u64>,
    Query(mut filters): Query<Filters>,
) -> laravel::Result<Response> {
    let (team, role) = applications::workspace(&user, team_id, NOTES).await?;
    filters.q = filters
        .q
        .map(|q| q.trim().chars().take(100).collect::<String>())
        .filter(|q| !q.is_empty());
    let search = filters
        .q
        .as_deref()
        .map(|q| Note::title.contains(q) | Note::body.contains(q));
    // Pinned notes head the first page of the plain list; a search lists
    // every match together.
    let pinned = match search {
        Some(_) => Vec::new(),
        None => {
            Note::query()
                .filter(Note::team_id.eq(team.id) & Note::pinned_at.is_not_null())
                .order_by(Note::pinned_at.desc())
                .limit(50)
                .get()
                .await?
        }
    };
    let pinned_filter = filters.q.is_none().then(|| Note::pinned_at.is_null());
    let page = Note::query()
        .filter(Note::team_id.eq(team.id))
        .filter(search)
        .filter(pinned_filter)
        .order_by(Note::updated_at.desc())
        .order_by(Note::id.desc())
        .paginate(paging::per_page(filters.per_page))
        .await?
        .appends(&filters);
    let names = team::display_names(
        pinned
            .iter()
            .chain(page.items())
            .flat_map(|note| note.updated_by.or(note.user_id)),
    )
    .await?;
    let cards = |notes: &[Note]| -> Vec<Value> { notes.iter().map(|note| card(note, &names)).collect() };
    let total = notes::count(&team).await?;
    let limit = applications::limit(&team, applications::spec(NOTES).expect("registered")).await?;
    Ok(view(
        "apps.notes.index",
        data! {
            team,
            pinned => cards(&pinned),
            notes => cards(page.items()),
            pager => paging::pager(&page),
            filters,
            per_page => paging::per_page(filters.per_page),
            total,
            limit,
            can_write => team::can_contribute(&role),
            tz => zone(&user).await?,
        },
    )
    .into_response())
}

pub async fn create(
    Authenticated(user): Authenticated<User>,
    Params(team_id): Params<u64>,
) -> laravel::Result<Response> {
    let (team, role) = applications::workspace(&user, team_id, NOTES).await?;
    if !team::can_contribute(&role) {
        laravel::abort!(403);
    }
    Ok(form(&team, None, "", "", &Errors::new(), 200))
}

#[laravel::input]
#[validate(authenticated)]
pub struct NoteForm {
    title: Option<String>,
    body: Option<String>,
}

type Errors = BTreeMap<&'static str, &'static str>;

impl NoteForm {
    fn title(&self) -> &str {
        self.title.as_deref().map(str::trim).unwrap_or_default()
    }

    fn body(&self) -> &str {
        self.body.as_deref().unwrap_or_default()
    }

    fn errors(&self) -> Errors {
        let mut errors = Errors::new();
        if self.title().is_empty() {
            errors.insert("title", "apps.notes.errors.title_required");
        } else if self.title().chars().count() > MAX_TITLE {
            errors.insert("title", "apps.notes.errors.title_long");
        }
        if self.body().len() > notes::MAX_BODY {
            errors.insert("body", "apps.notes.errors.body_long");
        }
        errors
    }
}

pub async fn store(
    Authenticated(user): Authenticated<User>,
    Params(team_id): Params<u64>,
    input: ValidRequest<NoteForm>,
) -> laravel::Result<Response> {
    let (team, role) = applications::workspace(&user, team_id, NOTES).await?;
    if !team::can_contribute(&role) {
        laravel::abort!(403);
    }
    let (input, request) = input.into_parts();
    let errors = input.errors();
    if !errors.is_empty() {
        return Ok(form(&team, None, input.title(), input.body(), &errors, 422));
    }
    let session = request.session()?;
    match notes::create(&team, &user, input.title(), input.body()).await? {
        Ok(note) => {
            log(&request, &user, "note.created", &note).await;
            session.flash("flash.success", "apps.notes.created");
            Ok(Redirect::to(url(&team, Some(&note))).into_response())
        }
        Err(limit) => {
            let message = lang::get_with(&user.locale, "apps.notes.limit_reached", &[("n", limit.0.to_string())]);
            session.flash("flash.error", message);
            Ok(Redirect::to(url(&team, None)).into_response())
        }
    }
}

pub async fn show(
    Authenticated(user): Authenticated<User>,
    Params((team_id, note_id)): Params<(u64, u64)>,
) -> laravel::Result<Response> {
    let (team, role) = applications::workspace(&user, team_id, NOTES).await?;
    let note = find(&team, note_id).await?;
    let names = team::display_names(note.user_id.into_iter().chain(note.updated_by)).await?;
    Ok(view(
        "apps.notes.show",
        data! {
            team,
            note => json!({
                "id": note.id,
                "title": note.title,
                "body": content::sanitize_html(&note.body),
                "pinned": note.pinned_at.is_some(),
                "author": note.user_id.and_then(|id| names.get(&id).cloned()),
                "editor": note.updated_by.and_then(|id| names.get(&id).cloned()),
                "created_at": note.created_at,
                "updated_at": note.updated_at,
            }),
            can_write => team::can_contribute(&role),
            can_delete => note.can_delete(user.id, &role),
            tz => zone(&user).await?,
        },
    )
    .into_response())
}

pub async fn edit(
    Authenticated(user): Authenticated<User>,
    Params((team_id, note_id)): Params<(u64, u64)>,
) -> laravel::Result<Response> {
    let (team, role) = applications::workspace(&user, team_id, NOTES).await?;
    if !team::can_contribute(&role) {
        laravel::abort!(403);
    }
    let note = find(&team, note_id).await?;
    let body = content::sanitize_html(&note.body);
    Ok(form(&team, Some(&note), &note.title, &body, &Errors::new(), 200))
}

pub async fn update(
    Authenticated(user): Authenticated<User>,
    Params((team_id, note_id)): Params<(u64, u64)>,
    input: ValidRequest<NoteForm>,
) -> laravel::Result<Response> {
    let (team, role) = applications::workspace(&user, team_id, NOTES).await?;
    if !team::can_contribute(&role) {
        laravel::abort!(403);
    }
    let mut note = find(&team, note_id).await?;
    let (input, request) = input.into_parts();
    let errors = input.errors();
    if !errors.is_empty() {
        return Ok(form(&team, Some(&note), input.title(), input.body(), &errors, 422));
    }
    notes::save(&mut note, &user, input.title(), input.body()).await?;
    request.session()?.flash("flash.success", "apps.notes.saved");
    Ok(Redirect::to(url(&team, Some(&note))).into_response())
}

pub async fn destroy(
    Authenticated(user): Authenticated<User>,
    Params((team_id, note_id)): Params<(u64, u64)>,
    request: Request,
) -> laravel::Result<Response> {
    let (team, role) = applications::workspace(&user, team_id, NOTES).await?;
    let note = find(&team, note_id).await?;
    let session = request.session()?;
    if !note.can_delete(user.id, &role) {
        session.flash("flash.error", "team.forbidden");
        return Ok(crate::support::htmx::location(&request, &url(&team, Some(&note))));
    }
    note.clone().delete().await?;
    log(&request, &user, "note.deleted", &note).await;
    session.flash("flash.success", "apps.notes.deleted");
    Ok(crate::support::htmx::location(&request, &url(&team, None)))
}

/// The note of the team, or 404 (another team's id included).
pub async fn find(team: &Team, note_id: u64) -> laravel::Result<Note> {
    match Note::first_where(Note::team_id.eq(team.id) & Note::id.eq(note_id)).await? {
        Some(note) => Ok(note),
        None => laravel::abort!(404),
    }
}

pub fn url(team: &Team, note: Option<&Note>) -> String {
    match note {
        Some(note) => format!("/teams/{}/notes/{}", team.id, note.id),
        None => format!("/teams/{}/notes", team.id),
    }
}

/// The editor page, empty or refilled after a refusal. `body` must
/// already be sanitized or come from the member's own post (the editor
/// shows it as HTML, so it is sanitized here again).
fn form(team: &Team, note: Option<&Note>, title: &str, body: &str, errors: &Errors, status: u16) -> Response {
    let form = json!({
        "id": note.map(|note| note.id),
        "title": title,
        "body": content::sanitize_html(body),
    });
    let mut response = view("apps.notes.form", data! { team, form, errors }).into_response();
    *response.status_mut() = laravel::http::StatusCode::from_u16(status).unwrap_or_default();
    response
}

fn card(note: &Note, names: &HashMap<u64, String>) -> Value {
    let text = content::plain_text(&note.body, "html");
    json!({
        "id": note.id,
        "title": note.title,
        "excerpt": content::excerpt_of(&text, 180),
        "pinned": note.pinned_at.is_some(),
        "by": note.updated_by.or(note.user_id).and_then(|id| names.get(&id).cloned()),
        "updated_at": note.updated_at,
    })
}

pub async fn zone(user: &User) -> laravel::Result<String> {
    Ok(Settings::load().await?.member_zone(&user.timezone))
}

async fn log(request: &Request, user: &User, action: &str, note: &Note) {
    let entry = activity::Entry {
        action,
        subject_type: "note",
        subject_id: note.id,
        team_id: Some(note.team_id),
        properties: Some(json!({ "title": note.title })),
    };
    activity::log(request, user.id, entry).await;
}
