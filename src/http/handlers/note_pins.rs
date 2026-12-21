//! `/teams/{team}/notes/{note}/pin`: keeps a note at the top of the list
//! for the whole team (`store`) or lets it go (`destroy`).

use laravel::auth::Authenticated;
use laravel::prelude::*;

use super::notes;
use crate::models::User;
use crate::services::applications::{self, NOTES};
use crate::services::{notes as note_service, team};

pub async fn store(
    Authenticated(user): Authenticated<User>,
    Params((team_id, note_id)): Params<(u64, u64)>,
    request: Request,
) -> laravel::Result<Response> {
    pin(user, team_id, note_id, request, true).await
}

pub async fn destroy(
    Authenticated(user): Authenticated<User>,
    Params((team_id, note_id)): Params<(u64, u64)>,
    request: Request,
) -> laravel::Result<Response> {
    pin(user, team_id, note_id, request, false).await
}

async fn pin(user: User, team_id: u64, note_id: u64, request: Request, pinned: bool) -> laravel::Result<Response> {
    let (team, role) = applications::workspace(&user, team_id, NOTES).await?;
    let mut note = notes::find(&team, note_id).await?;
    let session = request.session()?;
    let back = notes::url(&team, None);
    if !team::can_contribute(&role) {
        session.flash("flash.error", "team.forbidden");
        return Ok(crate::support::htmx::location(&request, &back));
    }
    note_service::pin(&mut note, pinned).await?;
    session.flash(
        "flash.success",
        if pinned {
            "apps.notes.pinned"
        } else {
            "apps.notes.unpinned"
        },
    );
    Ok(crate::support::htmx::location(&request, &back))
}
