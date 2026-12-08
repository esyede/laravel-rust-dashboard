//! `POST /admin/users/{user}/devices/sign-out`: signs a member out of every
//! device (a suspected account takeover).

use laravel::auth::Authenticated;
use laravel::prelude::*;
use serde_json::json;

use crate::models::{Admin, User};
use crate::services::{activity, devices};
use crate::support::htmx;

pub async fn store(
    Authenticated(admin): Authenticated<Admin>,
    Params(user_id): Params<u64>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user) = User::find(user_id).await? else {
        laravel::abort!(404);
    };
    let count = devices::revoke_others(&user, None).await?;
    let entry = activity::Entry::on_user("device.revoked_by_admin", user.id).with(json!({ "count": count }));
    activity::log_admin(&request, admin.id, entry).await;
    request.session()?.flash("flash.success", "admin.users.devices_revoked");
    Ok(htmx::location(&request, &format!("/admin/users/{}", user.id)))
}
