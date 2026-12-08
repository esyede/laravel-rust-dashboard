use laravel::auth::Authenticate;
use laravel::prelude::*;

use crate::http::handlers::admin::{auth, dashboard};
use crate::http::middleware::{AdminSession, redirect_if_admin, require_admin};

/// The platform panel (PRD §6 admin block). Its guard is the session's
/// `admin_id`, independent of the member's (§4.3).
pub fn routes(route: &mut Router) {
    route.middleware(redirect_if_admin).group(|route| {
        route.get("/admin/login", auth::show);
        route.post("/admin/login/magic-link", auth::send);
    });
    route.get("/admin/login/magic/{token}", auth::confirm);
    route.post("/admin/login/magic/{token}", auth::consume);

    route
        .middleware((require_admin, Authenticate::via::<AdminSession>()))
        .group(|route| {
            route.redirect("/admin", "/admin/dashboard");
            route.post("/admin/logout", auth::logout);
            route.get("/admin/dashboard", dashboard::show);
        });
}
