//! Where extensions may connect to, for web requests and sockets alike: the addresses of the permission, what the user
//! answered, and what a name really leads to.

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use baton_core::Core;
use baton_core::extensions::ext_set_origin;
use baton_core::orchestra::Orchestra;
use baton_ext::origin::{self, ASK, DNS, TCP};
use serde_json::Value;
use tokio::time::Instant;
use url::{Host, Url};

use crate::ext::find_installed;
use crate::ext_ask::{Answer, Ask, Asker};

const DEFAULT_TIMEOUT_MS: u64 = 30_000;
const MIN_TIMEOUT_MS: u64 = 1;
const MAX_TIMEOUT_MS: u64 = 120_000;
const DENY_COOLDOWN: Duration = Duration::from_secs(10);

pub(crate) const TIMEOUT_ERROR: &str = mark!("The request timed out.");

/// Where one run of an extension may send web requests, or open sockets. Those are apart: an address of one is never
/// an address of the other (`tcp://`), so neither a pattern nor an answer counts for both.
pub(crate) struct Origins {
    /// The patterns of the permission, `ask` too.
    listed: Vec<String>,
    state: Arc<Mutex<OriginState>>,
    /// Held while the user is asked: one question at a time, and parallel requests ask once.
    ask_lock: Arc<tokio::sync::Mutex<()>>,
    /// Where the installed copy that runs comes from: what is always allowed is read and saved for that one only.
    source: Option<String>,
}

struct OriginState {
    /// See `InstalledExtension::origins`: origin -> whether private addresses are allowed.
    always: BTreeMap<String, bool>,
    /// Allowed until this run ends: origin -> whether private addresses are allowed.
    once: BTreeMap<String, bool>,
    /// How many `tcp://` targets were granted by SRV lookups in this run.
    srv_granted: usize,
    /// Recently denied origins -> cooldown deadline.
    denied: HashMap<String, Instant>,
}

impl Origins {
    /// With the patterns of the `http` permission.
    pub fn new(listed: Vec<String>, always: BTreeMap<String, bool>) -> Self {
        Self {
            listed,
            state: Arc::new(Mutex::new(OriginState {
                always,
                once: BTreeMap::new(),
                srv_granted: 0,
                denied: HashMap::new(),
            })),
            ask_lock: Arc::default(),
            source: None,
        }
    }

    /// Of the copy installed from `source`: what another window always allows counts here too.
    pub fn saved_for(mut self, source: &str) -> Self {
        self.source = Some(source.to_owned());
        self
    }

    /// Asked about again.
    pub fn forget(&self, origin: &str) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).always.remove(origin);
    }

    /// With those of the `socket` permission, which are written without `tcp://`.
    pub fn of_sockets(listed: &[String], always: BTreeMap<String, bool>) -> Self {
        let address = |pattern: &String| if pattern == ASK { pattern.clone() } else { format!("{TCP}{pattern}") };
        Self::new(listed.iter().map(address).collect(), always)
    }

    /// Grants `tcp://target:port` origins from an allowed SRV lookup for this run (public addresses only),
    /// capped at `per_lookup` for this call and `per_run` across the whole run.
    pub fn grant_srv_targets(&self, targets: &[String], per_lookup: usize, per_run: usize) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut granted_now = 0usize;
        for target in targets {
            if granted_now >= per_lookup || state.srv_granted >= per_run {
                break;
            }
            if !target.starts_with(TCP) || state.once.contains_key(target) {
                continue;
            }
            state.once.insert(target.clone(), false);
            granted_now += 1;
            state.srv_granted += 1;
        }
    }
}

pub(crate) trait Resolver: Send + Sync {
    fn lookup<'a>(
        &'a self,
        host: &'a str,
        port: u16,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<SocketAddr>, String>> + Send + 'a>>;
}

struct SystemResolver;

