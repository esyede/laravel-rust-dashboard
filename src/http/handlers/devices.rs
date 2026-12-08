//! `/settings/devices`: the member's signed-in devices (PRD I21).

use laravel::auth::Authenticated;
use laravel::prelude::*;
use serde_json::json;

use crate::models::User;
use crate::services::{activity, devices};

/// Lists the devices, this one first.
pub async fn index(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    let current = devices::current(&request);
    let mut rows = devices::active(&user).await?;
    if let Some(index) = rows.iter().position(|row| Some(row.id) == current) {
        let this = rows.remove(index);
        rows.insert(0, this);
    }
    let rows: Vec<_> = rows
        .into_iter()
        .map(|row| {
            json!({
                "id": row.id, "name": devices::name(&row), "browser": row.browser, "os": row.os,
                "ip": row.ip, "created_at": row.created_at, "last_seen_at": row.last_seen_at,
                "current": Some(row.id) == current,
            })
        })
        .collect();
    Ok(view("settings.devices", data! { rows }).into_response())
}

/// Signs one other device out; this one signs out via Log out.
pub async fn destroy(
    Authenticated(user): Authenticated<User>,
    Params(id): Params<u64>,
    request: Request,
) -> laravel::Result<Redirect> {
    let session = request.session()?;
    if devices::current(&request) == Some(id) {
        session.flash("flash.error", "devices.cannot_revoke_current");
        return Ok(Redirect::to("/settings/devices"));
    }
    let Some(row) = devices::revoke_one(&user, id).await? else {
        laravel::abort!(404);
    };
    let entry = activity::Entry::user("device.revoked", user.id).with(json!({ "device": devices::name(&row) }));
    activity::log(&request, user.id, entry).await;
    session.flash("flash.success", "devices.revoked");
    Ok(Redirect::to("/settings/devices"))
}
