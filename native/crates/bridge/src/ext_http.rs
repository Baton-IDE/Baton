//! Web requests of extensions.

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use baton_core::Core;
use baton_core::extensions::{ext_set_origin, install_tls_provider};
use baton_core::orchestra::Orchestra;
use baton_ext::origin::{self, ASK, origin_of};
use reqwest::Method;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, LOCATION, USER_AGENT};
use serde_json::{Value, json};
use tokio::time::Instant;
use url::{Host, Url};

use crate::ext_ask::{Answer, Ask, Asker, Secret};
use crate::ext_secrets::{Owner, Secrets};

const MAX_METHOD_LEN: usize = 20;
const MAX_HEADERS: usize = 100;
const MAX_HEADERS_BYTES: usize = 64 * 1024;
const MAX_BODY_BYTES: usize = 5 * 1024 * 1024;
const MAX_REDIRECTS: usize = 10;
const DEFAULT_TIMEOUT_MS: u64 = 30_000;
const MIN_TIMEOUT_MS: u64 = 1;
const MAX_TIMEOUT_MS: u64 = 120_000;
const DENY_COOLDOWN: Duration = Duration::from_secs(10);
const DEFAULT_USER_AGENT: &str = "Baton-extension";

const SECRET_PREFIX: &str = "{{secret:";
const SECRET_SUFFIX: &str = "}}";

const TIMEOUT_ERROR: &str = "요청 시간이 초과됐어요.";
const RESPONSE_TOO_LARGE_ERROR: &str = "응답 본문이 5 MB를 넘어요.";

/// Where one run of an extension may send requests.
pub(crate) struct Origins {
    /// The patterns of the permission, `ask` too.
    listed: Vec<String>,
    state: Arc<Mutex<OriginState>>,
    /// Held while the user is asked: one question at a time, and parallel requests ask once.
    ask_lock: Arc<tokio::sync::Mutex<()>>,
}

struct OriginState {
    /// See `InstalledExtension::origins`: origin -> whether private addresses are allowed.
    always: BTreeMap<String, bool>,
    /// Allowed until this run ends: origin -> whether private addresses are allowed.
    once: BTreeMap<String, bool>,
    /// Recently denied origins -> cooldown deadline.
    denied: HashMap<String, Instant>,
}

impl Origins {
    pub fn new(listed: Vec<String>, always: BTreeMap<String, bool>) -> Self {
        Self {
            listed,
            state: Arc::new(Mutex::new(OriginState { always, once: BTreeMap::new(), denied: HashMap::new() })),
            ask_lock: Arc::default(),
        }
    }
}

trait Resolver: Send + Sync {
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
                .map_err(|_| "호스트 주소를 찾지 못했어요.".to_owned())?
                .collect();
            if addrs.is_empty() {
                return Err("호스트 주소를 찾지 못했어요.".to_owned());
            }
            Ok(addrs)
        })
    }
}

trait SecretLookup: Send + Sync {
    fn for_origin<'a>(
        &'a self,
        owner: &'a Owner,
        asker: &'a Asker,
        name: &'a str,
        origin: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Secret, String>> + Send + 'a>>;
}

impl SecretLookup for Secrets {
    fn for_origin<'a>(
        &'a self,
        owner: &'a Owner,
        asker: &'a Asker,
        name: &'a str,
        origin: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Secret, String>> + Send + 'a>> {
        Box::pin(Secrets::for_origin(self, owner, asker, name, origin))
    }
}

pub(crate) struct Http {
    core: Core,
    secrets: Arc<dyn SecretLookup>,
    resolver: Arc<dyn Resolver>,
}

impl Http {
    pub fn new(core: Core, secrets: Arc<Secrets>) -> Self {
        Self { core, secrets, resolver: Arc::new(SystemResolver) }
    }

    #[cfg(test)]
    fn with_test_deps(core: Core, secrets: Arc<dyn SecretLookup>, resolver: Arc<dyn Resolver>) -> Self {
        Self { core, secrets, resolver }
    }

