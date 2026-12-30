//! SRV and TXT DNS lookups for extensions (`baton.dns`).
//!
//! Shares the `socket` permission and the per-run socket [`Origins`] with [`crate::ext_socket::Sockets`]:
//! - Asking goes through [`authorize_origin`] with a `dns://<subject>` origin (`private = false`).
//! - Allowed SRV lookups grant matching `target:port` origins below the subject's parent domain as
//!   run-scoped, public-only socket targets.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use baton_core::Core;
use baton_ext::origin::{DNS, address_of};
use hickory_resolver::TokioResolver;
use hickory_resolver::config::ResolveHosts;
use hickory_resolver::net::runtime::TokioRuntimeProvider;
use hickory_resolver::net::{DnsError, NetError};
use hickory_resolver::proto::rr::{Name, RData};
use serde_json::{Value, json};
use tokio::task::AbortHandle;
use url::{Host, Url};

use crate::ext_ask::Asker;
use crate::ext_net::{Budget, Origins, TIMEOUT_ERROR, authorize_origin};

/// Concurrent DNS lookups per extension run.
const MAX_DNS: usize = 4;
const DEFAULT_TIMEOUT_MS: u64 = 10_000;
const MIN_TIMEOUT_MS: u64 = 1;
const MAX_TIMEOUT_MS: u64 = 60_000;
const MAX_RECORDS: usize = 100;
const MAX_ANSWER_BYTES: usize = 64 * 1024;
const MAX_NAME_LEN: usize = 253;
const MAX_LABEL_LEN: usize = 63;
const MAX_GRANTS_PER_LOOKUP: usize = 32;
const MAX_GRANTS_PER_RUN: usize = 256;
const RESOLVER_TTL: Duration = Duration::from_secs(30);

const FORMAT_ERROR: &str = mark!("The request isn't valid.");
const INVALID_NAME_ERROR: &str = mark!("The DNS name isn't valid.");
const BUSY_ERROR: &str = mark!("Only 4 DNS lookups can run at a time. Try again after an earlier one finishes.");
const ABORTED_ERROR: &str = mark!("The request was canceled.");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RecordKind {
    Srv,
    Txt,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RawSrv {
    pub target: String,
    pub port: u16,
    pub priority: u16,
    pub weight: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RawAnswer {
    Srv(Vec<RawSrv>),
    /// Each TXT record as its raw character-string byte chunks.
    Txt(Vec<Vec<Vec<u8>>>),
}

pub(crate) trait DnsResolver: Send + Sync {
    fn resolve<'a>(
        &'a self,
        fqdn: &'a str,
        kind: RecordKind,
    ) -> Pin<Box<dyn Future<Output = Result<RawAnswer, String>> + Send + 'a>>;
}

struct CachedResolver {
    resolver: TokioResolver,
    created: Instant,
}

/// Lazily reads the system's DNS configuration off the async threads and shares one resolver across all extensions.
/// Rebuilds when older than 30 seconds or after a failure; never falls back to public DNS servers.
pub(crate) struct SystemDnsResolver {
    cached: tokio::sync::Mutex<Option<CachedResolver>>,
}

impl SystemDnsResolver {
    pub fn new() -> Self {
        Self { cached: tokio::sync::Mutex::new(None) }
    }

    async fn get_resolver(&self) -> Result<(TokioResolver, Instant), String> {
        let mut guard = self.cached.lock().await;
        if let Some(entry) = guard.as_ref()
            && entry.created.elapsed() < RESOLVER_TTL
        {
            return Ok((entry.resolver.clone(), entry.created));
        }
        let built = tokio::task::spawn_blocking(build_system_resolver)
            .await
            .map_err(|_| t!("Couldn't read the system's DNS settings.").to_owned())??;
        let created = Instant::now();
        *guard = Some(CachedResolver { resolver: built.clone(), created });
        Ok((built, created))
    }

    async fn invalidate(&self, created: Instant) {
        let mut guard = self.cached.lock().await;
        if guard.as_ref().is_some_and(|entry| entry.created == created) {
            *guard = None;
        }
    }
}

fn build_system_resolver() -> Result<TokioResolver, String> {
    let (mut config, mut opts) = hickory_resolver::system_conf::read_system_conf()
        .map_err(|_| t!("Couldn't read the system's DNS settings.").to_owned())?;
    if config.name_servers.is_empty() {
        return Err(t!("No DNS servers are configured on this computer.").into());
    }
    // Always look up as fully qualified (no search domains) and skip the local hosts file.
    config.domain = None;
    config.search.clear();
    opts.use_hosts_file = ResolveHosts::Never;
    // Follow CNAMEs without returning intermediate CNAME records in the answer list.
    opts.preserve_intermediates = false;
    let mut builder = TokioResolver::builder_with_config(config, TokioRuntimeProvider::default());
    *builder.options_mut() = opts;
    builder
        .build()
        .map_err(|_| t!("Couldn't read the system's DNS settings.").to_owned())
}

/// Never includes DNS server addresses or internal error strings.
fn describe_dns_error(err: &NetError) -> String {
    match err {
        NetError::Timeout => baton_i18n::text(TIMEOUT_ERROR).into(),
        NetError::Dns(DnsError::ResponseCode(_)) => t!("The DNS server returned an error.").into(),
        _ => t!("Couldn't look up the DNS records.").into(),
    }
}

impl DnsResolver for SystemDnsResolver {
    fn resolve<'a>(
        &'a self,
        fqdn: &'a str,
        kind: RecordKind,
    ) -> Pin<Box<dyn Future<Output = Result<RawAnswer, String>> + Send + 'a>> {
        let fqdn = fqdn.to_owned();
        Box::pin(async move {
            let (resolver, created) = self.get_resolver().await?;
            match kind {
                RecordKind::Srv => match resolver.srv_lookup(fqdn).await {
                    Ok(lookup) => {
                        let records = lookup
                            .answers()
                            .iter()
                            .filter_map(|record| match &record.data {
                                RData::SRV(srv) => Some(RawSrv {
                                    target: srv.target.to_ascii(),
                                    port: srv.port,
                                    priority: srv.priority,
                                    weight: srv.weight,
                                }),
                                _ => None,
                            })
                            .collect();
                        Ok(RawAnswer::Srv(records))
                    }
                    Err(err) if err.is_no_records_found() => Ok(RawAnswer::Srv(Vec::new())),
                    Err(err) => {
                        self.invalidate(created).await;
                        Err(describe_dns_error(&err))
                    }
                },
                RecordKind::Txt => match resolver.txt_lookup(fqdn).await {
                    Ok(lookup) => {
                        let records = lookup
                            .answers()
                            .iter()
                            .filter_map(|record| match &record.data {
                                RData::TXT(txt) => Some(txt.txt_data.iter().map(|part| part.to_vec()).collect()),
                                _ => None,
                            })
                            .collect();
                        Ok(RawAnswer::Txt(records))
                    }
                    Err(err) if err.is_no_records_found() => Ok(RawAnswer::Txt(Vec::new())),
                    Err(err) => {
                        self.invalidate(created).await;
                        Err(describe_dns_error(&err))
                    }
                },
            }
        })
    }
}

