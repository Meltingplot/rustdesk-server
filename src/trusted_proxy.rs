//! Decides whether a proxy header may name the client address.
//!
//! The WebSocket ports of hbbs and hbbr sit behind a reverse proxy that passes the client address
//! in a header. hbbs counts that address in rate limiting and in the registration check, so a
//! header from anyone else must not be believed.
//!
//! Only one header is read, `X-Real-IP` unless `REAL_IP_HEADER` names another. A proxy sets one
//! header and may pass any other through as the client sent it, so reading a second one as a
//! fallback would let the client choose its address.

use hbb_common::log;
use ipnetwork::IpNetwork;
use once_cell::sync::Lazy;
use std::net::{IpAddr, SocketAddr};
use tokio_tungstenite::tungstenite::{
    handshake::server::{ErrorResponse, Request},
    http::StatusCode,
};

/// The header the reverse proxy names the client address in. Set with `REAL_IP_HEADER`.
static REAL_IP_HEADER: Lazy<String> = Lazy::new(|| {
    let name = crate::common::get_arg("REAL_IP_HEADER");
    let name = if name.trim().is_empty() { "X-Real-IP" } else { name.trim() };
    log::info!("REAL_IP_HEADER={name}");
    name.to_owned()
});

/// The address a WebSocket connection from `peer` counts under: `peer` itself, or the client a
/// trusted proxy names. A connection of a trusted proxy that names no client is refused, because
/// counting it under the address of the proxy would put all clients under one address.
pub(crate) fn client_addr(peer: SocketAddr, req: &Request) -> Result<SocketAddr, ErrorResponse> {
    // The proxy writes last, also when the header comes in more than one line.
    let header = req
        .headers()
        .get_all(REAL_IP_HEADER.as_str())
        .iter()
        .last()
        .and_then(|value| value.to_str().ok());
    match TRUSTED_PROXIES.client_ip(peer.ip(), header) {
        Some(ip) => {
            if header.is_some() && !TRUSTED_PROXIES.contains(peer.ip()) {
                // Either someone tries to choose an address, or the proxy is not configured.
                log::warn!(
                    "Ignoring {} from {peer}; a reverse proxy must be named in TRUSTED_PROXIES",
                    REAL_IP_HEADER.as_str()
                );
            }
            Ok(SocketAddr::new(ip, peer.port()))
        }
        None => {
            log::warn!(
                "Refused connection of proxy {peer}: no client address in {}",
                REAL_IP_HEADER.as_str()
            );
            let mut response = ErrorResponse::new(None);
            *response.status_mut() = StatusCode::BAD_REQUEST;
            Err(response)
        }
    }
}

/// Networks a reverse proxy connects from. Set with `TRUSTED_PROXIES`, a comma separated list of
/// addresses or networks. Without it nobody is trusted and no header is believed.
pub(crate) static TRUSTED_PROXIES: Lazy<TrustedProxies> = Lazy::new(|| {
    let proxies = TrustedProxies::parse(&crate::common::get_arg("TRUSTED_PROXIES"));
    log::info!("TRUSTED_PROXIES={:?}", proxies.0);
    proxies
});

pub(crate) struct TrustedProxies(Vec<IpNetwork>);

impl TrustedProxies {
    pub(crate) fn parse(arg: &str) -> Self {
        // An entry that does not parse is left out, which trusts less rather than more.
        Self(
            arg.split(',')
                .map(str::trim)
                .filter(|x| !x.is_empty())
                .filter_map(|x| match x.parse() {
                    Ok(network) => Some(network),
                    Err(err) => {
                        log::error!("Ignoring TRUSTED_PROXIES entry {x:?}: {err}");
                        None
                    }
                })
                .collect(),
        )
    }

    fn contains(&self, ip: IpAddr) -> bool {
        // A dual-stack listener reports an IPv4 peer as an IPv4-mapped IPv6 address.
        let ip = match ip {
            IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(ip),
            v4 => v4,
        };
        self.0.iter().any(|network| network.contains(ip))
    }

