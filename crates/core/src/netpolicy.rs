//! Where plain `http://` may go (REQ-SEC-001, REQ-SEC-002).
//!
//! Audio, API keys and conversations must not cross the internet unencrypted, so the clients that carry them
//! (the language model, speech to text and text to speech, the model and voice lists, realtime voice) accept
//! plain `http://` only for this machine and the private network, such as a self-hosted Whisper server or a
//! local Ollama. This is the one place that says which hosts those are. Each client words its own refusal,
//! because what must not travel (audio, a key, a conversation) differs, but the decision is
//! [`crosses_internet_unencrypted`] for all of them.
//!
//! It is also the one definition of a private address ([`is_private_ip`]): the same set of addresses may receive
//! plain HTTP, may choose open mode and finish setup (REQ-CFG-020, REQ-CFG-021), and may be heard by local-network
//! discovery, so a peer that setup accepts (a laptop on Tailscale, say) is never refused as a plain-http model
//! server.
//!
//! Two outbound clients deliberately follow a different rule: the updater is stricter (https, or loopback for
//! its tests) and the MCP and HTTP-tool clients are looser (the administrator names the server and the tool).

use crate::transport::Endpoint;
use std::net::IpAddr;

/// Whether plain HTTP to this host stays on the local machine or private network.
#[must_use]
pub fn is_private_host(host: &str) -> bool {
    let h = host.trim_matches(['[', ']']);
    if h.eq_ignore_ascii_case("localhost") || h.to_ascii_lowercase().ends_with(".local") {
        return true;
    }
    h.parse::<IpAddr>().is_ok_and(is_private_ip)
}

/// Whether an address is loopback, private (RFC 1918, or unique-local for IPv6), link-local (`169.254.0.0/16`,
/// `fe80::/10`) or in the shared address space `100.64.0.0/10` (Tailscale and carrier-grade NAT). An IPv4 address
/// written as IPv4-mapped IPv6 (`::ffff:192.168.1.5`, as a dual-stack socket reports it) is judged as the IPv4
/// address. These are the addresses that plain HTTP may go to (REQ-SEC-001), that may choose open mode and finish
/// setup (REQ-CFG-020, REQ-CFG-021), and the only ones local-network discovery listens to.
#[must_use]
pub fn is_private_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => {
            let o = a.octets();
            a.is_loopback()
                || a.is_private()
                || a.is_link_local()
                || (o[0] == 100 && (o[1] & 0xc0) == 64)
        }
        IpAddr::V6(a) => {
            if let Some(v4) = a.to_ipv4_mapped() {
                return is_private_ip(IpAddr::V4(v4));
            }
            let first = a.segments()[0];
            // Unique-local is fc00::/7; link-local is fe80::/10 (no stable std helper on this toolchain).
            a.is_loopback() || (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80
        }
    }
}

/// Whether an address is link-local (`169.254.0.0/16`, `fe80::/10`, or the first as IPv4-mapped IPv6): where a cloud
/// metadata service answers. No outbound connection goes there ([`crate::transport::Connector::dial`]).
#[must_use]
pub fn is_link_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_link_local(),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => v4.is_link_local(),
            None => (v6.segments()[0] & 0xffc0) == 0xfe80,
        },
    }
}

/// Whether talking to `endpoint` would send plain text beyond the private network: no TLS and a host that is not
/// local. A client that carries a key, audio or a conversation refuses such an endpoint.
#[must_use]
pub fn crosses_internet_unencrypted(endpoint: &Endpoint) -> bool {
    !endpoint.tls && !is_private_host(&endpoint.host)
}

/// The refusal for a realtime voice address that would send the key and the voice over the internet in plain
/// text. Used when the address is saved, when the configuration file is read, and when a session connects.
pub const REALTIME_PLAIN_REFUSAL: &str =
    "the key and your voice must not cross the internet unencrypted; use wss://";

