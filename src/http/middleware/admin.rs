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
    find_admin(request).await.unwrap_or_else(|error| {
        tracing::error!(%error, "signed-in admin could not be read");
        None
    })
}

/// `current_admin`, failing while the database does: a failed read is not a
/// signed-out admin.
async fn find_admin(request: &Request) -> laravel::Result<Option<Admin>> {
    if let Some(FoundAdmin(admin)) = request.extension::<FoundAdmin>() {
        return Ok(Some(admin.clone()));
    }
    // A test's `acting_as(&admin)` presets the user without a session.
    if let Ok(Some(admin)) = request.user::<Admin>().await {
        return Ok(Some(admin));
    }
    let Ok(session) = request.session() else {
        return Ok(None);
    };
    let Some(id) = session.get::<u64>(SESSION_KEY) else {
        return Ok(None);
    };
    Ok(match Admin::find(id).await? {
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
    })
}

/// Resolves `Authenticated<Admin>` on panel routes.
#[singleton]
pub struct AdminSession;

impl RequestGuard for AdminSession {
    type User = Admin;

    async fn user(&self, request: &mut Request) -> laravel::Result<Option<Admin>> {
        Ok(current_admin(request).await)
    }
}

/// Guests of the panel go to the admin login (JSON gets 401). Pair it with
/// `Authenticate::via::<AdminSession>()` so `Authenticated<Admin>` resolves.
#[middleware]
pub async fn require_admin(mut request: Request, next: Next) -> laravel::Result<Response> {
    let Some(admin) = find_admin(&request).await? else {
        if request.expects_json() {
            laravel::abort!(401);
        }
        return Ok(Redirect::to("/admin/login").into_response());
    };
    request.extensions_mut().insert(FoundAdmin(admin));
    Ok(next.run(request).await)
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

const SETUP_PATH: &str = "/admin/settings/two-factor";

/// Enforces operator enrollment and access after the admin guard.
#[middleware]
pub async fn authorize_admin_panel(request: Request, next: Next) -> laravel::Result<Response> {
    let path = request.path();
    if path == "/admin/logout" || path == SETUP_PATH || path.starts_with("/admin/settings/two-factor/") {
        return Ok(next.run(request).await);
    }
    let Some(admin) = current_admin(&request).await else {
        laravel::abort!(403);
    };
    if admin.totp_confirmed_at.is_none()
        && Box::pin(crate::services::settings::Settings::load())
            .await?
            .admin_mfa_required()
    {
        request.session()?.flash("flash.error", "admin.two_factor.required");
        return Ok(Redirect::to(SETUP_PATH).into_response());
    }
    if !admin.can_access(request.method().as_str(), path) {
        laravel::abort!(403);
    }
    if !admin.is_platform_operator() && matches!(path, "/admin" | "/admin/dashboard") {
        let settings = Box::pin(crate::services::settings::Settings::load()).await?;
        if let Some((_, path, _, _)) = admin.section().filter(|(feature, ..)| settings.feature(feature)) {
            return Ok(Redirect::to(path).into_response());
        }
        if admin.totp_confirmed_at.is_some() || settings.bool("security.two_factor_enabled") {
            return Ok(Redirect::to(SETUP_PATH).into_response());
        }
        laravel::abort!(403);
    }
    Ok(next.run(request).await)
}
