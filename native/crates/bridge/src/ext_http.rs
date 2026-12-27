//! Web requests of extensions.

use std::collections::HashMap;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use baton_core::extensions::install_tls_provider;
use baton_ext::origin::origin_of;
use reqwest::Method;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, LOCATION, USER_AGENT};
use serde_json::{Value, json};
use url::{Host, Url};

use crate::ext_ask::{Asker, Secret};
use crate::ext_net::{Budget, Checked, Net, Origins, TIMEOUT_ERROR, parse_timeout};
use crate::ext_secrets::{Owner, Secrets};

const MAX_METHOD_LEN: usize = 20;
const MAX_HEADERS: usize = 100;
const MAX_HEADERS_BYTES: usize = 64 * 1024;
pub(crate) const MAX_BODY_BYTES: usize = 5 * 1024 * 1024;
const MAX_REDIRECTS: usize = 10;
const DEFAULT_USER_AGENT: &str = "Baton-extension";

const SECRET_PREFIX: &str = "{{secret:";
const SECRET_SUFFIX: &str = "}}";

const RESPONSE_TOO_LARGE_ERROR: &str = mark!("The response body is larger than 5 MB.");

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
    net: Arc<Net>,
    secrets: Arc<dyn SecretLookup>,
}

impl Http {
    pub fn new(net: Arc<Net>, secrets: Arc<Secrets>) -> Self {
        Self { net, secrets }
    }

