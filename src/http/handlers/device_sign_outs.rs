//! `POST /settings/devices/sign-out-others`: every device but this one.

use laravel::auth::Authenticated;
use laravel::prelude::*;
use serde_json::json;

use crate::models::User;
use crate::services::{activity, devices};

pub async fn store(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Redirect> {
    let count = devices::revoke_others(&user, devices::current(&request)).await?;
    let entry = activity::Entry::user("device.revoked_others", user.id).with(json!({ "count": count }));
    activity::log(&request, user.id, entry).await;
    request.session()?.flash("flash.success", "devices.revoked_others");
    Ok(Redirect::to("/settings/devices"))
}
