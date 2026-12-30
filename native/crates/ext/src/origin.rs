//! Origins (`https://api.github.com`, with the port unless it is the usual one) and the patterns of the `http` permission.
//!
//! Those of the `socket` permission are `db.example.com:5432` in the same way. Wherever both kinds can be, an address of
//! a socket is written `tcp://db.example.com:5432`, always with its port ([`address_of`]).
//!
//! A pattern is an origin, `https://*.example.com` for every name below `example.com` (not itself), or with `:*` for
//! every port.

use url::{Host, Url};

/// In place of a pattern: requests may go anywhere, but the user is asked about each new origin.
pub const ASK: &str = "ask";

/// The origin of an address that requests may go to: `http` and `https` only.
pub fn origin_of(url: &Url) -> Option<String> {
    let host = url.host_str().filter(|host| !host.is_empty())?;
    let port = url.port().map(|port| format!(":{port}")).unwrap_or_default();
    matches!(url.scheme(), "http" | "https").then(|| format!("{}://{host}{port}", url.scheme()))
}

/// Whether it is written as a pattern has to be; anything unusual (upper case, `/` at the end) is refused, so that
/// what the user is shown is what is compared.
pub fn is_pattern(text: &str) -> bool {
    let (origin, any_port) = split_port(text);
    let Some((scheme, host)) = origin.split_once("://") else { return false };
    let below = host.strip_prefix("*.");
    let plain = format!("{scheme}://{}", below.unwrap_or(host));
    if plain.contains('*') {
        return false;
    }
    let Ok(url) = Url::parse(&plain) else { return false };
    let named = matches!(url.host(), Some(Host::Domain(name)) if name.contains('.'));
    origin_of(&url).as_deref() == Some(&plain) && !(any_port && url.port().is_some()) && (below.is_none() || named)
}

/// Before the address of a socket where it stands among origins.
pub const TCP: &str = "tcp://";

/// Before a host name looked up with DNS where it stands among origins.
pub const DNS: &str = "dns://";

/// The address of a socket, written in the one way that is compared and shown.
pub fn address_of(host: &str, port: u16) -> Option<String> {
    let host = if host.contains(':') && !host.starts_with('[') { format!("[{host}]") } else { host.to_owned() };
    // Nothing but a host, which the parser would take apart.
    if port == 0 || host.contains(['/', '\\', '?', '#', '@', '%']) || host.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let url = Url::parse(&format!("http://{host}")).ok().filter(|url| url.port().is_none())?;
    let host = url.host_str().filter(|host| !host.is_empty() && !host.contains('*'))?;
    Some(format!("{TCP}{host}:{port}"))
}

/// Like [`is_pattern`], for sockets: `host:port`, `*.example.com:5432`, `localhost:*`.
pub fn is_address_pattern(text: &str) -> bool {
    let Some((host, port)) = text.rsplit_once(':') else { return false };
    let below = host.strip_prefix("*.");
    let host = below.unwrap_or(host);
    let number = if port == "*" { Some(1) } else { port.parse().ok().filter(|number: &u16| number.to_string() == port) };
    let Some(address) = number.and_then(|number| address_of(host, number)) else { return false };
    let named = host.contains('.') && !matches!(Url::parse(&format!("http://{host}")).map(|url| matches!(url.host(), Some(Host::Domain(_)))), Ok(false));
    address.strip_prefix(TCP).and_then(|rest| rest.rsplit_once(':')).is_some_and(|(written, _)| written == host) && (below.is_none() || named)
}

/// `origin` as [`origin_of`] gives it, or [`address_of`] with [`TCP`] before the pattern too.
pub fn matches(pattern: &str, origin: &str) -> bool {
    let (pattern, any_port) = split_port(pattern);
    let origin = if any_port { without_port(origin) } else { origin };
    match pattern.split_once("://*.") {
        None => pattern == origin,
        Some((scheme, parent)) => {
            let name = origin.strip_prefix(scheme).and_then(|rest| rest.strip_prefix("://"));
            let below = name.and_then(|name| name.strip_suffix(parent)).and_then(|rest| rest.strip_suffix('.'));
            below.is_some_and(|name| !name.is_empty())
        }
    }
}

fn split_port(pattern: &str) -> (&str, bool) {
    pattern.strip_suffix(":*").map_or((pattern, false), |rest| (rest, true))
}

