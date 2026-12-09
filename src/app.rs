use laravel::Application;
use laravel::config::mail::MailerConfig;
use laravel::foundation::ApplicationBuilder;

use crate::config::site::Site;
use laravel::http::layer;
use laravel::http::middleware::Timeout;
use laravel::time::ToSpan;
use tower_http::compression::CompressionLayer;

use crate::http::middleware::{
    client_ip, htmx_redirect, impersonation_audit, is_forwarded_for, maintenance_mode, no_foreign_back,
    security_headers, share_page, static_cache, valid_input,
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
        .with_routing(|routing, _| {
            routing
                .web(routes::web::routes)
                .api(routes::api::routes)
                .channels(routes::channels::routes)
                .health("/up");
        })
        .with_middleware(|middleware, config| {
            let proxies: Vec<String> = config
                .section::<Site>()
                .trusted_proxies
                .split(',')
                .map(|proxy| proxy.trim().to_string())
                .filter(|proxy| !proxy.is_empty())
                .collect();
            // A single-value client header replaces X-Forwarded-For: the
            // framework then trusts no proxy and client_ip reads the header.
            if is_forwarded_for(&config.section::<Site>().proxy_header) {
                if !proxies.is_empty() {
                    middleware.trust_proxies(proxies);
                }
            } else {
                middleware.prepend(client_ip);
            }
            middleware.prepend(security_headers);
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
                web.append(share_page);
                web.append(maintenance_mode);
                web.append(impersonation_audit);
            });
        })
}

pub fn create() -> Application {
    configure().create()
}