    /// Dropped when the extension cancels the request or stops.
    pub async fn fetch(
        &self,
        owner: &Owner,
        origins: &Origins,
        asker: &Asker,
        params: &Value,
    ) -> Result<Value, String> {
        let mut req = parse_request(params)?;
        let mut budget = Budget::new(req.timeout);
        let first_origin = req.origin.clone();
        let mut secrets_expanded = false;
        let mut redirects = 0usize;

        loop {
            if !can_ever_allow(&origins.listed, &req.origin) {
                return Err(unlisted_origin_error(&req.origin));
            }

            let addrs = budget.run(resolve_url(&*self.resolver, &req.url)).await?;
            let private = addrs.iter().any(|addr| is_private_ip(addr.ip()));

            if let Some(mcp_port) = self.mcp_port()
                && addrs.iter().any(|addr| is_private_ip(addr.ip()) && addr.port() == mcp_port)
            {
                return Err("Baton 내부 포트에는 요청을 보낼 수 없어요.".into());
            }

            authorize_origin(&self.core, owner, origins, asker, &req.origin, private).await?;

            // Expand secret templates once, just before the first hop is sent.
            if !secrets_expanded {
                expand_request_secrets(&*self.secrets, owner, asker, &first_origin, &mut req.headers).await?;
                secrets_expanded = true;
            }

            let header_map = build_header_map(&req.headers)?;
            let client = build_hop_client(&req.url, &addrs, private)?;

            let mut builder = client.request(req.method.clone(), req.url.clone()).headers(header_map);
            if let Some(body) = &req.body {
                builder = builder.body(body.clone());
            }

            let resp = budget
                .run(async { builder.send().await.map_err(describe_reqwest_error) })
                .await?;

            let status = resp.status();

            if is_redirect_status(status.as_u16()) {
                match (req.redirect, resp.headers().get(LOCATION)) {
                    (RedirectMode::Error, _) => {
                        return Err("리디렉션을 따라가지 않도록 설정돼 있어요.".into());
                    }
                    (RedirectMode::Follow, Some(location)) => {
                        if redirects >= MAX_REDIRECTS {
                            return Err("리디렉션이 너무 많아요.".into());
                        }
                        let location =
                            location.to_str().map_err(|_| "리디렉션 주소가 올바르지 않아요.".to_owned())?;
                        let (next_url, next_origin) = resolve_redirect_url(&req.url, location)?;

                        apply_redirect_method(status.as_u16(), &mut req.method, &mut req.body, &mut req.headers);
                        if next_origin != req.origin {
                            strip_cross_origin_headers(&mut req.headers);
                        }
                        req.url = next_url;
                        req.origin = next_origin;
                        redirects += 1;
                        continue;
                    }
                    // The answer itself.
                    (RedirectMode::Manual, _) | (RedirectMode::Follow, None) => {}
                }
            }

            let status_code = status.as_u16();
            let status_text = status.canonical_reason().unwrap_or("").to_owned();
            let resp_headers: Vec<[String; 2]> = resp
                .headers()
                .iter()
                .map(|(name, value)| {
                    [name.as_str().to_owned(), String::from_utf8_lossy(value.as_bytes()).into_owned()]
                })
                .collect();

            // From Content-Length; nothing for HEAD.
            if resp.content_length().is_some_and(|len| len > MAX_BODY_BYTES as u64) {
                return Err(RESPONSE_TOO_LARGE_ERROR.into());
            }

            let bytes = budget.run(read_body_capped(resp)).await?;
            let body = answer_body(bytes);

            let mut final_url = req.url;
            final_url.set_fragment(None);

            return Ok(json!({
                "url": final_url.as_str(),
                "status": status_code,
                "statusText": status_text,
                "headers": resp_headers,
                "redirected": redirects > 0,
                "body": body,
            }));
        }
    }

