use laravel::auth::Authenticate;
use laravel::prelude::*;

use crate::http::handlers::admin::{
    activity_logs, auth, dashboard, impersonations, log_downloads, log_selections, logs, settings, teams,
    user_data_exports, user_exports, user_suspensions, users,
};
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
            route.get("/admin/users", users::index);
            route.get("/admin/users/export", user_exports::index);
            route.get("/admin/users/{user}", users::show);
            route.patch("/admin/users/{user}", users::update);
            route.delete("/admin/users/{user}", users::destroy);
            route.post("/admin/users/{user}/suspend", user_suspensions::store);
            route.post("/admin/users/{user}/unsuspend", user_suspensions::destroy);
            route.post("/admin/users/{user}/impersonate", impersonations::store);
            route.post("/admin/users/{user}/export", user_data_exports::store);
            route.get("/admin/teams", teams::index);
            route.get("/admin/teams/{team}", teams::show);
            route.get("/admin/settings", settings::show);
            route.patch("/admin/settings", settings::update);
            route.get("/admin/activity-logs", activity_logs::index);
            route.get("/admin/logs", logs::index);
            route.delete("/admin/logs", log_selections::destroy);
            route.get("/admin/logs/{file}/download", log_downloads::show);
            route.get("/admin/logs/{file}", logs::show);
            route.delete("/admin/logs/{file}", logs::destroy);
        });
}
