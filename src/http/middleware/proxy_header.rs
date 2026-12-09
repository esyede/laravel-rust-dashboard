use std::net::{IpAddr, SocketAddr};

use laravel::axum::extract::ConnectInfo;
use laravel::http::{Next, middleware};
use laravel::prelude::*;

use crate::config::site::Site;

/// With a single-value `HTTP_PROXY_HEADER` (`X-Real-IP`, `CF-Connecting-IP`),
/// the client is the address in that header, but only on a connection from
/// a proxy in `HTTP_TRUSTED_PROXIES`, and only when it is a valid address:
/// anyone else could write the header themselves.
#[middleware]
pub async fn client_ip(mut request: Request, next: Next) -> Response {
    let config = laravel::config();
    let site = config.section::<Site>();
    let peer = request.extension::<ConnectInfo<SocketAddr>>().map(|info| info.0);
    if let Some(peer) = peer
        && trusted(&site.trusted_proxies, peer.ip().to_canonical())
        && let Some(client) = request
            .header(&site.proxy_header)
            .and_then(|value| value.trim().parse::<IpAddr>().ok())
    {
        request
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::new(client.to_canonical(), peer.port())));
    }
    next.run(request).await
}

/// The valid addresses and networks of a comma-separated list; anything
/// else (a typo, a `*`) is skipped, so it never trusts every caller.
pub fn trusted_proxies(list: &str) -> Vec<String> {
    list.split(',')
        .map(str::trim)
        .filter(|entry| entry.parse::<IpAddr>().is_ok() || entry.parse::<ipnet::IpNet>().is_ok())
        .map(str::to_string)
        .collect()
}

/// Whether `ip` is one of the list's addresses or networks.
pub fn trusted(list: &str, ip: IpAddr) -> bool {
    trusted_proxies(list).iter().any(|entry| {
        entry
            .parse::<IpAddr>()
            .is_ok_and(|address| address.to_canonical() == ip)
            || entry.parse::<ipnet::IpNet>().is_ok_and(|network| network.contains(&ip))
    })
}

/// Whether the header is the list kind the framework already reads.
pub fn is_forwarded_for(header: &str) -> bool {
    header.trim().eq_ignore_ascii_case("x-forwarded-for")
}

/// Notes once that requests come through a proxy while none is configured:
/// every visitor then shares the proxy's address, and so its rate limits.
#[middleware]
pub async fn warn_unread_forwarded_for(request: Request, next: Next) -> Response {
    static WARNED: std::sync::Once = std::sync::Once::new();
    if request.header("x-forwarded-for").is_some() {
        let peer = request.ip();
        WARNED.call_once(|| {
            tracing::warn!(
                "client ip: requests carry X-Forwarded-For but HTTP_PROXY_HEADER/HTTP_TRUSTED_PROXIES are unset: \
                 every visitor counts as the proxy's address ({peer}) for rate limits and the activity log"
            );
        });
    }
    next.run(request).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxies_are_matched_by_address_or_network_never_a_wildcard() {
        let ip: IpAddr = "10.1.2.3".parse().unwrap();
        assert!(trusted("10.0.0.0/8", ip));
        assert!(trusted("127.0.0.1, 10.1.2.3", ip));
        assert!(!trusted("*", ip));
        assert_eq!(trusted_proxies("*, 10.0.0.1, nope"), vec!["10.0.0.1".to_string()]);
        assert!(!trusted("192.168.0.0/16", ip));
        assert!(!trusted("", ip));
    }
}