impl Resolver for SystemResolver {
    fn lookup<'a>(
        &'a self,
        host: &'a str,
        port: u16,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<SocketAddr>, String>> + Send + 'a>> {
        let host = host.to_owned();
        Box::pin(async move {
            let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), port))
                .await
                .map_err(|_| t!("Couldn't find the host address.").to_owned())?
                .collect();
            if addrs.is_empty() {
                return Err(t!("Couldn't find the host address.").to_owned());
            }
            Ok(addrs)
        })
    }
}

/// Checks where connections go. Nothing may connect but to what [`Net::check`] gave.
pub(crate) struct Net {
    core: Core,
    resolver: Arc<dyn Resolver>,
}

pub(crate) struct Checked {
    pub addrs: Vec<SocketAddr>,
    /// Whether any of them is of this computer or the user's own network.
    pub private: bool,
}

impl Net {
    pub fn new(core: Core) -> Self {
        Self { core, resolver: Arc::new(SystemResolver) }
    }

    #[cfg(test)]
    pub fn with_resolver(core: Core, resolver: Arc<dyn Resolver>) -> Self {
        Self { core, resolver }
    }

    /// The addresses `origin` leads to, once it is allowed to connect there; may ask the user. `host` and `port` are
    /// those of `origin`.
    pub async fn check(
        &self,
        origins: &Origins,
        asker: &Asker,
        budget: &mut Budget,
        origin: &str,
        host: Host<&str>,
        port: u16,
    ) -> Result<Checked, String> {
        if !can_ever_allow(origins, origin) {
            return Err(unlisted_origin_error(origin));
        }
        let addrs = match host {
            Host::Ipv4(ip) => vec![SocketAddr::new(IpAddr::V4(ip), port)],
            Host::Ipv6(ip) => vec![SocketAddr::new(IpAddr::V6(ip), port)],
            Host::Domain(name) => budget.run(self.resolver.lookup(name, port)).await?,
        };
        let private = addrs.iter().any(|addr| is_private_ip(addr.ip()));
        let own_port = self.core.try_state::<Orchestra>().map(|orchestra| orchestra.port());
        if addrs.iter().any(|addr| is_private_ip(addr.ip()) && Some(addr.port()) == own_port) {
            return Err(t!("Requests can't be sent to Baton's own port.").into());
        }
        authorize_origin(&self.core, origins, asker, origin, private).await?;
        Ok(Checked { addrs, private })
    }
}

/// The time a connection may take, without what the user takes to answer.
pub(crate) struct Budget {
    remaining: Duration,
}

impl Budget {
    pub fn new(total: Duration) -> Self {
        Self { remaining: total }
    }

