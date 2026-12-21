use laravel::auth::Authenticate;
use laravel::prelude::*;

use crate::http::handlers::admin::{
    activity_logs, application_settings, applications, auth, backup_disk_tests, backup_downloads, backups,
    banner_images, banners, billing_grants, billing_invoices, billing_plans, billing_subscriptions, dashboard,
    failed_job_bulk_retries, failed_job_retries, failed_jobs, feature_settings, features, gateway_settings,
    gateway_tests, gdrive_clients, gdrive_connections, impersonations, invoice_cancellations, invoice_payments,
    invoice_syncs, kyc, kyc_files, kyc_reviews, log_downloads, log_selections, logs, mail_logs, mail_suppressions,
    mail_tests, mcp_tokens, news, news_images, payment_channel_imports, payment_channel_toggles, payment_channels,
    public_pages, settings, team_options, teams, user_data_exports, user_device_sign_outs, user_exports,
    user_suspensions, users,
};
use crate::http::handlers::two_factor_settings;
use crate::http::middleware::{
    AdminSession, authorize_admin_panel, feature, redirect_if_signed_in, require_admin, throttle_admin_magic_link,
    throttle_two_factor,
};

/// The platform panel. Its guard is the session's `admin_id`, independent
/// of the member's.
pub fn routes(route: &mut Router) {
    route.middleware(redirect_if_signed_in).group(|route| {
        route.get("/admin/login", auth::show);
        route
            .post("/admin/login/magic-link", auth::send)
            .middleware(throttle_admin_magic_link);
    });
    route.get("/admin/login/magic/{token}", auth::confirm);
    route.post("/admin/login/magic/{token}", auth::consume);

    route
        .middleware((
            require_admin,
            Authenticate::via::<AdminSession>(),
            authorize_admin_panel,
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
            route.middleware(feature("billing")).group(|route| {
                route.get("/admin/billing/plans", billing_plans::index);
                route.get("/admin/billing/plans/create", billing_plans::create);
                route.post("/admin/billing/plans", billing_plans::store);
                route.get("/admin/billing/plans/{plan}/edit", billing_plans::edit);
                route.patch("/admin/billing/plans/{plan}", billing_plans::update);
                route.get("/admin/billing/subscriptions", billing_subscriptions::index);
                route.post("/admin/billing/teams/{team}/grant", billing_grants::store);
                route.post("/admin/billing/teams/{team}/end", billing_grants::destroy);
                route.get("/admin/billing/invoices", billing_invoices::index);
                route.get("/admin/billing/invoices/{invoice}", billing_invoices::show);
                route.post("/admin/billing/invoices/{invoice}/sync", invoice_syncs::store);
                route.post("/admin/billing/invoices/{invoice}/payment", invoice_payments::store);
                route.post("/admin/billing/invoices/{invoice}/cancel", invoice_cancellations::store);
                route.get("/admin/billing/channels", payment_channels::index);
                route.get("/admin/billing/channels/create", payment_channels::create);
                route.post("/admin/billing/channels", payment_channels::store);
                route.post("/admin/billing/channels/import", payment_channel_imports::store);
                route.get("/admin/billing/channels/{channel}/edit", payment_channels::edit);
                route.patch("/admin/billing/channels/{channel}", payment_channels::update);
                route.patch(
                    "/admin/billing/channels/{channel}/toggle",
                    payment_channel_toggles::update,
                );
                route.delete("/admin/billing/channels/{channel}", payment_channels::destroy);
            });
            // Gateways are set up before billing is switched on.
            route.get("/admin/features/billing/gateways/{gateway}", gateway_settings::show);
            route.patch("/admin/features/billing/gateways/{gateway}", gateway_settings::update);
            route.post("/admin/features/billing/gateways/{gateway}", gateway_settings::update);
            route.post("/admin/features/billing/gateways/{gateway}/test", gateway_tests::store);
            route.get("/admin/teams", teams::index);
            route.get("/admin/teams/options", team_options::index);
            route.get("/admin/teams/{team}", teams::show);
            route.get("/admin/public-pages", public_pages::index);
            route.get("/admin/public-pages/{page}", public_pages::show);
            route.post("/admin/public-pages/{page}", public_pages::update);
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
            route.get("/admin/applications", applications::index);
            route.patch("/admin/applications/{app}", applications::update);
            route.get("/admin/applications/{app}/settings", application_settings::show);
            route.patch("/admin/applications/{app}/settings", application_settings::update);
            route.post("/admin/applications/{app}/settings", application_settings::update);
            route.get("/admin/features", features::index);
            route.get("/admin/features/sidebar", features::sidebar);
            route.patch("/admin/features/{feature}", features::update);
            route.post("/admin/features/backup/test/{disk}", backup_disk_tests::store);
            route.post("/admin/features/backup/gdrive-client", gdrive_clients::store);
            route.get("/admin/settings/gdrive/connect", gdrive_connections::create);
            route.post("/admin/settings/gdrive/verify", gdrive_connections::store);
            route.post("/admin/settings/gdrive/disconnect", gdrive_connections::destroy);
            route.get("/admin/features/{feature}/settings", feature_settings::show);
            route.patch("/admin/features/{feature}/settings", feature_settings::update);
            route.post("/admin/features/{feature}/settings", feature_settings::update);
            route.get("/admin/activity-logs", activity_logs::index);
            route.get("/admin/failed-jobs", failed_jobs::index);
            route.get("/admin/mail-logs", mail_logs::index);
            route.post("/admin/failed-jobs/retry-all", failed_job_bulk_retries::store);
            route.post("/admin/failed-jobs/{job}/retry", failed_job_retries::store);
            route.delete("/admin/failed-jobs/{job}", failed_jobs::destroy);
            route.middleware(feature("backup")).group(|route| {
                route.get("/admin/backups", backups::index);
                route.post("/admin/backups", backups::store);
                route.get("/admin/backups/{backup}/download", backup_downloads::show);
                route.delete("/admin/backups/{backup}", backups::destroy);
            });
            route.middleware(feature("mcp")).group(|route| {
                route.get("/admin/mcp", mcp_tokens::index);
                route.get("/admin/mcp/docs", mcp_tokens::documentation);
                route.post("/admin/mcp", mcp_tokens::store);
                route.delete("/admin/mcp/{token}", mcp_tokens::destroy);
            });
            route.middleware(feature("log_viewer")).group(|route| {
                route.get("/admin/logs", logs::index);
                route.delete("/admin/logs", log_selections::destroy);
                route.get("/admin/logs/{file}/download", log_downloads::show);
                route.get("/admin/logs/{file}", logs::show);
                route.delete("/admin/logs/{file}", logs::destroy);
            });
        });
}