    fn mcp_port(&self) -> Option<u16> {
        self.core.try_state::<Orchestra>().map(|o| o.port())
    }
}

struct Budget {
    remaining: Duration,
}

impl Budget {
    fn new(total: Duration) -> Self {
        Self { remaining: total }
    }

    async fn run<T>(&mut self, fut: impl Future<Output = Result<T, String>>) -> Result<T, String> {
        if self.remaining.is_zero() {
            return Err(TIMEOUT_ERROR.into());
        }
        let started = Instant::now();
        let outcome = tokio::time::timeout(self.remaining, fut).await;
        self.remaining = self.remaining.saturating_sub(started.elapsed());
        match outcome {
            Ok(res) => res,
            Err(_) => Err(TIMEOUT_ERROR.into()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RedirectMode {
    Follow,
    Error,
    Manual,
}

#[derive(Clone, Debug)]
struct ReqHeader {
    name: HeaderName,
    value: String,
    had_secret: bool,
}

struct FetchRequest {
    url: Url,
    origin: String,
    method: Method,
    headers: Vec<ReqHeader>,
    body: Option<Vec<u8>>,
    redirect: RedirectMode,
    timeout: Duration,
}

#[derive(Debug, PartialEq, Eq)]
enum Decision {
    Allow,
    Ask,
    Deny(String),
}

fn unlisted_origin_error(origin: &str) -> String {
    format!("{origin} 주소는 http 권한에 적어 두어야 요청할 수 있어요.")
}

fn parse_request(params: &Value) -> Result<FetchRequest, String> {
    let Some(obj) = params.as_object() else {
        return Err("요청의 형식이 올바르지 않아요.".into());
    };
    let raw_url = obj.get("url").and_then(Value::as_str).ok_or("요청 주소가 필요해요.")?;
    let (url, origin) = parse_url(raw_url)?;
    let method = parse_method(obj.get("method"))?;
    let headers = parse_headers(obj.get("headers"))?;
    let body = parse_body(obj.get("body"))?;
    if body.is_some() && (method == Method::GET || method == Method::HEAD) {
        return Err("GET이나 HEAD 요청에는 본문을 보낼 수 없어요.".into());
    }
    let redirect = parse_redirect(obj.get("redirect"))?;
    let timeout = parse_timeout(obj.get("timeout"))?;
    Ok(FetchRequest { url, origin, method, headers, body, redirect, timeout })
}

fn parse_url(raw: &str) -> Result<(Url, String), String> {
    let url = Url::parse(raw).map_err(|_| "요청 주소가 올바르지 않아요.".to_owned())?;
    validate_url(url)
}

fn validate_url(url: Url) -> Result<(Url, String), String> {
    if !url.username().is_empty() || url.password().is_some() {
        return Err("주소에 사용자 이름이나 비밀번호를 넣을 수 없어요.".into());
    }
    let Some(origin) = origin_of(&url) else {
        return Err("http 또는 https 주소만 요청할 수 있어요.".into());
    };
    Ok((url, origin))
}

fn resolve_redirect_url(current: &Url, location: &str) -> Result<(Url, String), String> {
    let next = current.join(location).map_err(|_| "리디렉션 주소가 올바르지 않아요.".to_owned())?;
    let (next, origin) = validate_url(next)?;
    if current.scheme() == "https" && next.scheme() == "http" {
        return Err("https에서 http로 리디렉션할 수 없어요.".into());
    }
    Ok((next, origin))
}

fn is_http_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'!' | b'#' | b'$' | b'%' | b'&' | b'\'' | b'*' | b'+' | b'-' | b'.' | b'^' | b'_' | b'`' | b'|' | b'~'
        )
}

fn parse_method(val: Option<&Value>) -> Result<Method, String> {
    let raw = match val {
        None | Some(Value::Null) => "GET",
        Some(Value::String(s)) => s.as_str(),
        Some(_) => return Err("요청 메서드가 올바르지 않아요.".into()),
    };
    if raw.is_empty() || raw.len() > MAX_METHOD_LEN || !raw.bytes().all(is_http_token_byte) {
        return Err("요청 메서드가 올바르지 않아요.".into());
    }
    if raw.eq_ignore_ascii_case("CONNECT") || raw.eq_ignore_ascii_case("TRACE") {
        return Err("사용할 수 없는 요청 메서드예요.".into());
    }
    // Normalize standard Fetch methods to uppercase so GET/HEAD/POST checks match reliably.
    let normalized = match raw.to_ascii_uppercase().as_str() {
        "DELETE" => "DELETE",
        "GET" => "GET",
        "HEAD" => "HEAD",
        "OPTIONS" => "OPTIONS",
        "POST" => "POST",
        "PUT" => "PUT",
        _ => raw,
    };
    Method::from_bytes(normalized.as_bytes()).map_err(|_| "요청 메서드가 올바르지 않아요.".to_owned())
}

fn is_forbidden_header(lower_name: &str) -> bool {
    matches!(
        lower_name,
        "host"
            | "content-length"
            | "connection"
            | "keep-alive"
            | "transfer-encoding"
            | "upgrade"
            | "te"
            | "trailer"
            | "expect"
    ) || lower_name.starts_with("proxy-")
}

fn parse_headers(val: Option<&Value>) -> Result<Vec<ReqHeader>, String> {
    let items = match val {
        None | Some(Value::Null) => &[][..],
        Some(Value::Array(arr)) => arr.as_slice(),
        Some(_) => return Err("요청 헤더 형식이 올바르지 않아요.".into()),
    };
    if items.len() > MAX_HEADERS {
        return Err("요청 헤더는 100개까지 보낼 수 있어요.".into());
    }

    let mut total_bytes = 0usize;
    let mut has_user_agent = false;
    let mut out = Vec::with_capacity(items.len() + 1);

    for item in items {
        let Some(pair) = item.as_array().filter(|a| a.len() == 2) else {
            return Err("요청 헤더 형식이 올바르지 않아요.".into());
        };
        let (Some(raw_name), Some(raw_value)) = (pair[0].as_str(), pair[1].as_str()) else {
            return Err("요청 헤더 형식이 올바르지 않아요.".into());
        };
        total_bytes = total_bytes.saturating_add(raw_name.len()).saturating_add(raw_value.len());
        if total_bytes > MAX_HEADERS_BYTES {
            return Err("요청 헤더 크기가 64 KB를 넘어요.".into());
        }
        let name = HeaderName::from_bytes(raw_name.as_bytes())
            .map_err(|_| "요청 헤더 이름이 올바르지 않아요.".to_owned())?;
        if is_forbidden_header(name.as_str()) {
            return Err("직접 지정할 수 없는 요청 헤더가 들어 있어요.".into());
        }
        let had_secret = validate_header_template(raw_value)?;
        if name == USER_AGENT {
            has_user_agent = true;
        }
        out.push(ReqHeader { name, value: raw_value.to_owned(), had_secret });
    }

    if !has_user_agent {
        out.push(ReqHeader { name: USER_AGENT, value: DEFAULT_USER_AGENT.to_owned(), had_secret: false });
    }
    Ok(out)
}

/// Validates literal parts of a header value and reports whether it contains any `{{secret:NAME}}` template.
fn validate_header_template(raw: &str) -> Result<bool, String> {
    let mut rest = raw;
    let mut had_secret = false;
    while let Some(start) = rest.find(SECRET_PREFIX) {
        let literal = &rest[..start];
        HeaderValue::from_str(literal).map_err(|_| "요청 헤더 값이 올바르지 않아요.".to_owned())?;
        let after = &rest[start + SECRET_PREFIX.len()..];
        let Some(end) = after.find(SECRET_SUFFIX) else {
            // Unclosed marker is treated as literal text.
            HeaderValue::from_str(rest).map_err(|_| "요청 헤더 값이 올바르지 않아요.".to_owned())?;
            return Ok(had_secret);
        };
        let name = &after[..end];
        if name.is_empty() {
            return Err("비밀번호 이름이 비어 있어요.".into());
        }
        had_secret = true;
        rest = &after[end + SECRET_SUFFIX.len()..];
    }
    HeaderValue::from_str(rest).map_err(|_| "요청 헤더 값이 올바르지 않아요.".to_owned())?;
    Ok(had_secret)
}

fn collect_secret_names(raw: &str, out: &mut Vec<String>) {
    let mut rest = raw;
    while let Some(start) = rest.find(SECRET_PREFIX) {
        let after = &rest[start + SECRET_PREFIX.len()..];
        let Some(end) = after.find(SECRET_SUFFIX) else {
            break;
        };
        out.push(after[..end].to_owned());
        rest = &after[end + SECRET_SUFFIX.len()..];
    }
}

/// Expands `{{secret:NAME}}` in a single left-to-right pass so secret values are never re-scanned.
fn substitute_secrets(raw: &str, values: &HashMap<String, Secret>) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find(SECRET_PREFIX) {
        out.push_str(&rest[..start]);
        let after = &rest[start + SECRET_PREFIX.len()..];
        let Some(end) = after.find(SECRET_SUFFIX) else {
            out.push_str(&rest[start..]);
            return out;
        };
        let name = &after[..end];
        if let Some(secret) = values.get(name) {
            out.push_str(&secret.0);
        }
        rest = &after[end + SECRET_SUFFIX.len()..];
    }
    out.push_str(rest);
    out
}

async fn expand_request_secrets(
    secrets: &dyn SecretLookup,
    owner: &Owner,
    asker: &Asker,
    first_origin: &str,
    headers: &mut [ReqHeader],
) -> Result<(), String> {
    let mut names = Vec::new();
    for header in headers.iter().filter(|h| h.had_secret) {
        collect_secret_names(&header.value, &mut names);
    }
    if names.is_empty() {
        return Ok(());
    }
    names.sort();
    names.dedup();
    let mut resolved = HashMap::new();
    for name in names {
        let secret = secrets.for_origin(owner, asker, &name, first_origin).await?;
        resolved.insert(name, secret);
    }
    for header in headers.iter_mut().filter(|h| h.had_secret) {
        header.value = substitute_secrets(&header.value, &resolved);
    }
    Ok(())
}

fn build_header_map(headers: &[ReqHeader]) -> Result<HeaderMap, String> {
    let mut map = HeaderMap::with_capacity(headers.len());
    for header in headers {
        let mut val = HeaderValue::from_str(&header.value)
            .map_err(|_| "요청 헤더 값이 올바르지 않아요.".to_owned())?;
        if header.had_secret {
            val.set_sensitive(true);
        }
        map.append(header.name.clone(), val);
    }
    Ok(map)
}

fn parse_body(val: Option<&Value>) -> Result<Option<Vec<u8>>, String> {
    match val {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Object(map)) => {
            if map.len() != 1 {
                return Err("요청 본문 형식이 올바르지 않아요.".into());
            }
            if let Some(text) = map.get("text").and_then(Value::as_str) {
                if text.len() > MAX_BODY_BYTES {
                    return Err("요청 본문이 5 MB를 넘어요.".into());
                }
                return Ok(Some(text.as_bytes().to_vec()));
            }
            if let Some(b64) = map.get("base64").and_then(Value::as_str) {
                // Reject oversized base64 before allocating a decode buffer.
                let max_encoded = MAX_BODY_BYTES.div_ceil(3) * 4 + 4;
                if b64.len() > max_encoded {
                    return Err("요청 본문이 5 MB를 넘어요.".into());
                }
                let decoded = STANDARD
                    .decode(b64)
                    .map_err(|_| "요청 본문의 base64 형식이 올바르지 않아요.".to_owned())?;
                if decoded.len() > MAX_BODY_BYTES {
                    return Err("요청 본문이 5 MB를 넘어요.".into());
                }
                return Ok(Some(decoded));
            }
            Err("요청 본문 형식이 올바르지 않아요.".into())
        }
        Some(_) => Err("요청 본문 형식이 올바르지 않아요.".into()),
    }
}