    pub async fn run<T>(&mut self, fut: impl Future<Output = Result<T, String>>) -> Result<T, String> {
        if self.remaining.is_zero() {
            return Err(baton_i18n::text(TIMEOUT_ERROR).into());
        }
        let started = Instant::now();
        let outcome = tokio::time::timeout(self.remaining, fut).await;
        self.remaining = self.remaining.saturating_sub(started.elapsed());
        match outcome {
            Ok(res) => res,
            Err(_) => Err(baton_i18n::text(TIMEOUT_ERROR).into()),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Decision {
    Allow,
    Ask,
    Deny(String),
}

/// How `origin` is written in messages returned to extension scripts (never exposes `dns://`).
fn shown_origin(origin: &str) -> &str {
    origin.strip_prefix(DNS).unwrap_or(origin)
}

fn unlisted_origin_error(origin: &str) -> String {
    // As it is written in the permission.
    if let Some(address) = origin.strip_prefix(TCP) {
        t!("To connect to {address}, list it in the socket permission.", address)
    } else if let Some(host) = origin.strip_prefix(DNS) {
        t!("To look up {host}, list it in the socket permission.", host)
    } else {
        t!("To send requests to {origin}, list it in the http permission.", origin)
    }
}

pub(crate) fn parse_timeout(val: Option<&Value>) -> Result<Duration, String> {
    let ms = match val {
        None | Some(Value::Null) => DEFAULT_TIMEOUT_MS,
        Some(Value::Number(n)) => {
            if let Some(u) = n.as_u64() {
                u.clamp(MIN_TIMEOUT_MS, MAX_TIMEOUT_MS)
            } else if let Some(i) = n.as_i64() {
                i.clamp(MIN_TIMEOUT_MS as i64, MAX_TIMEOUT_MS as i64) as u64
            } else if let Some(f) = n.as_f64().filter(|f| f.is_finite()) {
                (f.round() as i64).clamp(MIN_TIMEOUT_MS as i64, MAX_TIMEOUT_MS as i64) as u64
            } else {
                return Err(t!("The timeout value isn't valid.").into());
            }
        }
        Some(_) => return Err(t!("The timeout value isn't valid.").into()),
    };
    Ok(Duration::from_millis(ms))
}

/// True for any IP address that is not globally routable.
fn is_private_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_private_v4(v4),
        IpAddr::V6(v6) => is_private_v6(v6),
    }
}

fn is_private_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    // 0.0.0.0/8 (unspecified / this network)
    a == 0
        // 10.0.0.0/8 (RFC 1918)
        || a == 10
        // 100.64.0.0/10 (CGNAT, RFC 6598)
        || (a == 100 && (b & 0xc0) == 64)
        // 127.0.0.0/8 (loopback)
        || a == 127
        // 169.254.0.0/16 (link-local)
        || (a == 169 && b == 254)
        // 172.16.0.0/12 (RFC 1918)
        || (a == 172 && (b & 0xf0) == 16)
        // 192.0.0.0/24 (IETF protocol assignments) & 192.0.2.0/24 (TEST-NET-1)
        || (a == 192 && b == 0 && (c == 0 || c == 2))
        // 192.88.99.0/24 (6to4 relay anycast, deprecated)
        || (a == 192 && b == 88 && c == 99)
        // 192.168.0.0/16 (RFC 1918)
        || (a == 192 && b == 168)
        // 198.18.0.0/15 (benchmarking, RFC 2544)
        || (a == 198 && (b == 18 || b == 19))
        // 198.51.100.0/24 (TEST-NET-2)
        || (a == 198 && b == 51 && c == 100)
        // 203.0.113.0/24 (TEST-NET-3)
        || (a == 203 && b == 0 && c == 113)
        // 224.0.0.0/4 (multicast) & 240.0.0.0/4 (reserved + 255.255.255.255 broadcast)
        || a >= 224
}

fn ipv4_from_segments(hi: u16, lo: u16) -> Ipv4Addr {
    Ipv4Addr::new((hi >> 8) as u8, hi as u8, (lo >> 8) as u8, lo as u8)
}

fn is_private_v6(ip: Ipv6Addr) -> bool {
    let seg = ip.segments();

    // IPv4-mapped ::ffff:0:0/96
    if seg[0..6] == [0, 0, 0, 0, 0, 0xffff] {
        return is_private_v4(ipv4_from_segments(seg[6], seg[7]));
    }
    // NAT64 well-known prefix 64:ff9b::/96
    if seg[0..6] == [0x0064, 0xff9b, 0, 0, 0, 0] {
        return is_private_v4(ipv4_from_segments(seg[6], seg[7]));
    }
    // Outside 2000::/3 global unicast (covers ::, ::1, IPv4-compatible ::/96, ULA fc00::/7, link-local fe80::/10,
    // site-local fec0::/10, multicast ff00::/8, 100::/64 discard, 64:ff9b:1::/48 local NAT64, and reserved space).
    if (seg[0] & 0xe000) != 0x2000 {
        return true;
    }
    // 6to4 2002::/16 embeds an IPv4 address in segments 1 and 2.
    if seg[0] == 0x2002 {
        return is_private_v4(ipv4_from_segments(seg[1], seg[2]));
    }
    // 2001::/23 IETF protocol assignments (Teredo 2001::/32, benchmarking 2001:2::/48, ORCHID)
    if seg[0] == 0x2001 && seg[1] < 0x0200 {
        return true;
    }
    // Documentation: 2001:db8::/32 (RFC 3849) and 3fff::/20 (RFC 9637)
    if (seg[0] == 0x2001 && seg[1] == 0x0db8) || (seg[0] == 0x3fff && seg[1] < 0x1000) {
        return true;
    }
    false
}

