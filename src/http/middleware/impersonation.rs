use laravel::http::{Next, middleware};
use laravel::prelude::*;

use serde_json::json;

use crate::services::activity;
use crate::services::admin_auth::IMPERSONATOR_KEY;

/// Refuses a route while an admin views the app as the member: their own
/// sign-in factors, API tokens and the account itself are theirs to
/// change. An empty `redirect` goes back to the request's own path.
#[middleware]
pub async fn not_impersonating(
    request: Request,
    next: Next,
    redirect: &'static str,
    message: &'static str,
) -> laravel::Result<Response> {
    let session = request.session()?;
    if session.has(IMPERSONATOR_KEY) {
        session.flash("flash.error", message);
        let to = if redirect.is_empty() {
            request.path().to_string()
        } else {
            redirect.to_string()
        };
        return Ok(Redirect::to(to).into_response());
    }
    Ok(next.run(request).await)
}

/// Every write made while an admin views the app as a member is audited
/// under the admin's name, with its method and path.
#[middleware]
pub async fn impersonation_audit(request: Request, next: Next) -> laravel::Result<Response> {
    let admin_id = request
        .session()
        .ok()
        .and_then(|session| session.get::<u64>(IMPERSONATOR_KEY));
    if let Some(admin_id) = admin_id {
        let settings = Box::pin(crate::services::settings::Settings::load()).await?;
        let admin = Box::pin(crate::models::Admin::find(admin_id)).await?;
        if !admin.is_some_and(|admin| {
            admin.is_platform_operator()
                && admin.suspended_at.is_none()
                && (!settings.admin_mfa_required() || admin.totp_confirmed_at.is_some())
        }) {
            request.session()?.invalidate()?;
            return Ok(Redirect::to("/admin/login").into_response());
        }
    }
    let method = request.method().as_str().to_string();
    let path = request.path().to_string();
    if let Some(admin_id) = admin_id
        && method != "GET"
        && method != "HEAD"
        && path != "/impersonation/exit"
    {
        let entry = activity::Entry::panel("impersonation.write").with(json!({ "method": method, "path": path }));
        activity::log_admin(&request, admin_id, entry).await;
    }
    Ok(next.run(request).await)
}
