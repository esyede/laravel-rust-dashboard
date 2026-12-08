//! `POST /admin/users/{user}/suspend|unsuspend` (PRD M7-2, I9).

use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::models::{Admin, User};
use crate::services::{activity, admin_users};

pub async fn store(
    Authenticated(admin): Authenticated<Admin>,
    session: Session,
    Params(user_id): Params<u64>,
    request: Request,
) -> laravel::Result<Redirect> {
    let Some(mut user) = User::find(user_id).await? else {
        laravel::abort!(404);
    };
    admin_users::suspend(&mut user).await?;
    activity::log_admin(
        &request,
        admin.id,
        activity::Entry::on_user("admin.user_suspended", user.id),
    )
    .await;
    session.flash("flash.success", "admin.users.suspended");
    Ok(Redirect::to(format!("/admin/users/{user_id}")))
}

pub async fn destroy(
    Authenticated(admin): Authenticated<Admin>,
    session: Session,
    Params(user_id): Params<u64>,
    request: Request,
) -> laravel::Result<Redirect> {
    let Some(mut user) = User::find(user_id).await? else {
        laravel::abort!(404);
    };
    admin_users::unsuspend(&mut user).await?;
    activity::log_admin(
        &request,
        admin.id,
        activity::Entry::on_user("admin.user_unsuspended", user.id),
    )
    .await;
    session.flash("flash.success", "admin.users.unsuspended");
    Ok(Redirect::to(format!("/admin/users/{user_id}")))
}