type Answer = Box<dyn FnOnce(Result<Value, String>) + Send>;

/// Removes the slot and ensures `answer` is called once even if the task is aborted.
struct Slot {
    running: Arc<Mutex<HashMap<u64, AbortHandle>>>,
    id: u64,
    reply: Option<Answer>,
}

impl Slot {
    fn finish(mut self, result: Result<Value, String>) {
        lock(&self.running).remove(&self.id);
        if let Some(reply) = self.reply.take() {
            reply(result);
        }
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        lock(&self.running).remove(&self.id);
        if let Some(reply) = self.reply.take() {
            reply(Err(baton_i18n::text(ABORTED_ERROR).into()));
        }
    }
}

/// Per-run DNS lookup manager. Dropping it cancels all in-flight lookups.
pub(crate) struct Dns {
    core: Core,
    resolver: Arc<dyn DnsResolver>,
    origins: Arc<Origins>,
    asker: Asker,
    running: Arc<Mutex<HashMap<u64, AbortHandle>>>,
}

impl Dns {
    pub fn new(core: Core, resolver: Arc<dyn DnsResolver>, origins: Arc<Origins>, asker: Asker) -> Self {
        Self { core, resolver, origins, asker, running: Arc::default() }
    }

    /// Starts one `dns.resolve` lookup; calls `answer` once when it finishes or is canceled.
    pub fn resolve(&mut self, params: &Value, answer: impl FnOnce(Result<Value, String>) + Send + 'static) {
        let parsed = match parse_request(params) {
            Ok(req) => req,
            Err(error) => return answer(Err(error)),
        };

        let id = parsed.id;
        let mut map = lock(&self.running);
        if map.len() >= MAX_DNS {
            drop(map);
            return answer(Err(baton_i18n::text(BUSY_ERROR).into()));
        }
        if map.contains_key(&id) {
            drop(map);
            return answer(Err(baton_i18n::text(FORMAT_ERROR).into()));
        }

        let slot = Slot { running: self.running.clone(), id, reply: Some(Box::new(answer)) };
        let (core, resolver, origins, asker) = (
            self.core.clone(),
            self.resolver.clone(),
            self.origins.clone(),
            self.asker.clone(),
        );
        let task = tokio::spawn(async move {
            let result = run_lookup(&core, &*resolver, &origins, &asker, parsed).await;
            slot.finish(result);
        });
        map.insert(id, task.abort_handle());
    }

