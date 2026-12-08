//! The login form's MX check (`login.check_mx`): no link is mailed to a
//! domain that cannot receive mail, so it never bounces.

use std::time::Duration;

use hickory_resolver::TokioResolver;
use hickory_resolver::net::NetError;
use hickory_resolver::proto::rr::RData;
use laravel::cache;
use laravel::prelude::*;

use crate::services::login_guard;
use crate::services::settings::Settings;

/// A slow resolver delays the login by at most this much, then the address
/// is let through.
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(3);

/// What DNS said about one kind of record.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Answer {
    Found,
    /// Only the RFC 7505 null MX (host "."): the domain takes no mail.
    NullMx,
    NotFound,
    /// Timeout, resolver down, anything without a definite answer.
    Unknown,
}

/// Whether the domain takes mail: it has MX records, or, lacking them, an
/// address record (RFC 5321 §5.1). None when DNS gave no definite answer.
pub fn accepts(mx: Answer, host: impl FnOnce() -> Answer) -> Option<bool> {
    match mx {
        Answer::Found => Some(true),
        Answer::NullMx => Some(false),
        Answer::Unknown => None,
        Answer::NotFound => match host() {
            Answer::Found => Some(true),
            Answer::NotFound | Answer::NullMx => Some(false),
            Answer::Unknown => None,
        },
    }
}

/// On a local machine the demo accounts use reserved test TLDs (RFC 2606,
/// demo@saas.test), which never have MX records. Elsewhere they are checked
/// like any domain, and refused.
fn local_demo_domain(env: &str, domain: &str) -> bool {
    env == "local"
        && [".test", ".example", ".localhost"]
            .iter()
            .any(|tld| domain.ends_with(tld))
}

/// True unless the address's domain is known not to take mail. A DNS
/// problem must not stop people logging in, so it lets the address through.
/// Answers are kept for a while: a domain is checked once in a while, not
/// on every login.
pub async fn accepts_mail(email: &str, settings: &Settings) -> bool {
    if !login_guard::bot_checks() || !settings.bool("login.check_mx") {
        return true;
    }
    let domain = email
        .rsplit_once('@')
        .map(|(_, domain)| domain.trim().trim_end_matches('.').to_lowercase());
    let Some(domain) = domain.filter(|domain| !domain.is_empty()) else {
        return false;
    };

    if local_demo_domain(laravel::config().app.env.as_str(), &domain) {
        return true;
    }

    let key = format!("mx:{domain}");
    if let Ok(Some(known)) = cache::get::<bool>(&key).await {
        return known;
    }
    let Some(accepts) = lookup(&domain).await else {
        return true;
    };
    let ttl = if accepts { 6.hours() } else { 30.minutes() };
    if !accepts {
        tracing::info!(domain, "login: domain does not accept mail, no link sent");
    }
    if let Err(error) = cache::put(&key, &accepts, ttl).await {
        tracing::warn!(%error, "mx check: caching the answer failed");
    }
    accepts
}

async fn lookup(domain: &str) -> Option<bool> {
    let resolver = match TokioResolver::builder_tokio() {
        Ok(builder) => builder.build().ok()?,
        Err(error) => {
            tracing::warn!(%error, "mx check: no resolver");
            return None;
        }
    };
    let name = format!("{domain}.");
    let mx = match tokio::time::timeout(LOOKUP_TIMEOUT, resolver.mx_lookup(name.as_str())).await {
        Ok(Ok(lookup)) => {
            let hosts: Vec<String> = lookup
                .answers()
                .iter()
                .filter_map(|record| match &record.data {
                    RData::MX(mx) => Some(mx.exchange.to_utf8()),
                    _ => None,
                })
                .collect();
            match hosts.as_slice() {
                [] => Answer::NotFound,
                [only] if only.trim_end_matches('.').is_empty() => Answer::NullMx,
                _ => Answer::Found,
            }
        }
        Ok(Err(error)) => classify(&error),
        Err(_) => Answer::Unknown,
    };
    let host = if mx == Answer::NotFound {
        match tokio::time::timeout(LOOKUP_TIMEOUT, resolver.lookup_ip(name.as_str())).await {
            Ok(Ok(ips)) if ips.iter().next().is_some() => Answer::Found,
            Ok(Ok(_)) => Answer::NotFound,
            Ok(Err(error)) => classify(&error),
            Err(_) => Answer::Unknown,
        }
    } else {
        Answer::Unknown
    };
    accepts(mx, || host)
}

fn classify(error: &NetError) -> Answer {
    if error.is_no_records_found() {
        Answer::NotFound
    } else {
        Answer::Unknown
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mx_records_accept_mail() {
        assert_eq!(accepts(Answer::Found, || unreachable!()), Some(true));
    }

    #[test]
    fn null_mx_refuses_mail() {
        assert_eq!(accepts(Answer::NullMx, || unreachable!()), Some(false));
    }

    #[test]
    fn without_mx_the_address_record_decides() {
        assert_eq!(accepts(Answer::NotFound, || Answer::Found), Some(true));
        assert_eq!(accepts(Answer::NotFound, || Answer::NotFound), Some(false));
        assert_eq!(accepts(Answer::NotFound, || Answer::Unknown), None);
    }

    #[test]
    fn reserved_test_domains_pass_only_on_a_local_machine() {
        assert!(local_demo_domain("local", "saas.test"));
        assert!(local_demo_domain("local", "mail.localhost"));
        assert!(!local_demo_domain("local", "example.com"));
        assert!(!local_demo_domain("production", "saas.test"));
        assert!(!local_demo_domain("testing", "saas.test"));
    }

    #[test]
    fn dns_trouble_lets_the_address_through() {
        assert_eq!(accepts(Answer::Unknown, || unreachable!()), None);
    }
}
