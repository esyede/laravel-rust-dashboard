use laravel::Application;
use laravel::config::mail::MailerConfig;
use laravel::foundation::ApplicationBuilder;

use crate::config::site::Site;
use laravel::cookie::EncryptCookies;
use laravel::http::Redirect;
use laravel::http::layer;
use laravel::http::middleware::{LimitBody, LimitUploads, PreventRequestForgery, Timeout, TokenMismatch};
use laravel::session::StartSession;
use laravel::time::ToSpan;
use tower_http::compression::CompressionLayer;

use crate::http::middleware::{
    client_ip, htmx_redirect, impersonation_audit, is_forwarded_for, maintenance_mode, no_foreign_back,
    prevent_request_forgery, security_headers, share_page, static_cache, trusted_proxies, valid_input,
    warn_unread_forwarded_for, web_session,
};
use crate::routes;

laravel::db::migrations!(fn migrations = "database/migrations");

pub fn configure() -> ApplicationBuilder {
    Application::configure()
        .with_migrations(migrations())
        .with_schema(laravel::db::schema!("database/schema"))
        .with_auth(|auth, _| {
            auth.session::<crate::models::Users>();
        })
        .with_config(|config, _| {
            config.mail.add_mailer("dev", MailerConfig::custom("dev"));
            config.mail.add_mailer("smtp", MailerConfig::custom("smtp"));
        })
        .with_services(|app| {
            app.mail().extend("dev", async |_app, _mailer| {
                Ok(crate::mail::DevMailTransport {
                    dir: laravel::config().app.storage_path("mail"),
                })
            });
            app.mail()
                .extend("smtp", async |_app, _mailer| Ok(crate::mail::SmtpTransport));
        })
        .booted(async |_| crate::support::preflight::guard_server().await)
        .with_ticks(crate::services::instances::ticks)
        .with_views(|views, _| {
            views.minijinja(crate::support::view::register);
        })
        .with_errors(|errors, _| {
            // An expired form goes back with a notice; htmx reads the
            // X-CSRF-Error header of the 403 itself.
            errors.render(|_: &TokenMismatch, request, _| {
                if request.header("HX-Request").is_some() {
                    return None;
                }
                Some(Redirect::back().with("flash.error", "ui.errors.expired"))
            });
        })
        .with_routing(|routing, _| {
            routing
                .web(routes::web::routes)
                .api(routes::api::routes)
                .channels(routes::channels::routes)
                .health("/up");
        })
        .with_middleware(|middleware, config| {
            let site = config.section::<Site>();
            let proxies = trusted_proxies(&site.trusted_proxies);
            // Without both a header and a trusted proxy the socket address
            // is the client. X-Forwarded-For is the framework's own; a
            // single-value header is read by client_ip.
            let header = site.proxy_header.trim();
            if proxies.is_empty() || header.is_empty() {
                middleware.prepend(warn_unread_forwarded_for);
            } else if is_forwarded_for(header) {
                middleware.trust_proxies(proxies);
            } else {
                middleware.prepend(client_ip);
            }
            middleware.prepend(security_headers);
            // Room for the two KYC photos, for every kind of body.
            middleware.append(LimitBody::megabytes(12));
            middleware.append(LimitUploads::megabytes(12));
            middleware.append(Timeout::after(
                (config.section::<Site>().request_timeout as i64).seconds(),
            ));
            middleware.append(static_cache);
            middleware.append(valid_input);
            if config.section::<Site>().compress {
                middleware.append(layer(CompressionLayer::new()));
            }
            middleware.append(htmx_redirect);
            middleware.append(no_foreign_back);
            middleware.web(|web| {
                web.remove::<EncryptCookies>()
                    .remove::<StartSession>()
                    .remove::<PreventRequestForgery>()
                    .prepend(prevent_request_forgery)
                    .prepend(web_session)
                    .prepend(EncryptCookies::default());
                web.append(share_page);
                web.append(maintenance_mode);
                web.append(impersonation_audit);
            });
        })
}

pub fn create() -> Application {
    configure().create()
}