    /// Cancels a running lookup by its script-assigned id.
    pub fn abort(&mut self, id: Option<u64>) {
        if let Some(id) = id
            && let Some(handle) = lock(&self.running).remove(&id)
        {
            handle.abort();
        }
    }
}

impl Drop for Dns {
    fn drop(&mut self) {
        let handles: Vec<AbortHandle> = lock(&self.running).drain().map(|(_, handle)| handle).collect();
        for handle in handles {
            handle.abort();
        }
    }
}

fn lock(running: &Mutex<HashMap<u64, AbortHandle>>) -> MutexGuard<'_, HashMap<u64, AbortHandle>> {
    running.lock().unwrap_or_else(|e| e.into_inner())
}

struct ParsedRequest {
    id: u64,
    name: ParsedName,
    kind: RecordKind,
    timeout: Duration,
}

#[derive(Debug, PartialEq, Eq)]
struct ParsedName {
    /// Fully qualified canonical ASCII name ending with `.`.
    fqdn: String,
    /// Host name without leading `_`-labels (canonical lowercase ASCII, no trailing `.`).
    subject: String,
}

fn parse_request(params: &Value) -> Result<ParsedRequest, String> {
    let Some(obj) = params.as_object() else {
        return Err(baton_i18n::text(FORMAT_ERROR).into());
    };
    let id = obj.get("id").and_then(Value::as_u64).ok_or(baton_i18n::text(FORMAT_ERROR))?;
    let raw_name = obj.get("name").and_then(Value::as_str).ok_or(baton_i18n::text(INVALID_NAME_ERROR))?;
    let kind = match obj.get("type").and_then(Value::as_str) {
        Some("SRV") => RecordKind::Srv,
        Some("TXT") => RecordKind::Txt,
        _ => return Err(baton_i18n::text(FORMAT_ERROR).into()),
    };
    let timeout = parse_dns_timeout(obj.get("timeout"))?;
    let name = parse_dns_name(raw_name)?;
    Ok(ParsedRequest { id, name, kind, timeout })
}

fn parse_dns_timeout(val: Option<&Value>) -> Result<Duration, String> {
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

fn is_valid_host_label(label: &str) -> bool {
    let bytes = label.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= MAX_LABEL_LEN
        && bytes[0] != b'-'
        && bytes[bytes.len() - 1] != b'-'
        && bytes.iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

fn is_valid_underscore_label(label: &str) -> bool {
    let Some(rest) = label.strip_prefix('_') else {
        return false;
    };
    let bytes = rest.as_bytes();
    !bytes.is_empty()
        && label.len() <= MAX_LABEL_LEN
        && bytes[0] != b'-'
        && bytes[bytes.len() - 1] != b'-'
        && bytes.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'-')
}

/// Validates a DNS lookup name and extracts its canonical FQDN and host subject.
///
/// Leading `_`-labels are stripped to find the subject; no other label may start with `_` or contain `_`.
/// The subject is converted to ASCII like `url` does and must be a normal domain name of at least two labels
/// (not an IP address), with total length ≤ 253 and every label ≤ 63.
fn parse_dns_name(raw: &str) -> Result<ParsedName, String> {
    let err = || baton_i18n::text(INVALID_NAME_ERROR).to_owned();
    if raw.is_empty()
        || raw.len() > 1024
        || raw.contains(['/', '\\', '?', '#', '@', '%', ':', '*', '[', ']'])
        || raw.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(err());
    }
    let trimmed = raw.strip_suffix('.').unwrap_or(raw);
    if trimmed.is_empty() {
        return Err(err());
    }
    let labels: Vec<&str> = trimmed.split('.').collect();
    if labels.iter().any(|label| label.is_empty()) {
        return Err(err());
    }

    let first_host = labels.iter().position(|label| !label.starts_with('_')).unwrap_or(labels.len());
    let (prefix_labels, subject_labels) = labels.split_at(first_host);
    if subject_labels.is_empty() {
        return Err(err());
    }

    let mut lower_prefix = Vec::with_capacity(prefix_labels.len());
    for &label in prefix_labels {
        if !is_valid_underscore_label(label) {
            return Err(err());
        }
        lower_prefix.push(label.to_ascii_lowercase());
    }

    let subject_raw = subject_labels.join(".");
    let url = Url::parse(&format!("http://{subject_raw}")).map_err(|_| err())?;
    if url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(err());
    }
    let Some(Host::Domain(domain)) = url.host() else {
        return Err(err());
    };
    if domain.starts_with('.') || domain.ends_with('.') {
        return Err(err());
    }
    let subject_parts: Vec<&str> = domain.split('.').collect();
    if subject_parts.len() < 2 || !subject_parts.iter().all(|part| is_valid_host_label(part)) {
        return Err(err());
    }

    let canonical = if lower_prefix.is_empty() {
        domain.to_owned()
    } else {
        format!("{}.{domain}", lower_prefix.join("."))
    };
    if canonical.len() > MAX_NAME_LEN {
        return Err(err());
    }
    let fqdn = format!("{canonical}.");
    if Name::from_ascii(&fqdn).is_err() {
        return Err(err());
    }
    Ok(ParsedName { fqdn, subject: domain.to_owned() })
}

