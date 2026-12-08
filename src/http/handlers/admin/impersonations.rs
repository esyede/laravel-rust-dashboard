//! `POST /admin/users/{user}/impersonate`: view the app as a member (PRD §4.3, D9, I10, M7-3).

use laravel::auth::{Auth, Authenticated};
use laravel::prelude::*;

use crate::models::{Admin, User};
use crate::services::activity;
use crate::services::admin_auth::{IMPERSONATOR_KEY, SESSION_KEY};

/// Moves the session onto the member: `admin_id` gives way to
/// `impersonator_admin_id`, so the panel is closed until the exit.
pub async fn store(
    Authenticated(admin): Authenticated<Admin>,
    members: Auth<User>,
    Params(user_id): Params<u64>,
    request: Request,
) -> laravel::Result<Redirect> {
    let session = request.session()?;
    let Some(user) = User::find(user_id).await? else {
        laravel::abort!(404);
    };
    if user.suspended_at.is_some() {
        session.flash("flash.error", "admin.users.impersonate_suspended");
        return Ok(Redirect::to(format!("/admin/users/{user_id}")));
    }
    session.forget(SESSION_KEY);
    members.login(&user).await?;
    session.put(IMPERSONATOR_KEY, admin.id);
    activity::log_admin(
        &request,
        admin.id,
        activity::Entry::on_user("impersonation.start", user.id),
    )
    .await;
    Ok(Redirect::to("/dashboard"))
}