/// Check a realtime voice address against the rule of [`crosses_internet_unencrypted`], whether or not the build
/// can open a realtime session. Only `ws://` can fail: `wss://` is encrypted, and an address with another start
/// is the caller's to refuse.
///
/// # Errors
/// [`REALTIME_PLAIN_REFUSAL`] for plain `ws://` to a host beyond the private network.
pub fn check_realtime_url(url: &str) -> Result<(), String> {
    let Some(rest) = url.strip_prefix("ws://") else {
        return Ok(());
    };
    match Endpoint::parse(&format!("http://{rest}")) {
        Ok(ep) if crosses_internet_unencrypted(&ep) => Err(REALTIME_PLAIN_REFUSAL.into()),
        Ok(_) => Ok(()),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn req_sec_001_plain_ws_beyond_the_private_network_is_refused_at_check_time() {
        assert!(check_realtime_url("wss://api.openai.com/v1/realtime").is_ok());
        assert!(check_realtime_url("ws://192.168.1.9:8000/v1/realtime").is_ok());
        assert!(check_realtime_url("ws://localhost:8000").is_ok());
        assert_eq!(
            check_realtime_url("ws://api.openai.com/v1/realtime").unwrap_err(),
            REALTIME_PLAIN_REFUSAL
        );
        assert!(check_realtime_url("ws://8.8.8.8:9000").is_err());
    }

    #[test]
    fn only_plain_http_beyond_the_private_network_is_refused() {
        let refused = |u: &str| crosses_internet_unencrypted(&Endpoint::parse(u).unwrap());
        assert!(refused("http://api.openai.com/v1"));
        assert!(refused("http://8.8.8.8:9000"));
        assert!(!refused("https://api.openai.com/v1"));
        assert!(!refused("http://localhost:11434/v1"));
        assert!(!refused("http://192.168.1.9:9000/v1"));
        assert!(!refused("http://dot.local/v1"));
        // REQ-SEC-001: an Ollama reached over Tailscale is on the private network, as setup already treats it.
        assert!(!refused("http://100.101.102.103:11434/v1"));
        assert!(refused("http://100.128.0.1:11434/v1"));
    }

    // REQ-SEC-001, REQ-CFG-020, REQ-CFG-021: one rule for what is private, whoever asks. The shared address
    // space (100.64.0.0/10) counts, and an IPv4-mapped IPv6 address is judged by its IPv4 address.
    #[test]
    fn the_shared_space_and_mapped_private_addresses_are_private() {
        let private = |s: &str| is_private_ip(s.parse().unwrap());
        for ok in [
            "100.64.0.10",
            "100.127.255.1",
            "::ffff:192.168.0.5",
            "::ffff:100.64.1.2",
            "::ffff:127.0.0.1",
            "::ffff:169.254.1.1",
        ] {
            assert!(private(ok), "{ok}");
        }
        for bad in [
            "100.128.0.1",
            "100.63.0.1",
            "::ffff:8.8.8.8",
            "::ffff:100.128.0.1",
        ] {
            assert!(!private(bad), "{bad}");
        }
        assert!(is_private_host("100.64.0.1"));
        assert!(is_private_host("::ffff:192.168.1.5"));
    }

    // REQ-SEC-001: an IPv6 link-local address is on the private network, as an IPv4 one is.
    #[test]
    fn ipv6_link_local_is_private_and_its_neighbours_are_not() {
        let private = |s: &str| is_private_ip(s.parse().unwrap());
        for ok in [
            "fe80::1",
            "fe80::abcd:1",
            "febf::1",
            "169.254.1.1",
            "fd00::5",
            "::1",
        ] {
            assert!(private(ok), "{ok}");
        }
        // fec0::/10 (site-local, long deprecated), global unicast and IPv4-mapped public addresses stay public.
        for bad in ["fec0::1", "fe7f::1", "2001:db8::1", "::ffff:8.8.8.8"] {
            assert!(!private(bad), "{bad}");
        }
        // The host check used by callers that already hold a bare or bracketed host. (The URL parser in
        // `transport` rejects bracketed IPv6 hosts altogether, so no URL reaches this with one today.)
        assert!(is_private_host("fe80::1"));
        assert!(is_private_host("[fe80::1]"));
        assert!(!is_private_host("[fec0::1]"));
    }
}
