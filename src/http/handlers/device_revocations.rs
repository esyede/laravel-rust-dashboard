//! `/devices/revoke/{token}`: the "this wasn't me" link of the new-device
//! email. It works signed out, since the owner may be locked out; GET only
//! asks, because mail scanners open links.

use laravel::prelude::*;
use serde_json::json;

use crate::services::settings::Settings;
use crate::services::{activity, devices};
use crate::support::timezones;

pub async fn show(Params(token): Params<String>) -> laravel::Result<Response> {
    let row = devices::find_by_token(&token).await?;
    let zone = Settings::load().await?.string("app.display_timezone");
    let signed_in = row
        .as_ref()
        .and_then(|row| row.created_at.in_tz(&timezones::display_zone("", &zone)).ok())
        .map(|at| at.strftime("%Y-%m-%d %H:%M").to_string());
    Ok(view(
        "auth.device_revoke",
        data! {
            token,
            missing => row.is_none(),
            device => row.as_ref().map(devices::name),
            ip => row.as_ref().map(|row| row.ip.clone()),
            signed_in,
        },
    )
    .with_header("Cache-Control", "no-store")
    .into_response())
}

pub async fn store(Params(token): Params<String>, request: Request) -> laravel::Result<Redirect> {
    let session = request.session()?;
    let Some(row) = devices::find_by_token(&token).await? else {
        session.flash("flash.error", "devices.email_revoke_missing");
        return Ok(Redirect::to("/login"));
    };
    devices::revoke_one_by_token(&row).await?;
    let entry = activity::Entry::user("device.revoked_by_email", row.user_id)
        .with(json!({ "device": devices::name(&row), "ip": row.ip }));
    activity::log(&request, row.user_id, entry).await;
    session.flash("flash.success", "devices.email_revoked");
    Ok(Redirect::to("/login"))
}
