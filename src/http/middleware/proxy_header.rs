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

/// Whether `ip` is one of the comma-separated addresses or networks (`*` is
/// any proxy).
pub fn trusted(list: &str, ip: IpAddr) -> bool {
    list.split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .any(|entry| {
            entry == "*"
                || entry
                    .parse::<IpAddr>()
                    .is_ok_and(|address| address.to_canonical() == ip)
                || entry.parse::<ipnet::IpNet>().is_ok_and(|network| network.contains(&ip))
        })
}

/// Whether the header is the list kind the framework already reads.
pub fn is_forwarded_for(header: &str) -> bool {
    header.trim().is_empty() || header.trim().eq_ignore_ascii_case("x-forwarded-for")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxies_are_matched_by_address_network_or_any() {
        let ip: IpAddr = "10.1.2.3".parse().unwrap();
        assert!(trusted("10.0.0.0/8", ip));
        assert!(trusted("127.0.0.1, 10.1.2.3", ip));
        assert!(trusted("*", ip));
        assert!(!trusted("192.168.0.0/16", ip));
        assert!(!trusted("", ip));
    }
}
