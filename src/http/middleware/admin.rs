//! The admin panel's own guard: the admin lives under the session key
//! `admin_id`, beside (never instead of) a signed-in member.

use laravel::auth::{Auth, RequestGuard};
use laravel::container::singleton;
use laravel::http::{Next, middleware};
use laravel::prelude::*;

use crate::models::{Admin, User};
use crate::services::admin_auth::SESSION_KEY;

/// The admin `authenticate_admin` found, so the guard need not look again.
#[derive(Clone)]
struct FoundAdmin(Admin);

/// The signed-in, unsuspended admin of this request, if any.
pub async fn current_admin(request: &Request) -> Option<Admin> {
    if let Some(FoundAdmin(admin)) = request.extension::<FoundAdmin>() {
        return Some(admin.clone());
    }
    // A test's `acting_as(&admin)` presets the user without a session.
    if let Ok(Some(admin)) = request.user::<Admin>().await {
        return Some(admin);
    }
    let session = request.session().ok()?;
    let id = session.get::<u64>(SESSION_KEY)?;
    match Admin::find(id).await.ok().flatten() {
        Some(admin) if admin.suspended_at.is_none() => Some(admin),
        Some(_) => {
            // Suspended since signing in: end the session and say why.
            let _ = session.invalidate();
            session.flash("flash.error", "admin.suspended");
            None
        }
        None => {
            session.forget(SESSION_KEY);
            None
        }
    }
}

/// Resolves `Authenticated<Admin>` on panel routes.
#[singleton]
pub struct AdminSession;

impl RequestGuard for AdminSession {
    type User = Admin;

    async fn user(&self, request: &Request) -> laravel::Result<Option<Admin>> {
        Ok(current_admin(request).await)
    }
}

/// Guests of the panel go to the admin login (JSON gets 401). Pair it with
/// `Authenticate::via::<AdminSession>()` so `Authenticated<Admin>` resolves.
#[middleware]
pub async fn require_admin(mut request: Request, next: Next) -> Response {
    let Some(admin) = current_admin(&request).await else {
        if request.expects_json() {
            return laravel::abort(401).into_response();
        }
        return Redirect::to("/admin/login").into_response();
    };
    request.extensions_mut().insert(FoundAdmin(admin));
    next.run(request).await
}

/// Both login pages are for guests only: a signed-in member goes to the
/// member dashboard, a signed-in admin to the panel, whichever page it is.
#[middleware]
pub async fn redirect_if_signed_in(members: Auth<User>, request: Request, next: Next) -> laravel::Result<Response> {
    if members.user().await?.is_some() {
        return Ok(Redirect::to("/dashboard").into_response());
    }
    if current_admin(&request).await.is_some() {
        return Ok(Redirect::to("/admin/dashboard").into_response());
    }
    Ok(next.run(request).await)
}

/// Paths an admin without 2FA can still reach while it is mandatory.
const SETUP_PATHS: &[&str] = &["/admin/settings/two-factor", "/admin/logout"];

/// Keeps admins without 2FA on its setup page while
/// `security.require_admin_2fa` is on. Run after `require_admin`.
#[middleware]
pub async fn require_admin_two_factor(request: Request, next: Next) -> laravel::Result<Response> {
    let path = request.path();
    if SETUP_PATHS.iter().any(|prefix| path.starts_with(prefix)) {
        return Ok(next.run(request).await);
    }
    let Some(admin) = current_admin(&request).await else {
        return Ok(next.run(request).await);
    };
    let settings = crate::services::settings::Settings::load().await?;
    if admin.totp_confirmed_at.is_some()
        || !settings.bool("security.two_factor_enabled")
        || !settings.bool("security.require_admin_2fa")
    {
        return Ok(next.run(request).await);
    }
    request.session()?.flash("flash.error", "admin.two_factor.required");
    Ok(Redirect::to("/admin/settings/two-factor").into_response())
}
