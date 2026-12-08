use laravel::Application;
use laravel::config::mail::MailerConfig;
use laravel::foundation::ApplicationBuilder;

use crate::config::site::Site;
use crate::http::middleware::{htmx_redirect, impersonation_audit, maintenance_mode, security_headers, share_page};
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
            if !proxies.is_empty() {
                middleware.trust_proxies(proxies);
            }
            middleware.prepend(security_headers);
            middleware.append(htmx_redirect);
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