/// Whether a listed pattern explicitly names localhost, `*.localhost`-like, or a private IP literal.
fn pattern_allows_private(pattern: &str) -> bool {
    let base = pattern.strip_suffix(":*").unwrap_or(pattern);
    let Some((_, rest)) = base.split_once("://") else {
        return false;
    };
    let host_part = rest.strip_prefix("*.").unwrap_or(rest);
    // As a web address whatever it is: in others the parser doesn't tell IP addresses from names.
    let Ok(url) = Url::parse(&format!("http://{host_part}")) else {
        return false;
    };
    match url.host() {
        Some(Host::Domain(name)) => {
            let lower = name.to_ascii_lowercase();
            lower == "localhost" || lower.ends_with(".localhost")
        }
        Some(Host::Ipv4(ip)) => is_private_ip(IpAddr::V4(ip)),
        Some(Host::Ipv6(ip)) => is_private_ip(IpAddr::V6(ip)),
        None => false,
    }
}

/// Whether `pattern` from `listed` covers `origin`. A `tcp://host:port` socket pattern also covers `dns://host`
/// regardless of port; `http(s)://` patterns never cover `dns://` or `tcp://`.
fn pattern_matches(pattern: &str, origin: &str) -> bool {
    if origin.starts_with(DNS) {
        let Some((host, _port)) = pattern.strip_prefix(TCP).and_then(|rest| rest.rsplit_once(':')) else {
            return false;
        };
        return origin::matches(&format!("{DNS}{host}"), origin);
    }
    origin::matches(pattern, origin)
}

/// False when no pattern, no `ask`, and no SRV-granted target could ever permit `origin` (checked before DNS to avoid leaks).
fn can_ever_allow(origins: &Origins, origin: &str) -> bool {
    if origins.listed.iter().any(|p| p == ASK || pattern_matches(p, origin)) {
        return true;
    }
    origin.starts_with(TCP)
        && origins.state.lock().unwrap_or_else(|e| e.into_inner()).once.contains_key(origin)
}

fn decide_access(listed: &[String], state: &OriginState, origin: &str, private: bool, now: Instant) -> Decision {
    let matched: Vec<&str> = listed
        .iter()
        .map(String::as_str)
        .filter(|&p| p != ASK && pattern_matches(p, origin))
        .collect();
    if !matched.is_empty() {
        if !private || matched.iter().any(|p| pattern_allows_private(p)) {
            return Decision::Allow;
        }
        return Decision::Deny(t!("The request was refused because {origin} points to this computer or a local network.", origin));
    }

    let has_ask = listed.iter().any(|p| p == ASK);

    // Targets granted by an allowed SRV lookup work for `socket.connect` even without `ask` or a matching pattern,
    // but only for public addresses.
    if origin.starts_with(TCP)
        && let Some(&allow_private) = state.once.get(origin)
    {
        if !private || allow_private {
            return Decision::Allow;
        }
        if !has_ask {
            return Decision::Deny(t!("The request was refused because {origin} points to this computer or a local network.", origin));
        }
    }

    if !has_ask {
        return Decision::Deny(unlisted_origin_error(origin));
    }

    let always_ok = state.always.get(origin).is_some_and(|&allow_private| !private || allow_private);
    let once_ok = state.once.get(origin).is_some_and(|&allow_private| !private || allow_private);
    if always_ok || once_ok {
        return Decision::Allow;
    }

    if state.denied.get(origin).is_some_and(|&until| now < until) {
        let shown = shown_origin(origin);
        return Decision::Deny(t!("Requests to {origin} are being refused. Try again in a moment.", origin = shown));
    }

    Decision::Ask
}