    /// The address a connection from `peer` counts under. Anyone but a trusted proxy counts
    /// under its own address, whatever the header says. A trusted proxy counts under the last
    /// address in `header`, the one it added itself; `None` if there is none.
    fn client_ip(&self, peer: IpAddr, header: Option<&str>) -> Option<IpAddr> {
        if !self.contains(peer) {
            return Some(peer);
        }
        header?.rsplit(',').next()?.trim().parse().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn nobody_is_trusted_by_default() {
        let proxies = TrustedProxies::parse("");
        for peer in ["127.0.0.1", "::1", "198.51.100.4"] {
            assert_eq!(proxies.client_ip(ip(peer), Some("203.0.113.7")), Some(ip(peer)));
            assert_eq!(proxies.client_ip(ip(peer), None), Some(ip(peer)));
        }
    }

    #[test]
    fn a_trusted_proxy_names_the_client() {
        let proxies = TrustedProxies::parse("127.0.0.0/8, ::1");
        assert_eq!(
            proxies.client_ip(ip("127.0.0.1"), Some("203.0.113.7")),
            Some(ip("203.0.113.7"))
        );
        assert_eq!(
            proxies.client_ip(ip("::1"), Some("203.0.113.7")),
            Some(ip("203.0.113.7"))
        );
        assert_eq!(
            proxies.client_ip(ip("::ffff:127.0.0.1"), Some("203.0.113.7")),
            Some(ip("203.0.113.7"))
        );
        assert_eq!(
            proxies.client_ip(ip("198.51.100.4"), Some("203.0.113.7")),
            Some(ip("198.51.100.4"))
        );
        assert_eq!(
            proxies.client_ip(ip("::ffff:198.51.100.4"), Some("203.0.113.7")),
            Some(ip("::ffff:198.51.100.4"))
        );
    }

    #[test]
    fn a_configured_list_replaces_the_default() {
        let proxies = TrustedProxies::parse("172.18.0.0/16, 2001:db8::5");
        assert_eq!(
            proxies.client_ip(ip("172.18.0.3"), Some("203.0.113.7")),
            Some(ip("203.0.113.7"))
        );
        assert_eq!(
            proxies.client_ip(ip("::ffff:172.18.0.3"), Some("203.0.113.7")),
            Some(ip("203.0.113.7"))
        );
        assert_eq!(
            proxies.client_ip(ip("2001:db8::5"), Some("2001:db8::99")),
            Some(ip("2001:db8::99"))
        );
        assert_eq!(
            proxies.client_ip(ip("127.0.0.1"), Some("203.0.113.7")),
            Some(ip("127.0.0.1"))
        );
        assert_eq!(
            proxies.client_ip(ip("172.19.0.3"), Some("203.0.113.7")),
            Some(ip("172.19.0.3"))
        );
    }

    #[test]
    fn invalid_entries_trust_nobody() {
        let proxies = TrustedProxies::parse("not-an-address");
        assert_eq!(
            proxies.client_ip(ip("127.0.0.1"), Some("203.0.113.7")),
            Some(ip("127.0.0.1"))
        );
    }

    #[test]
    fn a_proxy_that_names_no_client_is_refused() {
        let proxies = TrustedProxies::parse("127.0.0.1");
        let proxy = ip("127.0.0.1");
        assert_eq!(proxies.client_ip(proxy, None), None);
        assert_eq!(proxies.client_ip(proxy, Some("")), None);
        assert_eq!(proxies.client_ip(proxy, Some("example.com")), None);
        assert_eq!(proxies.client_ip(proxy, Some("203.0.113.7,")), None);
        assert_eq!(proxies.client_ip(proxy, Some(" 203.0.113.7 ")), Some(ip("203.0.113.7")));
    }

    #[test]
    fn only_the_entry_the_proxy_added_counts() {
        let proxies = TrustedProxies::parse("127.0.0.1");
        let proxy = ip("127.0.0.1");
        // The client sent "10.0.0.1", the proxy appended the address it saw.
        assert_eq!(
            proxies.client_ip(proxy, Some("10.0.0.1, 203.0.113.7")),
            Some(ip("203.0.113.7"))
        );
        assert_eq!(
            proxies.client_ip(proxy, Some("127.0.0.1,10.0.0.1 , 2001:db8::99")),
            Some(ip("2001:db8::99"))
        );
    }
}
