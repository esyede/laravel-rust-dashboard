use laravel::auth::Authenticate;
use laravel::prelude::*;

use crate::http::middleware::{
    check_device, feature, needs_onboarding, not_impersonating, redirect_if_signed_in, throttle_billing,
    throttle_device_revoke, throttle_magic_link, throttle_signup, throttle_two_factor, throttle_two_factor_login,
    verify_turnstile,
};

use crate::http::handlers::{
    api_tokens, auth, billing, billing_checkouts, billing_renewals, billing_trials, content_images, dashboard,
    data_exports, device_revocations, device_sign_outs, devices, email_changes, impersonations, invitation_acceptances,
    invitation_declines, invitation_links, invitation_resends, invitations, invoice_cancellations, invoice_payments,
    invoices, kyc, legal, live_reload, locale, member_options, members, news, note_pins, notes,
    notification_bulk_reads, notification_reads, notifications, onboarding, passkey_challenges, profile, readiness,
    received_invitations, registrations, reminders, site, task_completions, tasks, team_activities, team_apps, teams,
    two_factor_challenges, two_factor_settings,
};

pub fn routes(route: &mut Router) {
    route.get("/", site::home);
    route.get("/faq", site::faq);
    route.get("/ready", readiness::show);
    route.get("/dev/reload", live_reload::show);
    route.get("/locale/{locale}", locale::update);
    route.get("/terms", legal::terms);
    route.get("/privacy", legal::privacy);

    route.middleware(redirect_if_signed_in).group(|route| {
        route.get("/login", auth::show);
        route
            .post("/login/magic-link", auth::send)
            .middleware((verify_turnstile, throttle_magic_link));
        route.get("/register", registrations::create);
        route
            .post("/register", registrations::store)
            .middleware((verify_turnstile, throttle_signup));
    });
    route.get("/login/magic/{token}", auth::confirm);
    route.post("/login/magic/{token}", auth::consume);
    route.get("/login/2fa", two_factor_challenges::show);
    route.post("/login/2fa/passkey/options", passkey_challenges::options);
    route.middleware(throttle_two_factor_login).group(|route| {
        route.post("/login/2fa", two_factor_challenges::store);
        route.post("/login/2fa/passkey", passkey_challenges::store);
    });
    route
        .middleware((feature("devices"), throttle_device_revoke))
        .group(|route| {
            route.get("/devices/revoke/{token}", device_revocations::show);
            route.post("/devices/revoke/{token}", device_revocations::store);
        });
    route.post("/impersonation/exit", impersonations::destroy);
    route
        .get("/media/news/{file}", content_images::news)
        .middleware(feature("news"));
    route.middleware(feature("invitations")).group(|route| {
        route.get("/invitations/{token}", invitation_links::show);
        route.post("/invitations/{token}/decline", invitation_declines::store);
    });
    // An invitee answers before onboarding: joining a team is what decides
    // whether onboarding creates one.
    route
        .middleware((Authenticate, check_device, feature("invitations")))
        .group(|route| {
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

    route
        .middleware((Authenticate, check_device, needs_onboarding))
        .group(|route| {
            route.post("/logout", auth::logout);
            route.get("/onboarding", onboarding::show);
            route.post("/onboarding", onboarding::store);
            route.get("/dashboard", dashboard::show);
            route.get("/teams/create", teams::create);
            route.post("/teams", teams::store);
            route.get("/teams/{team}/dashboard", teams::dashboard);
            route.get("/teams/{team}/activity", team_activities::index);
            route.get("/teams/{team}/members/options", member_options::index);
            route.get("/teams/{team}/settings/general", teams::edit);
            route.patch("/teams/{team}", teams::update);
            route.delete("/teams/{team}", teams::destroy);
            route.middleware(feature("api")).group(|route| {
                route.get("/teams/{team}/settings/api", api_tokens::index);
                route.get("/teams/{team}/settings/api/docs", api_tokens::documentation);
                route
                    .post("/teams/{team}/settings/api", api_tokens::store)
                    .middleware(not_impersonating("", "team.api.impersonating"));
                route.delete("/teams/{team}/settings/api/{token}", api_tokens::destroy);
            });
            route.get("/teams/{team}/apps", team_apps::index);
            route.post("/teams/{team}/apps/{app}", team_apps::store);
            route.delete("/teams/{team}/apps/{app}", team_apps::destroy);
            route.get("/teams/{team}/notes", notes::index);
            route.get("/teams/{team}/notes/create", notes::create);
            route.post("/teams/{team}/notes", notes::store);
            route.get("/teams/{team}/notes/{note}", notes::show);
            route.get("/teams/{team}/notes/{note}/edit", notes::edit);
            route.patch("/teams/{team}/notes/{note}", notes::update);
            route.delete("/teams/{team}/notes/{note}", notes::destroy);
            route.post("/teams/{team}/notes/{note}/pin", note_pins::store);
            route.delete("/teams/{team}/notes/{note}/pin", note_pins::destroy);
            route.get("/teams/{team}/tasks", tasks::index);
            route.post("/teams/{team}/tasks", tasks::store);
            route.get("/teams/{team}/tasks/{task}/edit", tasks::edit);
            route.patch("/teams/{team}/tasks/{task}", tasks::update);
            route.delete("/teams/{team}/tasks/{task}", tasks::destroy);
            route.post("/teams/{team}/tasks/{task}/completion", task_completions::store);
            route.delete("/teams/{team}/tasks/{task}/completion", task_completions::destroy);
            route.get("/teams/{team}/reminders", reminders::index);
            route.post("/teams/{team}/reminders", reminders::store);
            route.get("/teams/{team}/reminders/{reminder}/edit", reminders::edit);
            route.patch("/teams/{team}/reminders/{reminder}", reminders::update);
            route.delete("/teams/{team}/reminders/{reminder}", reminders::destroy);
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
            });
            route.get("/settings/profile", profile::edit);
            route.patch("/settings/profile", profile::update);
            route.post("/settings/email", email_changes::store).middleware((
                feature("email_change"),
                // Every request mails the target address: the login link's
                // limits. The 2FA code it may ask for is capped per session too.
                throttle_magic_link,
                throttle_two_factor,
                not_impersonating("/settings/profile", "auth.email_change.impersonating"),
            ));
            route
                .delete("/settings/profile", profile::destroy)
                .middleware((feature("account_deletion"), throttle_two_factor));
            route
                .get("/settings/export", data_exports::show)
                .middleware(feature("data_export"));
            route.middleware(feature("billing")).group(|route| {
                route.get("/teams/{team}/billing", billing::show);
                route.middleware(throttle_billing).group(|route| {
                    route.post("/teams/{team}/billing/trial", billing_trials::store);
                    route.post("/teams/{team}/billing/checkout", billing_checkouts::store);
                    route.post("/teams/{team}/billing/invoices/{invoice}/pay", invoice_payments::store);
                });
                route.post("/teams/{team}/billing/cancel", billing_renewals::destroy);
                route.post("/teams/{team}/billing/resume", billing_renewals::store);
                route.get("/teams/{team}/billing/invoices/{invoice}", invoices::show);
                route.post(
                    "/teams/{team}/billing/invoices/{invoice}/cancel",
                    invoice_cancellations::store,
                );
            });
            route.middleware(feature("news")).group(|route| {
                route.get("/news", news::index);
                route.get("/news/{news}", news::show);
            });
            route
                .get("/banners/{banner}/image", content_images::banner)
                .middleware(feature("banners"));
            route.middleware(feature("kyc")).group(|route| {
                route.get("/settings/kyc", kyc::show);
                route.post("/settings/kyc", kyc::store);
            });
            route.middleware(feature("devices")).group(|route| {
                route.get("/settings/devices", devices::index);
                route.delete("/settings/devices/{device}", devices::destroy);
                route.post("/settings/devices/sign-out-others", device_sign_outs::store);
            });
            route.get("/settings/two-factor", two_factor_settings::member_show);
            route
                .middleware((
                    not_impersonating("/settings/two-factor", "settings.two_factor.impersonating"),
                    throttle_two_factor,
                ))
                .group(|route| {
                    route.post("/settings/two-factor/enable", two_factor_settings::member_enable);
                    route.post("/settings/two-factor/disable", two_factor_settings::member_disable);
                    route.post(
                        "/settings/two-factor/recovery-codes",
                        two_factor_settings::member_recovery_codes,
                    );
                    route.post(
                        "/settings/two-factor/passkeys/options",
                        two_factor_settings::member_passkey_options,
                    );
                    route.post(
                        "/settings/two-factor/passkeys",
                        two_factor_settings::member_passkey_store,
                    );
                    route.post(
                        "/settings/two-factor/passkeys/{id}/delete",
                        two_factor_settings::member_passkey_destroy,
                    );
                });
            route.middleware(feature("notifications")).group(|route| {
                route.get("/notifications", notifications::index);
                route.post("/notifications/read-all", notification_bulk_reads::store);
                route.post("/notifications/{notification}/read", notification_reads::store);
            });
        });

    super::admin::routes(route);

    route.fallback(async || laravel::abort(404));
}
