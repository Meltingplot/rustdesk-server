//! Decides whether a proxy header may name the client address.
//!
//! The WebSocket ports of hbbs and hbbr sit behind a reverse proxy that passes the client address
//! in `X-Real-IP` or `X-Forwarded-For`. hbbs counts that address in rate limiting and in the
//! registration check, so a header from anyone else must not be believed.

use hbb_common::log;
use ipnetwork::IpNetwork;
use once_cell::sync::Lazy;
use std::net::IpAddr;

/// Networks a reverse proxy connects from. Set with `TRUSTED_PROXIES`, a comma separated list of
/// addresses or networks. Without it only loopback is trusted.
pub(crate) static TRUSTED_PROXIES: Lazy<TrustedProxies> = Lazy::new(|| {
    let proxies = TrustedProxies::parse(&crate::common::get_arg("TRUSTED_PROXIES"));
    log::info!("TRUSTED_PROXIES={:?}", proxies.0);
    proxies
});

pub(crate) struct TrustedProxies(Vec<IpNetwork>);

impl TrustedProxies {
    pub(crate) fn parse(arg: &str) -> Self {
        if arg.trim().is_empty() {
            return Self(
                ["127.0.0.0/8", "::1/128"]
                    .iter()
                    .filter_map(|x| x.parse().ok())
                    .collect(),
            );
        }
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

    /// The client address named in `header`, if `peer` is a trusted proxy and the header holds
    /// one address. `None` means the caller keeps the address of the connection itself.
    pub(crate) fn client_ip(&self, peer: IpAddr, header: Option<&str>) -> Option<IpAddr> {
        if !self.contains(peer) {
            return None;
        }
        header?.trim().parse().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn only_loopback_is_trusted_by_default() {
        let proxies = TrustedProxies::parse("");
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
        assert_eq!(proxies.client_ip(ip("198.51.100.4"), Some("203.0.113.7")), None);
        assert_eq!(proxies.client_ip(ip("::ffff:198.51.100.4"), Some("203.0.113.7")), None);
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
        assert_eq!(proxies.client_ip(ip("127.0.0.1"), Some("203.0.113.7")), None);
        assert_eq!(proxies.client_ip(ip("172.19.0.3"), Some("203.0.113.7")), None);
    }

    #[test]
    fn invalid_entries_trust_nobody() {
        let proxies = TrustedProxies::parse("not-an-address");
        assert_eq!(proxies.client_ip(ip("127.0.0.1"), Some("203.0.113.7")), None);
    }

    #[test]
    fn a_header_that_is_not_one_address_is_ignored() {
        let proxies = TrustedProxies::parse("");
        let proxy = ip("127.0.0.1");
        assert_eq!(proxies.client_ip(proxy, None), None);
        assert_eq!(proxies.client_ip(proxy, Some("")), None);
        assert_eq!(proxies.client_ip(proxy, Some("203.0.113.7, 10.0.0.1")), None);
        assert_eq!(proxies.client_ip(proxy, Some("example.com")), None);
        assert_eq!(proxies.client_ip(proxy, Some(" 203.0.113.7 ")), Some(ip("203.0.113.7")));
    }
}