    #[cfg(test)]
    fn with_test_deps(core: baton_core::Core, secrets: Arc<dyn SecretLookup>, resolver: Arc<dyn crate::ext_net::Resolver>) -> Self {
        Self { net: Arc::new(Net::with_resolver(core, resolver)), secrets }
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
            let host = req.url.host().ok_or(t!("The request URL has no host."))?;
            let port = req.url.port_or_known_default().ok_or(t!("Couldn't determine the request port."))?;
            let Checked { addrs, private } = self.net.check(origins, asker, &mut budget, &req.origin, host, port).await?;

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
                        return Err(t!("The request is set not to follow redirects.").into());
                    }
                    (RedirectMode::Follow, Some(location)) => {
                        if redirects >= MAX_REDIRECTS {
                            return Err(t!("Too many redirects.").into());
                        }
                        let location =
                            location.to_str().map_err(|_| t!("The redirect URL isn't valid.").to_owned())?;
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
                return Err(baton_i18n::text(RESPONSE_TOO_LARGE_ERROR).into());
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

fn parse_request(params: &Value) -> Result<FetchRequest, String> {
    let Some(obj) = params.as_object() else {
        return Err(t!("The request isn't valid.").into());
    };
    let raw_url = obj.get("url").and_then(Value::as_str).ok_or(t!("A request URL is required."))?;
    let (url, origin) = parse_url(raw_url)?;
    let method = parse_method(obj.get("method"))?;
    let headers = parse_headers(obj.get("headers"))?;
    let body = parse_body(obj.get("body"))?;
    if body.is_some() && (method == Method::GET || method == Method::HEAD) {
        return Err(t!("GET and HEAD requests can't have a body.").into());
    }
    let redirect = parse_redirect(obj.get("redirect"))?;
    let timeout = parse_timeout(obj.get("timeout"))?;
    Ok(FetchRequest { url, origin, method, headers, body, redirect, timeout })
}

fn parse_url(raw: &str) -> Result<(Url, String), String> {
    let url = Url::parse(raw).map_err(|_| t!("The request URL isn't valid.").to_owned())?;
    validate_url(url)
}

fn validate_url(url: Url) -> Result<(Url, String), String> {
    if !url.username().is_empty() || url.password().is_some() {
        return Err(t!("The URL can't contain a user name or password.").into());
    }
    let Some(origin) = origin_of(&url) else {
        return Err(t!("Only http and https URLs can be requested.").into());
    };
    Ok((url, origin))
}

fn resolve_redirect_url(current: &Url, location: &str) -> Result<(Url, String), String> {
    let next = current.join(location).map_err(|_| t!("The redirect URL isn't valid.").to_owned())?;
    let (next, origin) = validate_url(next)?;
    if current.scheme() == "https" && next.scheme() == "http" {
        return Err(t!("An https URL can't redirect to http.").into());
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
        Some(_) => return Err(t!("The request method isn't valid.").into()),
    };
    if raw.is_empty() || raw.len() > MAX_METHOD_LEN || !raw.bytes().all(is_http_token_byte) {
        return Err(t!("The request method isn't valid.").into());
    }
    if raw.eq_ignore_ascii_case("CONNECT") || raw.eq_ignore_ascii_case("TRACE") {
        return Err(t!("This request method can't be used.").into());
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
    Method::from_bytes(normalized.as_bytes()).map_err(|_| t!("The request method isn't valid.").to_owned())
}

pub(crate) fn is_forbidden_header(lower_name: &str) -> bool {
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
        Some(_) => return Err(t!("The request headers aren't valid.").into()),
    };
    if items.len() > MAX_HEADERS {
        return Err(t!("A request can have up to 100 headers.").into());
    }

    let mut total_bytes = 0usize;
    let mut has_user_agent = false;
    let mut out = Vec::with_capacity(items.len() + 1);

    for item in items {
        let Some(pair) = item.as_array().filter(|a| a.len() == 2) else {
            return Err(t!("The request headers aren't valid.").into());
        };
        let (Some(raw_name), Some(raw_value)) = (pair[0].as_str(), pair[1].as_str()) else {
            return Err(t!("The request headers aren't valid.").into());
        };
        total_bytes = total_bytes.saturating_add(raw_name.len()).saturating_add(raw_value.len());
        if total_bytes > MAX_HEADERS_BYTES {
            return Err(t!("The request headers are larger than 64 KB.").into());
        }
        let name = HeaderName::from_bytes(raw_name.as_bytes())
            .map_err(|_| t!("A request header name isn't valid.").to_owned())?;
        if is_forbidden_header(name.as_str()) {
            return Err(t!("The request has a header that can't be set directly.").into());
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
        HeaderValue::from_str(literal).map_err(|_| t!("A request header value isn't valid.").to_owned())?;
        let after = &rest[start + SECRET_PREFIX.len()..];
        let Some(end) = after.find(SECRET_SUFFIX) else {
            // Unclosed marker is treated as literal text.
            HeaderValue::from_str(rest).map_err(|_| t!("A request header value isn't valid.").to_owned())?;
            return Ok(had_secret);
        };
        let name = &after[..end];
        if name.is_empty() {
            return Err(t!("The password name is empty.").into());
        }
        had_secret = true;
        rest = &after[end + SECRET_SUFFIX.len()..];
    }
    HeaderValue::from_str(rest).map_err(|_| t!("A request header value isn't valid.").to_owned())?;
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
            .map_err(|_| t!("A request header value isn't valid.").to_owned())?;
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
                return Err(t!("The request body isn't valid.").into());
            }
            if let Some(text) = map.get("text").and_then(Value::as_str) {
                if text.len() > MAX_BODY_BYTES {
                    return Err(t!("The request body is larger than 5 MB.").into());
                }
                return Ok(Some(text.as_bytes().to_vec()));
            }
            if let Some(b64) = map.get("base64").and_then(Value::as_str) {
                // Reject oversized base64 before allocating a decode buffer.
                let max_encoded = MAX_BODY_BYTES.div_ceil(3) * 4 + 4;
                if b64.len() > max_encoded {
                    return Err(t!("The request body is larger than 5 MB.").into());
                }
                let decoded = STANDARD
                    .decode(b64)
                    .map_err(|_| t!("The request body isn't valid base64.").to_owned())?;
                if decoded.len() > MAX_BODY_BYTES {
                    return Err(t!("The request body is larger than 5 MB.").into());
                }
                return Ok(Some(decoded));
            }
            Err(t!("The request body isn't valid.").into())
        }
        Some(_) => Err(t!("The request body isn't valid.").into()),
    }
}

fn parse_redirect(val: Option<&Value>) -> Result<RedirectMode, String> {
    match val {
        None | Some(Value::Null) => Ok(RedirectMode::Follow),
        Some(Value::String(s)) => match s.as_str() {
            "follow" => Ok(RedirectMode::Follow),
            "error" => Ok(RedirectMode::Error),
            "manual" => Ok(RedirectMode::Manual),
            _ => Err(t!("The redirect setting isn't valid.").into()),
        },
        Some(_) => Err(t!("The redirect setting isn't valid.").into()),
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
    builder.build().map_err(|_| t!("Couldn't prepare the network request.").to_owned())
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
            return Err(baton_i18n::text(RESPONSE_TOO_LARGE_ERROR).into());
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

/// As text if it is, unless its quotes and line ends would make the message to the helper longer than one may be.
pub(crate) fn answer_body(bytes: Vec<u8>) -> Value {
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
        return baton_i18n::text(TIMEOUT_ERROR).into();
    }
    if clean.is_connect() {
        return t!("Couldn't connect to the server.").into();
    }
    if clean.is_body() || clean.is_decode() {
        return t!("Couldn't read the response.").into();
    }
    t!("The request failed.").into()
}

#[cfg(test)]
#[path = "ext_http_tests.rs"]
mod tests;
