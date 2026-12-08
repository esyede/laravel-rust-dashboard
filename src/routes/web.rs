use laravel::auth::{Authenticate, RedirectIfAuthenticated};
use laravel::http::middleware::PreventRequestForgery;
use laravel::prelude::*;

use crate::http::middleware::feature;

use crate::http::handlers::{
    auth, dashboard, data_exports, email_changes, impersonations, invitation_acceptances, invitation_declines,
    invitation_links, invitation_resends, invitations, legal, locale, members, notification_bulk_reads,
    notification_reads, notifications, onboarding, profile, received_invitations, team_activities, teams,
};

pub fn routes(route: &mut Router) {
    route.redirect("/", "/dashboard");
    route.get("/locale/{locale}", locale::update);
    route.get("/terms", legal::terms);
    route.get("/privacy", legal::privacy);

    route.middleware(RedirectIfAuthenticated).group(|route| {
        route.get("/login", auth::show);
        route.post("/login/magic-link", auth::send);
    });
    route.get("/login/magic/{token}", auth::confirm);
    route.post("/login/magic/{token}", auth::consume);
    route.post("/impersonation/exit", impersonations::destroy);
    route.middleware(feature("invitations")).group(|route| {
        route.get("/invitations/{token}", invitation_links::show);
        route.post("/invitations/{token}/decline", invitation_declines::store);
    });

    route.middleware(Authenticate).group(|route| {
        route.post("/logout", auth::logout);
        route.get("/onboarding", onboarding::show);
        route.post("/onboarding", onboarding::store);
        route.get("/dashboard", dashboard::show);
        route.get("/teams/create", teams::create);
        route.post("/teams", teams::store);
        route.get("/teams/{team}/dashboard", teams::dashboard);
        route.get("/teams/{team}/activity", team_activities::index);
        route.get("/teams/{team}/settings/general", teams::edit);
        route.patch("/teams/{team}", teams::update);
        route.delete("/teams/{team}", teams::destroy);
        route.get("/teams/{team}/settings/members", members::index);
        route.patch("/teams/{team}/members/{user}", members::update);
        route.delete("/teams/{team}/members/{user}", members::destroy);
        route.middleware(feature("invitations")).group(|route| {
            route.post("/teams/{team}/invitations", invitations::store);
            route.delete("/teams/{team}/invitations/{invitation}", invitations::destroy);
            route.post(
                "/teams/{team}/invitations/{invitation}/resend",
                invitation_resends::store,
            );
            route.post("/invitations/{token}/accept", invitation_acceptances::store);
            route.get("/invitations/received/{invitation}", received_invitations::show);
            route.post(
                "/invitations/received/{invitation}/accept",
                received_invitations::accept,
            );
            route.post(
                "/invitations/received/{invitation}/decline",
                received_invitations::decline,
            );
        });
        route.get("/settings/profile", profile::edit);
        route.patch("/settings/profile", profile::update);
        route
            .post("/settings/email", email_changes::store)
            .middleware(feature("email_change"));
        route
            .delete("/settings/profile", profile::destroy)
            .middleware(feature("account_deletion"));
        route
            .get("/settings/export", data_exports::show)
            .middleware(feature("data_export"));
        route.middleware(feature("notifications")).group(|route| {
            route.get("/notifications", notifications::index);
            route.post("/notifications/read-all", notification_bulk_reads::store);
            route.post("/notifications/{notification}/read", notification_reads::store);
        });
    });

    super::admin::routes(route);

    route
        .fallback(async || laravel::abort(404))
        .without_middleware::<PreventRequestForgery>();
}