fn parse_redirect(val: Option<&Value>) -> Result<RedirectMode, String> {
    match val {
        None | Some(Value::Null) => Ok(RedirectMode::Follow),
        Some(Value::String(s)) => match s.as_str() {
            "follow" => Ok(RedirectMode::Follow),
            "error" => Ok(RedirectMode::Error),
            "manual" => Ok(RedirectMode::Manual),
            _ => Err("redirect 설정이 올바르지 않아요.".into()),
        },
        Some(_) => Err("redirect 설정이 올바르지 않아요.".into()),
    }
}

fn parse_timeout(val: Option<&Value>) -> Result<Duration, String> {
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
                return Err("timeout 값이 올바르지 않아요.".into());
            }
        }
        Some(_) => return Err("timeout 값이 올바르지 않아요.".into()),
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
    let Some((scheme, rest)) = base.split_once("://") else {
        return false;
    };
    let host_part = rest.strip_prefix("*.").unwrap_or(rest);
    let Ok(url) = Url::parse(&format!("{scheme}://{host_part}")) else {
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

/// False when no pattern and no `ask` could ever permit `origin` (checked before DNS to avoid leaks).
fn can_ever_allow(listed: &[String], origin: &str) -> bool {
    listed.iter().any(|p| p == ASK || origin::matches(p, origin))
}

fn decide_access(listed: &[String], state: &OriginState, origin: &str, private: bool, now: Instant) -> Decision {
    let matched: Vec<&str> = listed
        .iter()
        .map(String::as_str)
        .filter(|&p| p != ASK && origin::matches(p, origin))
        .collect();
    if !matched.is_empty() {
        if !private || matched.iter().any(|p| pattern_allows_private(p)) {
            return Decision::Allow;
        }
        return Decision::Deny(format!("{origin} 주소가 로컬이나 내부 네트워크를 가리키고 있어 요청을 거절했어요."));
    }

    if !listed.iter().any(|p| p == ASK) {
        return Decision::Deny(unlisted_origin_error(origin));
    }

    let always_ok = state.always.get(origin).is_some_and(|&allow_private| !private || allow_private);
    let once_ok = state.once.get(origin).is_some_and(|&allow_private| !private || allow_private);
    if always_ok || once_ok {
        return Decision::Allow;
    }

    if state.denied.get(origin).is_some_and(|&until| now < until) {
        return Decision::Deny(format!("{origin} 요청이 거절돼 있어요. 잠시 뒤에 다시 시도해 주세요."));
    }

    Decision::Ask
}

async fn authorize_origin(
    core: &Core,
    owner: &Owner,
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
    let (core, ext, state, asker) = (core.clone(), owner.ext.clone(), origins.state.clone(), asker.clone());
    let origin = origin.to_owned();
    let asked = tokio::spawn(async move {
        let _guard = guard;
        ask_origin(&core, ext, &state, &asker, origin, private).await
    });
    asked.await.unwrap_or_else(|_| Err("요청을 처리하지 못했어요.".into()))
}

/// Asks the user about `origin` and keeps the answer.
async fn ask_origin(
    core: &Core,
    ext: String,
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
            Answer::Deny | Answer::Secret(_) | Answer::Key(_) => {
                state.denied.insert(origin.clone(), Instant::now() + DENY_COOLDOWN);
                return Err(format!("{origin} 요청을 사용자가 거절했어요."));
            }
        };
        // Asked again only for more than before, so `private` is never less than what is there.
        allowed.insert(origin.clone(), private);
        matches!(answer, Answer::Always)
    };
    if always && let Err(error) = ext_set_origin(core, ext.clone(), origin, Some(private)).await {
        eprintln!("[ext-http] could not save an allowed origin of {ext}: {}", error.message);
    }
    Ok(())
}

