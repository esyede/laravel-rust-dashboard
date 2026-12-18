//! What the server should not start with. In production a problem stops
//! it: debug pages that leak SQL and stack traces, links pointing at
//! localhost, mail stored on disk instead of sent. Warnings are logged and
//! the server starts. Commands are not checked.

/// The configuration the checks read.
pub struct Facts<'a> {
    pub env: &'a str,
    pub debug: bool,
    pub url: &'a str,
    pub mailer: &'a str,
    pub cache: &'a str,
    pub file_sessions: bool,
    pub sqlite: bool,
    /// `ADMIN_REQUIRE_MFA=false` set explicitly.
    pub admin_mfa_off: bool,
}

#[derive(Debug, Default, PartialEq)]
pub struct Report {
    pub problems: Vec<String>,
    pub warnings: Vec<String>,
}

pub fn check(facts: &Facts) -> Report {
    let mut report = Report::default();
    if facts.env == "testing" {
        return report;
    }
    let parsed = url::Url::parse(facts.url).ok();
    let host = parsed.as_ref().and_then(|url| url.host_str()).unwrap_or_default();
    let local = is_local_host(host);
    if facts.env == "local" {
        if !local {
            report.warnings.push(format!(
                "APP_ENV is local but APP_URL is {}: set APP_ENV=production on a public server (debug pages, mail stored in storage/mail)",
                facts.url
            ));
        }
        return report;
    }

    let mut serious = Vec::new();
    if facts.debug {
        serious.push("APP_DEBUG is true: error pages show stack traces and SQL; set APP_DEBUG=false".to_string());
    }
    if parsed.is_none() || local {
        serious.push(format!(
            "APP_URL is {:?}: links in mails would point there; set it to the public address",
            facts.url
        ));
    }
    if facts.mailer == "dev" {
        serious.push("MAIL_MAILER is \"dev\": mails are stored in storage/mail, not sent; set MAIL_MAILER=smtp".into());
    }
    if facts.env == "production" {
        report.problems = serious;
    } else {
        report.warnings = serious;
    }
    if facts.env == "production" && facts.admin_mfa_off {
        report.warnings.push(
            "ADMIN_REQUIRE_MFA is false: a mailbox alone opens the admin panel; remove it to require operator TOTP"
                .into(),
        );
    }

    if parsed.as_ref().is_some_and(|url| url.scheme() == "http") && !local {
        report
            .warnings
            .push("APP_URL is http://: HSTS and Secure session cookies stay off; publish the app over HTTPS".into());
    }
    if facts.cache == "memory" || facts.file_sessions {
        report.warnings.push(
            "CACHE_STORE=memory / SESSION_DRIVER=file hold rate limits, cached settings and sessions per instance: \
             run a single instance, or use redis or database before adding more"
                .into(),
        );
    }
    if facts.sqlite {
        report.warnings.push(
            "DB_CONNECTION is sqlite: fine for one small instance; use postgres or mysql to run more than one".into(),
        );
    }
    report
}

fn is_local_host(host: &str) -> bool {
    host.is_empty()
        || host == "localhost"
        || host.ends_with(".localhost")
        || host
            .trim_matches(['[', ']'])
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback() || ip.is_unspecified())
}

/// Runs before the server takes requests; ends the process with exit code
/// 1 on a problem, so a supervisor sees a failure, not a clean stop.
pub async fn guard_server() -> laravel::Result<()> {
    if !serving() {
        return Ok(());
    }
    let config = laravel::config();
    let env = config.app.env.to_string();
    if env == "testing" {
        return Ok(());
    }
    let key_problem = match config.app.key.as_deref().map(str::trim) {
        None | Some("") => {
            Some("APP_KEY is not set: run `laravel key:generate` or set the APP_KEY variable".to_string())
        }
        Some(_) => laravel::crypt::encrypt_string("preflight")
            .err()
            .map(|error| format!("APP_KEY is not a valid key: {error}")),
    };
    let sqlite = laravel::db::default_connection()
        .map(|connection| matches!(connection.driver(), laravel::db::Driver::Sqlite))
        .unwrap_or(false);
    let mut report = check(&Facts {
        env: &env,
        debug: config.app.debug,
        url: &config.app.url,
        mailer: &config.mail.default,
        cache: &config.cache.default,
        file_sessions: matches!(config.session.driver, laravel::config::session::Driver::File),
        sqlite,
        admin_mfa_off: config.section::<crate::config::site::Site>().admin_require_mfa == Some(false),
    });
    report.problems.extend(key_problem);
    for warning in &report.warnings {
        tracing::warn!("preflight: {warning}");
    }
    if !report.problems.is_empty() {
        for problem in &report.problems {
            tracing::error!("preflight: {problem}");
            eprintln!("preflight: {problem}");
        }
        eprintln!("preflight: the server does not start until these are fixed");
        std::process::exit(1);
    }
    Ok(())
}

/// Whether this process is about to serve HTTP: `serve`, or no command.
pub fn serving() -> bool {
    matches!(std::env::args().nth(1).as_deref(), None | Some("serve"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(env: &'static str) -> Facts<'static> {
        Facts {
            env,
            debug: false,
            url: "https://app.example.com",
            mailer: "smtp",
            cache: "redis",
            file_sessions: false,
            sqlite: false,
            admin_mfa_off: false,
        }
    }

    #[test]
    fn a_sound_production_setup_passes() {
        assert_eq!(check(&facts("production")), Report::default());
    }

    #[test]
    fn production_refuses_debug_local_links_and_stored_mail() {
        let report = check(&Facts {
            debug: true,
            url: "http://localhost:8000",
            mailer: "dev",
            ..facts("production")
        });
        assert_eq!(report.problems.len(), 3);
    }

    #[test]
    fn staging_only_warns() {
        let report = check(&Facts {
            debug: true,
            ..facts("staging")
        });
        assert!(report.problems.is_empty());
        assert_eq!(report.warnings.len(), 1);
    }

    #[test]
    fn local_warns_about_a_public_url_only() {
        assert!(
            check(&Facts {
                debug: true,
                mailer: "dev",
                ..facts("local")
            })
            .warnings
            .len()
                == 1
        );
        let localhost = Facts {
            url: "http://127.0.0.1:8000",
            ..facts("local")
        };
        assert_eq!(check(&localhost), Report::default());
    }

    #[test]
    fn shared_state_and_plain_http_are_warnings() {
        let report = check(&Facts {
            url: "http://app.example.com",
            cache: "memory",
            sqlite: true,
            ..facts("production")
        });
        assert!(report.problems.is_empty());
        assert_eq!(report.warnings.len(), 3);
    }

    #[test]
    fn turning_operator_mfa_off_in_production_is_a_warning() {
        let off = Facts {
            admin_mfa_off: true,
            ..facts("production")
        };
        assert!(check(&off).problems.is_empty());
        assert_eq!(check(&off).warnings.len(), 1);
        assert_eq!(
            check(&Facts {
                admin_mfa_off: true,
                ..facts("staging")
            }),
            Report::default()
        );
    }
}