pub(crate) async fn authorize_origin(
    core: &Core,
    origins: &Origins,
    asker: &Asker,
    origin: &str,
    private: bool,
) -> Result<(), String> {
    let fast = {
        let state = origins.state.lock().unwrap_or_else(|e| e.into_inner());
        decide_access(&origins.listed, &state, origin, private, Instant::now())
    };
    match fast {
        Decision::Allow => return Ok(()),
        Decision::Deny(err) => return Err(err),
        Decision::Ask => {}
    }

    let guard = origins.ask_lock.clone().lock_owned().await;
    // Another window may have been told to always allow it since this run started.
    if let Some(source) = &origins.source
        && let Some(private) = saved_origins(core, &asker.ext, source).await.and_then(|saved| saved.get(origin).copied())
    {
        let mut state = origins.state.lock().unwrap_or_else(|e| e.into_inner());
        *state.always.entry(origin.to_owned()).or_default() |= private;
    }
    let rechecked = {
        let state = origins.state.lock().unwrap_or_else(|e| e.into_inner());
        decide_access(&origins.listed, &state, origin, private, Instant::now())
    };
    match rechecked {
        Decision::Allow => return Ok(()),
        Decision::Deny(err) => return Err(err),
        Decision::Ask => {}
    }

    // On its own, as the extension may cancel the request meanwhile: the question stays in the window, so its answer
    // has to count, and no other may be asked before. Otherwise an extension could ask again and again.
    let (core, ext, state, asker) = (core.clone(), asker.ext.clone(), origins.state.clone(), asker.clone());
    let (origin, source) = (origin.to_owned(), origins.source.clone());
    let asked = tokio::spawn(async move {
        let _guard = guard;
        ask_origin(&core, ext, source, &state, &asker, origin, private).await
    });
    asked.await.unwrap_or_else(|_| Err(t!("Couldn't handle the request.").into()))
}

/// See `InstalledExtension::origins`; `None` when the copy from `source` isn't the installed one.
async fn saved_origins(core: &Core, ext: &str, source: &str) -> Option<BTreeMap<String, bool>> {
    let entry = find_installed(core, ext).await.ok()?;
    (entry.source == source).then_some(entry.origins)
}

/// Asks the user about `origin` and keeps the answer.
async fn ask_origin(
    core: &Core,
    ext: String,
    source: Option<String>,
    state: &Mutex<OriginState>,
    asker: &Asker,
    origin: String,
    private: bool,
) -> Result<(), String> {
    let answer = asker.ask(Ask::Origin { origin: origin.clone(), private }).await;
    let always = {
        let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
        let allowed = match answer {
            Answer::Once => &mut state.once,
            Answer::Always => &mut state.always,
            Answer::Deny | Answer::Secret(_) | Answer::Key(_) | Answer::Path(_) => {
                state.denied.insert(origin.clone(), Instant::now() + DENY_COOLDOWN);
                let shown = shown_origin(&origin);
                return Err(t!("The user denied the request to {origin}.", origin = shown));
            }
        };
        // Asked again only for more than before, so `private` is never less than what is there.
        allowed.insert(origin.clone(), private);
        matches!(answer, Answer::Always)
    };
    // Never for a copy from elsewhere that was installed meanwhile.
    let same = match &source {
        Some(source) => saved_origins(core, &ext, source).await.is_some(),
        None => true,
    };
    if always && same && let Err(error) = ext_set_origin(core, ext.clone(), origin, Some(private)).await {
        eprintln!("[ext-net] could not save an allowed origin of {ext}: {}", error.message);
    }
    Ok(())
}

#[cfg(test)]
#[path = "ext_net_tests.rs"]
pub(crate) mod tests;