async fn resolve_url(resolver: &dyn Resolver, url: &Url) -> Result<Vec<SocketAddr>, String> {
    let port = url.port_or_known_default().ok_or("요청 포트를 알 수 없어요.")?;
    match url.host() {
        Some(Host::Ipv4(ip)) => Ok(vec![SocketAddr::new(IpAddr::V4(ip), port)]),
        Some(Host::Ipv6(ip)) => Ok(vec![SocketAddr::new(IpAddr::V6(ip), port)]),
        Some(Host::Domain(domain)) => resolver.lookup(domain, port).await,
        None => Err("요청 주소에 호스트가 없어요.".into()),
    }
}

fn build_hop_client(url: &Url, addrs: &[SocketAddr], private: bool) -> Result<reqwest::Client, String> {
    install_tls_provider();
    // Another crate may turn on reqwest's decompression for the whole build; the size limit is for what is sent.
    let mut builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_gzip()
        .no_brotli()
        .no_zstd()
        .no_deflate();
    if private {
        builder = builder.no_proxy();
    }
    if let Some(Host::Domain(domain)) = url.host() {
        builder = builder.resolve_to_addrs(domain, addrs);
    }
    builder.build().map_err(|_| "네트워크 요청을 준비하지 못했어요.".to_owned())
}