fn without_port(origin: &str) -> &str {
    let host = origin.find("://").map_or(0, |at| at + 3);
    // Not a colon of an IPv6 address.
    match origin.rfind(':') {
        Some(at) if at >= host && !origin[at..].contains(']') => &origin[..at],
        _ => origin,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origins_are_of_web_addresses() {
        let of = |text: &str| origin_of(&Url::parse(text).unwrap());
        assert_eq!(of("https://user:pw@API.github.com:443/x?y#z").as_deref(), Some("https://api.github.com"));
        assert_eq!(of("http://localhost:3000/").as_deref(), Some("http://localhost:3000"));
        assert_eq!(of("http://[::1]:80/").as_deref(), Some("http://[::1]"));
        assert_eq!((of("file:///etc/passwd"), of("ftp://a.b/"), of("data:,x")), (None, None, None));
    }

    #[test]
    fn patterns_are_checked() {
        for right in ["https://api.github.com", "http://localhost:*", "http://localhost:3000", "https://*.example.com", "https://*.a.b:*", "http://[::1]:*"] {
            assert!(is_pattern(right), "{right}");
        }
        for wrong in [
            "", "*", "https://*", "https://*.com", "https://*.*.com", "https://a.*.com", "https://a.b/", "https://a.b/x", "https://A.b",
            "https://a.b:443", "https://a.b:1:*", "https://u@a.b", "ftp://a.b", "a.b", "https://a.b?x", "https://*.127.0.0.1", "http://127.1", "https://a.b ",
        ] {
            assert!(!is_pattern(wrong), "{wrong}");
        }
    }

    #[test]
    fn addresses_of_sockets_are_written_in_one_way() {
        assert_eq!(address_of("DB.example.com", 5432).as_deref(), Some("tcp://db.example.com:5432"));
        assert_eq!(address_of("::1", 80).as_deref(), Some("tcp://[::1]:80"));
        assert_eq!(address_of("127.1", 443).as_deref(), Some("tcp://127.0.0.1:443"));
        for wrong in ["", "a.b/x", "u@a.b", "a.b:1", "a b", "*.a.b", "a%2eb", "a.b?x", "a.b#x"] {
            assert_eq!(address_of(wrong, 1), None, "{wrong}");
        }
        assert_eq!(address_of("a.b", 0), None);
        for right in ["db.example.com:5432", "localhost:*", "*.example.com:5432", "*.a.b:*", "[::1]:5432", "127.0.0.1:80"] {
            assert!(is_address_pattern(right), "{right}");
        }
        for wrong in ["", "ask", "a.b", "*:1", "*:*", "*.com:1", "*.127.0.0.1:1", "A.b:1", "a.b:0", "a.b:01", "a.b:70000", "a.b:", "tcp://a.b:1", "a.b:1/", "::1:1", "127.1:1"] {
            assert!(!is_address_pattern(wrong), "{wrong}");
        }
        for (pattern, address, matching) in [
            ("tcp://a.b:1", "tcp://a.b:1", true),
            ("tcp://*.a.b:1", "tcp://x.a.b:1", true),
            ("tcp://localhost:*", "tcp://localhost:80", true),
            ("tcp://[::1]:*", "tcp://[::1]:80", true),
            ("tcp://a.b:1", "tcp://a.b:2", false),
            ("tcp://*.a.b:1", "tcp://a.b:1", false),
            ("tcp://a.b:80", "http://a.b", false),
        ] {
            assert_eq!(matches(pattern, address), matching, "{pattern} {address}");
        }
    }

    #[test]
    fn patterns_match_only_what_they_say() {
        for (pattern, origin) in [
            ("https://a.b", "https://a.b"),
            ("https://*.a.b", "https://x.a.b"),
            ("https://*.a.b", "https://x.y.a.b"),
            ("https://*.a.b:*", "https://x.a.b:8443"),
            ("http://localhost:*", "http://localhost"),
            ("http://localhost:*", "http://localhost:3000"),
            ("http://[::1]:*", "http://[::1]"),
            ("http://[::1]:*", "http://[::1]:3000"),
        ] {
            assert!(matches(pattern, origin), "{pattern} {origin}");
        }
        for (pattern, origin) in [
            ("https://a.b", "http://a.b"),
            ("https://a.b", "https://a.b:8443"),
            ("https://a.b", "https://a.b.evil.com"),
            ("https://*.a.b", "https://a.b"),
            ("https://*.a.b", "https://xa.b"),
            ("https://*.a.b", "https://x.a.b:8443"),
            ("https://*.a.b", "http://x.a.b"),
            ("ask", "https://a.b"),
        ] {
            assert!(!matches(pattern, origin), "{pattern} {origin}");
        }
    }
}