/// True when `subject` has at least 3 labels and `target` ends with `.` + parent (subject without its first label).
fn is_below_parent(subject: &str, target: &str) -> bool {
    if subject.split('.').count() < 3 {
        return false;
    }
    let Some((_, parent)) = subject.split_once('.') else {
        return false;
    };
    target
        .strip_suffix(parent)
        .and_then(|rest| rest.strip_suffix('.'))
        .is_some_and(|prefix| !prefix.is_empty())
}

/// Builds a `tcp://target:port` origin eligible for SRV auto-granting, if `target` is a valid domain below `subject`'s parent.
fn srv_grant_target(subject: &str, target: &str, port: u16) -> Option<String> {
    if !is_below_parent(subject, target) {
        return None;
    }
    let origin = address_of(target, port)?;
    let url = Url::parse(&format!("http://{target}")).ok()?;
    match url.host() {
        Some(Host::Domain(domain)) if domain == target => Some(origin),
        _ => None,
    }
}

async fn run_lookup(
    core: &Core,
    resolver: &dyn DnsResolver,
    origins: &Origins,
    asker: &Asker,
    req: ParsedRequest,
) -> Result<Value, String> {
    let dns_origin = format!("{DNS}{}", req.name.subject);
    // Asking the user does not spend the lookup timeout budget.
    authorize_origin(core, origins, asker, &dns_origin, false).await?;

    let mut budget = Budget::new(req.timeout);
    let raw = budget.run(resolver.resolve(&req.name.fqdn, req.kind)).await?;

    match raw {
        RawAnswer::Srv(records) => {
            if records.len() > MAX_RECORDS {
                return Err(t!("The DNS answer has too many records.").into());
            }
            let mut out = Vec::with_capacity(records.len());
            let mut total_bytes = 0usize;
            for record in records {
                let lower = record.target.to_ascii_lowercase();
                let name = lower.strip_suffix('.').unwrap_or(&lower);
                // RFC 2782: "." means the service is not offered at this domain.
                if name.is_empty() {
                    continue;
                }
                total_bytes += name.len();
                if total_bytes > MAX_ANSWER_BYTES {
                    return Err(t!("The DNS answer is too large.").into());
                }
                out.push((record.priority, name.to_owned(), record.port, record.weight));
            }
            out.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

            let grantable: Vec<String> = out
                .iter()
                .filter_map(|(_, name, port, _)| srv_grant_target(&req.name.subject, name, *port))
                .collect();
            origins.grant_srv_targets(&grantable, MAX_GRANTS_PER_LOOKUP, MAX_GRANTS_PER_RUN);

            let items: Vec<Value> = out
                .into_iter()
                .map(|(priority, name, port, weight)| {
                    json!({ "name": name, "port": port, "priority": priority, "weight": weight })
                })
                .collect();
            Ok(Value::Array(items))
        }
        RawAnswer::Txt(records) => {
            if records.len() > MAX_RECORDS {
                return Err(t!("The DNS answer has too many records.").into());
            }
            let mut out = Vec::with_capacity(records.len());
            let mut total_bytes = 0usize;
            for record in records {
                let mut pieces = Vec::with_capacity(record.len());
                for chunk in record {
                    let piece = String::from_utf8_lossy(&chunk).into_owned();
                    total_bytes += piece.len().max(chunk.len());
                    if total_bytes > MAX_ANSWER_BYTES {
                        return Err(t!("The DNS answer is too large.").into());
                    }
                    pieces.push(Value::String(piece));
                }
                out.push(Value::Array(pieces));
            }
            Ok(Value::Array(out))
        }
    }
}

#[cfg(test)]
#[path = "ext_dns_tests.rs"]
mod tests;
