//! `POST /impersonation/exit`: back to the panel as the admin (PRD M7-3).

use laravel::auth::Auth;
use laravel::prelude::*;

use crate::models::User;
use crate::services::activity;
use crate::services::admin_auth::{IMPERSONATOR_KEY, SESSION_KEY};

pub async fn destroy(members: Auth<User>, request: Request) -> laravel::Result<Redirect> {
    let session = request.session()?;
    let Some(admin_id) = session.get::<u64>(IMPERSONATOR_KEY) else {
        return Ok(Redirect::to("/dashboard"));
    };
    if let Some(user_id) = members.id().await? {
        activity::log_admin(
            &request,
            admin_id,
            activity::Entry::on_user("impersonation.stop", user_id),
        )
        .await;
    }
    members.logout().await?;
    session.put(SESSION_KEY, admin_id);
    Ok(Redirect::to("/admin/dashboard"))
}
