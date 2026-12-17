use laravel::auth::Auth;
use laravel::http::{Next, middleware};
use laravel::prelude::*;

use crate::models::User;
use crate::services::admin_auth::IMPERSONATOR_KEY;
use crate::services::devices;
use crate::services::settings::Settings;

/// Ends a member session whose device was signed out (from the devices
/// page, the new-device email or the panel). An impersonation is the
/// admin's session, not one of the member's devices. Run after Authenticate.
#[middleware]
pub async fn check_device(auth: Auth<User>, request: Request, next: Next) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        return Ok(next.run(request).await);
    };
    let session = request.session()?;
    if session.has(IMPERSONATOR_KEY)
        || !Settings::load().await?.feature("devices")
        || Box::pin(devices::check(&request, &user)).await?
    {
        return Ok(next.run(request).await);
    }
    auth.logout().await?;
    session.invalidate()?;
    session.flash("flash.error", "devices.signed_out");
    Ok(Redirect::to("/login").into_response())
}
