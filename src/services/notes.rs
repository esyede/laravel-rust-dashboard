//! The Notes app: rich-text notes shared by a team.

use laravel::model::{create, update};

use crate::models::{Note, Team, User};
use crate::services::applications::{self, LimitReached, NOTES};
use crate::services::content;

/// The longest body kept, in bytes of sanitized HTML.
pub const MAX_BODY: usize = 100_000;

pub async fn count(team: &Team) -> laravel::Result<i64> {
    Ok(Note::query().filter(Note::team_id.eq(team.id)).count().await? as i64)
}

pub async fn create(
    team: &Team,
    author: &User,
    title: &str,
    body: &str,
) -> laravel::Result<Result<Note, LimitReached>> {
    let app = applications::spec(NOTES).expect("notes is registered");
    let limit = applications::limit(team, app).await?;
    let body = content::sanitize_html(body);
    let note = laravel::db::transaction(async |_| {
        applications::lock_team(team.id).await?;
        if count(team).await? >= limit {
            return Ok(None);
        }
        Ok(Some(
            create!(Note {
                team_id: team.id,
                user_id: author.id,
                title: title.trim(),
                body: &body,
                updated_by: author.id
            })
            .await?,
        ))
    })
    .await?;
    Ok(note.ok_or(LimitReached(limit)))
}

pub async fn save(note: &mut Note, editor: &User, title: &str, body: &str) -> laravel::Result<()> {
    let body = content::sanitize_html(body);
    update!(note {
        title: title.trim(),
        body: &body,
        updated_by: editor.id
    })
    .await?;
    // Deleted meanwhile: 404, not "saved".
    Note::find_or_fail(note.id).await?;
    Ok(())
}

pub async fn pin(note: &mut Note, pinned: bool) -> laravel::Result<()> {
    if note.pinned_at.is_some() == pinned {
        return Ok(());
    }
    let pinned_at = pinned.then(laravel::now);
    update!(note {
        pinned_at: pinned_at.map(|at| at.timestamp())
    })
    .await
}