fn is_redirect_status(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

fn apply_redirect_method(
    status: u16,
    method: &mut Method,
    body: &mut Option<Vec<u8>>,
    headers: &mut Vec<ReqHeader>,
) {
    let to_get = (matches!(status, 301 | 302) && *method == Method::POST)
        || (status == 303 && *method != Method::HEAD);
    if to_get {
        *method = Method::GET;
        *body = None;
        headers.retain(|h| !h.name.as_str().starts_with("content-"));
    }
}

fn strip_cross_origin_headers(headers: &mut Vec<ReqHeader>) {
    headers.retain(|h| {
        !h.had_secret && !matches!(h.name.as_str(), "authorization" | "cookie" | "proxy-authorization")
    });
}

async fn read_body_capped(mut resp: reqwest::Response) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(describe_reqwest_error)? {
        if out.len().saturating_add(chunk.len()) > MAX_BODY_BYTES {
            return Err(RESPONSE_TOO_LARGE_ERROR.into());
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

/// As text if it is, unless its quotes and line ends would make the message to the helper longer than one may be.
fn answer_body(bytes: Vec<u8>) -> Value {
    let escaped = |bytes: &[u8]| -> usize { bytes.iter().map(|b| if *b < 0x20 { 6 } else if matches!(b, b'"' | b'\\') { 2 } else { 1 }).sum() };
    if escaped(&bytes) > MAX_BODY_BYTES.div_ceil(3) * 4 {
        return json!({ "base64": STANDARD.encode(bytes) });
    }
    match String::from_utf8(bytes) {
        Ok(text) => json!({ "text": text }),
        Err(err) => json!({ "base64": STANDARD.encode(err.into_bytes()) }),
    }
}

/// Describes a reqwest error without exposing any URL, query, or header.
fn describe_reqwest_error(err: reqwest::Error) -> String {
    let clean = err.without_url();
    if clean.is_timeout() {
        return TIMEOUT_ERROR.into();
    }
    if clean.is_connect() {
        return "서버에 연결하지 못했어요.".into();
    }
    if clean.is_body() || clean.is_decode() {
        return "응답을 읽지 못했어요.".into();
    }
    "요청에 실패했어요.".into()
}

#[cfg(test)]
#[path = "ext_http_tests.rs"]
mod tests;
