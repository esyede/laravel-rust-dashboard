use laravel::auth::Authenticate;
use laravel::prelude::*;

use crate::http::handlers::admin::{
    activity_logs, auth, banner_images, banners, dashboard, feature_settings, features, impersonations, kyc, kyc_files,
    kyc_reviews, log_downloads, log_selections, logs, mail_suppressions, mail_tests, news, news_images, settings,
    teams, user_data_exports, user_device_sign_outs, user_exports, user_suspensions, users,
};
use crate::http::handlers::two_factor_settings;
use crate::http::middleware::{
    AdminSession, feature, redirect_if_admin, require_admin, require_admin_two_factor, throttle_two_factor,
};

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
        .middleware((
            require_admin,
            Authenticate::via::<AdminSession>(),
            require_admin_two_factor,
        ))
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
            route
                .post("/admin/users/{user}/impersonate", impersonations::store)
                .middleware(feature("impersonation"));
            route.post("/admin/users/{user}/export", user_data_exports::store);
            route
                .post("/admin/users/{user}/devices/sign-out", user_device_sign_outs::store)
                .middleware(feature("devices"));
            route.middleware(feature("kyc")).group(|route| {
                route.get("/admin/kyc", kyc::index);
                route.get("/admin/kyc/{kyc}", kyc::show);
                route.get("/admin/kyc/{kyc}/files/{kind}", kyc_files::show);
                route.post("/admin/kyc/{kyc}/approve", kyc_reviews::approve);
                route.post("/admin/kyc/{kyc}/reject", kyc_reviews::reject);
            });
            route.middleware(feature("banners")).group(|route| {
                route.get("/admin/banners", banners::index);
                route.get("/admin/banners/create", banners::create);
                route.post("/admin/banners", banners::store);
                route.get("/admin/banners/{banner}/edit", banners::edit);
                route.get("/admin/banners/{banner}/image", banner_images::show);
                route.patch("/admin/banners/{banner}", banners::update);
                route.delete("/admin/banners/{banner}", banners::destroy);
            });
            route.middleware(feature("news")).group(|route| {
                route.get("/admin/news", news::index);
                route.get("/admin/news/create", news::create);
                route.post("/admin/news", news::store);
                route.post("/admin/news/images", news_images::store);
                route.get("/admin/news/{news}/edit", news::edit);
                route.patch("/admin/news/{news}", news::update);
                route.delete("/admin/news/{news}", news::destroy);
            });
            route.get("/admin/teams", teams::index);
            route.get("/admin/teams/{team}", teams::show);
            route.get("/admin/settings", settings::show);
            route.patch("/admin/settings", settings::update);
            route.post("/admin/settings/mail/test", mail_tests::store);
            route.get("/admin/mail-suppressions", mail_suppressions::index);
            route.delete("/admin/mail-suppressions/{suppression}", mail_suppressions::destroy);
            route.get("/admin/settings/two-factor", two_factor_settings::admin_show);
            route.middleware(throttle_two_factor).group(|route| {
                route.post("/admin/settings/two-factor/enable", two_factor_settings::admin_enable);
                route.post("/admin/settings/two-factor/disable", two_factor_settings::admin_disable);
                route.post(
                    "/admin/settings/two-factor/recovery-codes",
                    two_factor_settings::admin_recovery_codes,
                );
                route.post(
                    "/admin/settings/two-factor/passkeys/options",
                    two_factor_settings::admin_passkey_options,
                );
                route.post(
                    "/admin/settings/two-factor/passkeys",
                    two_factor_settings::admin_passkey_store,
                );
                route.post(
                    "/admin/settings/two-factor/passkeys/{id}/delete",
                    two_factor_settings::admin_passkey_destroy,
                );
            });
            route.get("/admin/features", features::index);
            route.patch("/admin/features/{feature}", features::update);
            route.get("/admin/features/{feature}/settings", feature_settings::show);
            route.patch("/admin/features/{feature}/settings", feature_settings::update);
            route.post("/admin/features/{feature}/settings", feature_settings::update);
            route.get("/admin/activity-logs", activity_logs::index);
            route.middleware(feature("log_viewer")).group(|route| {
                route.get("/admin/logs", logs::index);
                route.delete("/admin/logs", log_selections::destroy);
                route.get("/admin/logs/{file}/download", log_downloads::show);
                route.get("/admin/logs/{file}", logs::show);
                route.delete("/admin/logs/{file}", logs::destroy);
            });
        });
}
