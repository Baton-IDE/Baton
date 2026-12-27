use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::engine::general_purpose::STANDARD;
use baton_core::extensions::ext_list_installed;
use baton_core::orchestra::Orchestra;
use baton_core::{Core, Dirs, EventSink, Options};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

use super::*;

struct NullSink;

impl EventSink for NullSink {
    fn emit(&self, _event: &str, _payload: Value) {}
}

fn test_core(name: &str) -> (Core, std::path::PathBuf) {
    static SEQ: AtomicUsize = AtomicUsize::new(0);
    let id = SEQ.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!("baton-ext-http-{name}-{}-{id}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let dirs = Dirs { config: root.join("config"), data: root.join("data") };
    std::fs::create_dir_all(&dirs.config).unwrap();
    std::fs::create_dir_all(&dirs.data).unwrap();
    let core = Core::new(dirs, "0.0.0-test", Arc::new(NullSink), tokio::runtime::Handle::current(), Options::default());
    (core, root)
}

fn install_dummy_ext(root: &std::path::Path, ext_id: &str) {
    let ext_root = root.join("data").join("extensions");
    let ext_dir = ext_root.join(ext_id);
    std::fs::create_dir_all(&ext_dir).unwrap();
    std::fs::write(
        ext_dir.join("extension.json"),
        json!({ "id": ext_id, "name": ext_id, "version": "1.0.0", "contributes": {} }).to_string(),
    )
    .unwrap();
    std::fs::write(
        ext_root.join("state.json"),
        json!({
            ext_id: {
                "enabled": true,
                "installedAt": 1,
                "source": "test",
                "granted": {},
                "origins": {}
            }
        })
        .to_string(),
    )
    .unwrap();
}

fn test_owner() -> Owner {
    Owner { ext: "demo".into(), source: "test".into() }
}

struct FakeResolver {
    map: Mutex<HashMap<String, Vec<IpAddr>>>,
}

impl FakeResolver {
    fn new(entries: impl IntoIterator<Item = (&'static str, Vec<IpAddr>)>) -> Self {
        let map = entries.into_iter().map(|(k, v)| (k.to_owned(), v)).collect();
        Self { map: Mutex::new(map) }
    }

    fn set(&self, host: &str, ips: Vec<IpAddr>) {
        self.map.lock().unwrap().insert(host.to_owned(), ips);
    }
}

impl Resolver for FakeResolver {
    fn lookup<'a>(
        &'a self,
        host: &'a str,
        port: u16,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<SocketAddr>, String>> + Send + 'a>> {
        let addrs = self
            .map
            .lock()
            .unwrap()
            .get(host)
            .map(|ips| ips.iter().map(|&ip| SocketAddr::new(ip, port)).collect::<Vec<_>>());
        Box::pin(async move { addrs.ok_or_else(|| "호스트 주소를 찾지 못했어요.".to_owned()) })
    }
}

struct FakeSecrets {
    /// `(name, origin) -> Result<String, String>`
    entries: HashMap<(String, String), Result<String, String>>,
    calls: AtomicUsize,
}

impl FakeSecrets {
    fn empty() -> Self {
        Self { entries: HashMap::new(), calls: AtomicUsize::new(0) }
    }

    fn with(entries: impl IntoIterator<Item = ((String, String), Result<String, String>)>) -> Self {
        Self { entries: entries.into_iter().collect(), calls: AtomicUsize::new(0) }
    }
}

impl SecretLookup for FakeSecrets {
    fn for_origin<'a>(
        &'a self,
        _owner: &'a Owner,
        _asker: &'a Asker,
        name: &'a str,
        origin: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Secret, String>> + Send + 'a>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let result = self
            .entries
            .get(&(name.to_owned(), origin.to_owned()))
            .cloned()
            .unwrap_or_else(|| Err("비밀번호를 찾을 수 없어요.".into()))
            .map(Secret);
        Box::pin(async move { result })
    }
}

#[derive(Debug, Clone)]
struct RecordedReq {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl RecordedReq {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

struct MockResponse {
    status: u16,
    reason: &'static str,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    delay: Duration,
    /// If true, omit Content-Length and close connection after sending body.
    omit_content_length: bool,
}

impl MockResponse {
    fn ok(body: impl Into<Vec<u8>>) -> Self {
        Self {
            status: 200,
            reason: "OK",
            headers: Vec::new(),
            body: body.into(),
            delay: Duration::ZERO,
            omit_content_length: false,
        }
    }

    fn redirect(status: u16, location: impl Into<String>) -> Self {
        Self {
            status,
            reason: "Redirect",
            headers: vec![("Location".into(), location.into())],
            body: Vec::new(),
            delay: Duration::ZERO,
            omit_content_length: false,
        }
    }
}

/// Spawns a tiny local HTTP/1.1 TCP server on 127.0.0.1:0.
async fn spawn_server(
    handler: impl Fn(RecordedReq) -> MockResponse + Send + Sync + 'static,
) -> (u16, Arc<Mutex<Vec<RecordedReq>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let recorded_out = recorded.clone();
    let handler = Arc::new(handler);

    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let handler = handler.clone();
            let recorded = recorded.clone();
            tokio::spawn(async move {
                let Ok(req) = read_http_request(&mut sock).await else { return };
                recorded.lock().unwrap().push(req.clone());
                let resp = handler(req);
                if !resp.delay.is_zero() {
                    tokio::time::sleep(resp.delay).await;
                }
                let mut head = format!("HTTP/1.1 {} {}\r\nConnection: close\r\n", resp.status, resp.reason);
                let has_cl = resp.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("content-length"));
                if !resp.omit_content_length && !has_cl {
                    head.push_str(&format!("Content-Length: {}\r\n", resp.body.len()));
                }
                for (k, v) in &resp.headers {
                    head.push_str(&format!("{k}: {v}\r\n"));
                }
                head.push_str("\r\n");
                let _ = sock.write_all(head.as_bytes()).await;
                let _ = sock.write_all(&resp.body).await;
                let _ = sock.shutdown().await;
            });
        }
    });

    (port, recorded_out)
}

async fn read_http_request(sock: &mut tokio::net::TcpStream) -> Result<RecordedReq, ()> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let header_end = loop {
        let n = sock.read(&mut tmp).await.map_err(|_| ())?;
        if n == 0 {
            return Err(());
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]);
    let mut lines = head.split("\r\n");
    let first = lines.next().ok_or(())?;
    let mut parts = first.split_whitespace();
    let method = parts.next().ok_or(())?.to_owned();
    let path = parts.next().ok_or(())?.to_owned();

    let mut headers = Vec::new();
    let mut content_length = 0usize;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let val = v.trim().to_owned();
            if k.eq_ignore_ascii_case("content-length") {
                content_length = val.parse().unwrap_or(0);
            }
            headers.push((k.trim().to_owned(), val));
        }
    }

    let mut body = buf[header_end + 4..].to_vec();
    while body.len() < content_length {
        let n = sock.read(&mut tmp).await.map_err(|_| ())?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&tmp[..n]);
    }
    body.truncate(content_length);

    Ok(RecordedReq { method, path, headers, body })
}

// ---------- pure unit tests ----------

#[test]
fn ip_classification_covers_non_global_ranges() {
    let private_v4 = [
        Ipv4Addr::new(0, 0, 0, 0),
        Ipv4Addr::new(0, 1, 2, 3),
        Ipv4Addr::new(10, 0, 0, 1),
        Ipv4Addr::new(100, 64, 0, 1),
        Ipv4Addr::new(100, 127, 255, 254),
        Ipv4Addr::new(127, 0, 0, 1),
        Ipv4Addr::new(127, 255, 255, 254),
        Ipv4Addr::new(169, 254, 169, 254),
        Ipv4Addr::new(172, 16, 0, 1),
        Ipv4Addr::new(172, 31, 255, 254),
        Ipv4Addr::new(192, 0, 0, 1),
        Ipv4Addr::new(192, 0, 2, 1),
        Ipv4Addr::new(192, 88, 99, 1),
        Ipv4Addr::new(192, 168, 1, 1),
        Ipv4Addr::new(198, 18, 0, 1),
        Ipv4Addr::new(198, 19, 255, 254),
        Ipv4Addr::new(198, 51, 100, 1),
        Ipv4Addr::new(203, 0, 113, 1),
        Ipv4Addr::new(224, 0, 0, 1),
        Ipv4Addr::new(240, 0, 0, 1),
        Ipv4Addr::new(255, 255, 255, 255),
    ];
    for ip in private_v4 {
        assert!(is_private_ip(IpAddr::V4(ip)), "expected private: {ip}");
    }

    let public_v4 = [
        Ipv4Addr::new(1, 1, 1, 1),
        Ipv4Addr::new(8, 8, 8, 8),
        Ipv4Addr::new(93, 184, 216, 34),
        Ipv4Addr::new(100, 63, 255, 255),
        Ipv4Addr::new(100, 128, 0, 1),
        Ipv4Addr::new(172, 15, 255, 255),
        Ipv4Addr::new(172, 32, 0, 1),
    ];
    for ip in public_v4 {
        assert!(!is_private_ip(IpAddr::V4(ip)), "expected public: {ip}");
    }

    let private_v6 = [
        "::",
        "::1",
        "fc00::1",
        "fd12:3456::1",
        "fe80::1",
        "fec0::1",
        "ff02::1",
        "100::1",
        "2001::1",
        "2001:2::1",
        "2001:db8::1",
        "3fff::1",
        "::ffff:127.0.0.1",
        "::ffff:10.0.0.1",
        "::127.0.0.1",
        "::8.8.8.8",
        "64:ff9b:1::8.8.8.8",
        "64:ff9b::192.168.0.1",
        "2002:7f00:0001::1",
    ];
    for text in private_v6 {
        let ip: Ipv6Addr = text.parse().unwrap();
        assert!(is_private_ip(IpAddr::V6(ip)), "expected private: {text}");
    }

    let public_v6 = [
        "2606:4700:4700::1111",
        "2001:4860:4860::8888",
        "::ffff:93.184.216.34",
        "64:ff9b::8.8.8.8",
        "2002:5db8:d822::1",
    ];
    for text in public_v6 {
        let ip: Ipv6Addr = text.parse().unwrap();
        assert!(!is_private_ip(IpAddr::V6(ip)), "expected public: {text}");
    }
}

#[test]
fn validation_checks_method_url_and_headers() {
    assert!(parse_method(Some(&json!("CONNECT"))).is_err());
    assert!(parse_method(Some(&json!("connect"))).is_err());
    assert!(parse_method(Some(&json!("TRACE"))).is_err());
    assert!(parse_method(Some(&json!("trace"))).is_err());
    assert!(parse_method(Some(&json!("A".repeat(21)))).is_err());
    assert!(parse_method(Some(&json!("A".repeat(20)))).is_ok());
    assert!(parse_method(Some(&json!("GET "))).is_err());
    assert_eq!(parse_method(Some(&json!("post"))).unwrap(), Method::POST);

    assert!(parse_url("http://user:pw@127.0.0.1:8080/").is_err());
    assert!(parse_url("http://user@127.0.0.1:8080/").is_err());
    assert!(parse_url("ftp://example.com/").is_err());
    assert!(parse_url("file:///etc/passwd").is_err());

    for forbidden in [
        "Host",
        "Content-Length",
        "Connection",
        "Keep-Alive",
        "Transfer-Encoding",
        "Upgrade",
        "TE",
        "Trailer",
        "Expect",
        "Proxy-Authorization",
        "Proxy-Connection",
    ] {
        assert!(parse_headers(Some(&json!([[forbidden, "x"]]))).is_err(), "{forbidden}");
    }

    let too_many: Vec<Value> = (0..101).map(|i| json!([format!("x-h-{i}"), "1"])).collect();
    assert!(parse_headers(Some(&Value::Array(too_many))).is_err());

    let huge = json!([["x-big", "a".repeat(64 * 1024)]]);
    assert!(parse_headers(Some(&huge)).is_err());

    // Body refused on GET/HEAD.
    assert!(parse_request(&json!({ "url": "http://127.0.0.1/", "method": "GET", "body": { "text": "x" } })).is_err());
    assert!(parse_request(&json!({ "url": "http://127.0.0.1/", "method": "HEAD", "body": { "text": "" } })).is_err());

    // Timeout clamping.
    assert_eq!(parse_timeout(None).unwrap(), Duration::from_millis(30_000));
    assert_eq!(parse_timeout(Some(&json!(0))).unwrap(), Duration::from_millis(1));
    assert_eq!(parse_timeout(Some(&json!(999_999))).unwrap(), Duration::from_millis(120_000));

    // Secret headers are marked sensitive and never re-expanded.
    let mut vals = HashMap::new();
    vals.insert("a".into(), Secret("{{secret:b}}".into()));
    vals.insert("b".into(), Secret("SHOULD_NOT_APPEAR".into()));
    let expanded = substitute_secrets("prefix-{{secret:a}}-suffix", &vals);
    assert_eq!(expanded, "prefix-{{secret:b}}-suffix");
    let map = build_header_map(&[
        ReqHeader { name: HeaderName::from_static("x-sec"), value: "secret".into(), had_secret: true },
        ReqHeader { name: HeaderName::from_static("x-plain"), value: "plain".into(), had_secret: false },
    ])
    .unwrap();
    assert!(map.get("x-sec").unwrap().is_sensitive());
    assert!(!map.get("x-plain").unwrap().is_sensitive());
}

#[test]
fn pattern_private_matching() {
    assert!(pattern_allows_private("http://localhost:*"));
    assert!(pattern_allows_private("http://localhost:3000"));
    assert!(pattern_allows_private("http://app.localhost:3000"));
    assert!(pattern_allows_private("http://*.localhost:*"));
    assert!(pattern_allows_private("http://*.dev.localhost:*"));
    assert!(pattern_allows_private("http://127.0.0.1:*"));
    assert!(pattern_allows_private("http://[::1]:*"));
    assert!(pattern_allows_private("http://192.168.1.5:8080"));
    assert!(!pattern_allows_private("https://api.example.com"));
    assert!(!pattern_allows_private("https://*.example.com"));
    assert!(!pattern_allows_private("https://localhost.example.com"));
    assert!(!pattern_allows_private("http://8.8.8.8"));
}

// ---------- integration tests against local TCP server ----------

#[tokio::test]
async fn listed_localhost_succeeds_with_default_ua_and_repeated_headers() {
    let (port, recorded) = spawn_server(|_req| {
        let mut resp = MockResponse::ok("hello");
        resp.headers = vec![
            ("X-Dup".into(), "one".into()),
            ("X-Dup".into(), "two".into()),
        ];
        resp
    })
    .await;

    let (core, root) = test_core("localhost");
    let resolver = Arc::new(FakeResolver::new([("localhost", vec![IpAddr::V4(Ipv4Addr::LOCALHOST)])]));
    let http = Http::with_test_deps(core, Arc::new(FakeSecrets::empty()), resolver);
    let origins = Origins::new(vec!["http://localhost:*".into()], BTreeMap::new());
    let asker = Asker::fake(|_| panic!("should not ask"));

    let res = http
        .fetch(
            &test_owner(),
            &origins,
            &asker,
            &json!({ "url": format!("http://localhost:{port}/hi?a=1#frag"), "method": "GET" }),
        )
        .await
        .unwrap();

    assert_eq!(res["url"], format!("http://localhost:{port}/hi?a=1"));
    assert_eq!(res["status"], 200);
    assert_eq!(res["statusText"], "OK");
    assert_eq!(res["redirected"], false);
    assert_eq!(res["body"], json!({ "text": "hello" }));

    let headers = res["headers"].as_array().unwrap();
    let dups: Vec<&str> = headers
        .iter()
        .filter(|h| h[0] == "x-dup")
        .map(|h| h[1].as_str().unwrap())
        .collect();
    assert_eq!(dups, vec!["one", "two"]);

    let sent = recorded.lock().unwrap();
    assert_eq!(sent[0].header("user-agent"), Some("Baton-extension"));
    assert_eq!(sent[0].header("accept-encoding"), None);

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn listed_public_name_resolving_to_private_is_refused() {
    let (port, _) = spawn_server(|_| MockResponse::ok("secret")).await;
    let (core, root) = test_core("rebind");
    // Even if mixed with a public IP, any private IP makes it private.
    let resolver = Arc::new(FakeResolver::new([(
        "api.example.com",
        vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)), IpAddr::V4(Ipv4Addr::LOCALHOST)],
    )]));
    let http = Http::with_test_deps(core, Arc::new(FakeSecrets::empty()), resolver);
    let origins = Origins::new(vec!["http://api.example.com:*".into(), ASK.into()], BTreeMap::new());
    let asker = Asker::fake(|_| panic!("should not fall through to ask"));

    let err = http
        .fetch(&test_owner(), &origins, &asker, &json!({ "url": format!("http://api.example.com:{port}/") }))
        .await
        .unwrap_err();
    assert!(err.contains("내부 네트워크") || err.contains("로컬"), "unexpected error: {err}");

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn unlisted_origin_without_ask_names_origin_and_http_permission() {
    let (core, root) = test_core("unlisted");
    let http = Http::with_test_deps(core, Arc::new(FakeSecrets::empty()), Arc::new(FakeResolver::new([])));
    let origins = Origins::new(vec!["https://allowed.example.com".into()], BTreeMap::new());
    let asker = Asker::fake(|_| panic!("should not ask"));

    let err = http
        .fetch(&test_owner(), &origins, &asker, &json!({ "url": "https://other.example.com/secret?token=abc" }))
        .await
        .unwrap_err();
    assert!(err.contains("https://other.example.com"), "{err}");
    assert!(err.contains("http"), "{err}");
    assert!(!err.contains("token=abc"), "must not leak query: {err}");

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn ask_once_always_deny_and_parallel_dedup() {
    let (port, _) = spawn_server(|_| MockResponse::ok("ok")).await;
    let origin = format!("http://127.0.0.1:{port}");
    let url = format!("{origin}/");

    // 1. Five parallel requests -> only ONE question (Once).
    let (core, root) = test_core("ask-parallel");
    let http = Arc::new(Http::with_test_deps(core, Arc::new(FakeSecrets::empty()), Arc::new(FakeResolver::new([]))));
    let origins = Arc::new(Origins::new(vec![ASK.into()], BTreeMap::new()));
    let asks = Arc::new(AtomicUsize::new(0));
    let asks_c = asks.clone();
    let asker = Asker::fake(move |ask| {
        asks_c.fetch_add(1, Ordering::SeqCst);
        assert_eq!(ask, Ask::Origin { origin: format!("http://127.0.0.1:{port}"), private: true });
        Answer::Once
    });

    let mut handles = Vec::new();
    for _ in 0..5 {
        let (http, origins, asker, url) = (http.clone(), origins.clone(), asker.clone(), url.clone());
        handles.push(tokio::spawn(async move {
            http.fetch(&test_owner(), &origins, &asker, &json!({ "url": url })).await
        }));
    }
    for h in handles {
        assert_eq!(h.await.unwrap().unwrap()["status"], 200);
    }
    assert_eq!(asks.load(Ordering::SeqCst), 1);

    // 2. Deny caches for 10 s without asking again.
    let origins_deny = Origins::new(vec![ASK.into()], BTreeMap::new());
    let deny_asks = Arc::new(AtomicUsize::new(0));
    let deny_asks_c = deny_asks.clone();
    let asker_deny = Asker::fake(move |_| {
        deny_asks_c.fetch_add(1, Ordering::SeqCst);
        Answer::Deny
    });
    assert!(http.fetch(&test_owner(), &origins_deny, &asker_deny, &json!({ "url": url })).await.is_err());
    assert!(http.fetch(&test_owner(), &origins_deny, &asker_deny, &json!({ "url": url })).await.is_err());
    assert_eq!(deny_asks.load(Ordering::SeqCst), 1);

    // 3. Always saves via ext_set_origin and remembers in the run.
    let (core2, root2) = test_core("ask-always");
    install_dummy_ext(&root2, "demo");
    let http2 = Http::with_test_deps(core2.clone(), Arc::new(FakeSecrets::empty()), Arc::new(FakeResolver::new([])));
    let origins_always = Origins::new(vec![ASK.into()], BTreeMap::new());
    let always_asks = Arc::new(AtomicUsize::new(0));
    let always_asks_c = always_asks.clone();
    let asker_always = Asker::fake(move |_| {
        always_asks_c.fetch_add(1, Ordering::SeqCst);
        Answer::Always
    });
    assert!(http2.fetch(&test_owner(), &origins_always, &asker_always, &json!({ "url": url })).await.is_ok());
    assert!(http2.fetch(&test_owner(), &origins_always, &asker_always, &json!({ "url": url })).await.is_ok());
    assert_eq!(always_asks.load(Ordering::SeqCst), 1);

    let installed = ext_list_installed(&core2).await.unwrap();
    let demo = installed.into_iter().find(|e| e.manifest.id == "demo").unwrap();
    assert_eq!(demo.origins.get(&origin), Some(&true));

    // 4. An origin previously saved for public (false) MUST ask again when it becomes private.
    let mut saved_public = BTreeMap::new();
    saved_public.insert(origin.clone(), false);
    let origins_upgrade = Origins::new(vec![ASK.into()], saved_public);
    let upgrade_asks = Arc::new(AtomicUsize::new(0));
    let upgrade_asks_c = upgrade_asks.clone();
    let asker_upgrade = Asker::fake(move |ask| {
        upgrade_asks_c.fetch_add(1, Ordering::SeqCst);
        assert_eq!(ask, Ask::Origin { origin: format!("http://127.0.0.1:{port}"), private: true });
        Answer::Once
    });
    assert!(http2.fetch(&test_owner(), &origins_upgrade, &asker_upgrade, &json!({ "url": url })).await.is_ok());
    assert_eq!(upgrade_asks.load(Ordering::SeqCst), 1);

    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&root2);
}

#[test]
fn a_denied_origin_is_asked_about_again_after_a_while() {
    let (origin, now) = ("https://a.b", Instant::now());
    let denied = HashMap::from([(origin.to_owned(), now + DENY_COOLDOWN)]);
    let state = OriginState { always: BTreeMap::new(), once: BTreeMap::new(), denied };
    let decide = |origin, now| decide_access(&[ASK.into()], &state, origin, false, now);
    assert!(matches!(decide(origin, now + Duration::from_secs(9)), Decision::Deny(_)));
    assert_eq!(decide(origin, now + DENY_COOLDOWN), Decision::Ask);
    assert_eq!(decide("https://c.d", now), Decision::Ask);
}

/// An extension that cancels its request while the user is asked can't have them asked again and again.
#[tokio::test]
async fn an_answer_counts_when_the_request_was_cancelled() {
    let (port, _) = spawn_server(|_| MockResponse::ok("ok")).await;
    let (core, root) = test_core("ask-cancel");
    let http = Arc::new(Http::with_test_deps(core, Arc::new(FakeSecrets::empty()), Arc::new(FakeResolver::new([]))));
    let params = json!({ "url": format!("http://127.0.0.1:{port}/") });

    for allow in [true, false] {
        let origins = Arc::new(Origins::new(vec![ASK.into()], BTreeMap::new()));
        let (host_tx, mut questions) = tokio::sync::mpsc::unbounded_channel();
        let asker = Asker { ext: "demo".into(), run_id: 1, host_tx };
        let send = || {
            let (http, origins, asker, params) = (http.clone(), origins.clone(), asker.clone(), params.clone());
            tokio::spawn(async move { http.fetch(&test_owner(), &origins, &asker, &params).await })
        };

        let first = send();
        let Some(crate::ext::HostMsg::Ask(question)) = questions.recv().await else { panic!("expected a question") };
        first.abort();
        assert!(first.await.unwrap_err().is_cancelled());

        let second = send();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(questions.try_recv().is_err(), "asked again");
        question.reply.send(if allow { Answer::Once } else { Answer::Deny }).unwrap();
        assert_eq!(second.await.unwrap().is_ok(), allow);
        assert!(questions.try_recv().is_err(), "asked again");
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// Only the resolver of the test knows these names, so a second lookup by the client would fail.
#[tokio::test]
async fn connects_to_the_checked_addresses() {
    let (port, _) = spawn_server(|_| MockResponse::ok("ok")).await;
    let (core, root) = test_core("pinned");
    let local = vec![IpAddr::V4(Ipv4Addr::LOCALHOST)];
    let resolver = FakeResolver::new([("pinned.invalid", local.clone()), ("pinned.invalid.", local)]);
    let http = Http::with_test_deps(core, Arc::new(FakeSecrets::empty()), Arc::new(resolver));
    let origins = Origins::new(vec![ASK.into()], BTreeMap::new());
    let asker = Asker::fake(|_| Answer::Once);
    for host in ["pinned.invalid", "PINNED.invalid", "pinned.invalid."] {
        let params = json!({ "url": format!("http://{host}:{port}/") });
        assert_eq!(http.fetch(&test_owner(), &origins, &asker, &params).await.unwrap()["status"], 200, "{host}");
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn cross_origin_redirect_drops_auth_cookie_and_secrets_while_same_origin_keeps_them() {
    let (port_b, rec_b) = spawn_server(|_| MockResponse::ok("from-b")).await;
    let (port_a, rec_a) = spawn_server(move |req| match req.path.split('?').next().unwrap_or("") {
        "/same" => MockResponse::redirect(302, "/same-dest"),
        "/same-dest" => MockResponse::ok("from-a"),
        "/cross" => MockResponse::redirect(302, format!("http://127.0.0.1:{port_b}/dest")),
        _ => MockResponse::ok("other"),
    })
    .await;

    let origin_a = format!("http://127.0.0.1:{port_a}");
    let secrets = Arc::new(FakeSecrets::with([
        (("tok".into(), origin_a.clone()), Ok("super-secret-value".into())),
        (("part".into(), origin_a.clone()), Ok("second-piece".into())),
    ]));
    let (core, root) = test_core("redirects");
    let http = Http::with_test_deps(core, secrets.clone(), Arc::new(FakeResolver::new([])));
    let origins = Origins::new(vec!["http://127.0.0.1:*".into()], BTreeMap::new());
    let asker = Asker::fake(|_| panic!("should not ask"));

    // Same-origin redirect keeps Authorization, Cookie, and expanded secret headers (and expands once).
    let res_same = http
        .fetch(
            &test_owner(),
            &origins,
            &asker,
            &json!({
                "url": format!("{origin_a}/same?q={{{{secret:tok}}}}"),
                "method": "POST",
                "headers": [
                    ["Authorization", "Bearer {{secret:tok}}"],
                    ["X-Multi", "{{secret:tok}}:{{secret:part}}"],
                    ["Cookie", "sid=1"],
                    ["X-Plain", "keep-me"],
                    ["Content-Type", "text/plain"]
                ],
                "body": { "text": "literal {{secret:tok}}" }
            }),
        )
        .await
        .unwrap();

    assert_eq!(res_same["redirected"], true);
    assert_eq!(res_same["url"], format!("{origin_a}/same-dest"));
    assert_eq!(secrets.calls.load(Ordering::SeqCst), 2); // tok + part expanded once

    {
        let a = rec_a.lock().unwrap();
        assert_eq!(a.len(), 2);
        // Hop 1: POST with literal body/query (not expanded) and expanded headers.
        assert_eq!(a[0].method, "POST");
        assert!(a[0].path.contains("secret") && !a[0].path.contains("super-secret-value"));
        assert_eq!(a[0].body, b"literal {{secret:tok}}");
        assert_eq!(a[0].header("authorization"), Some("Bearer super-secret-value"));
        assert_eq!(a[0].header("x-multi"), Some("super-secret-value:second-piece"));
        // Hop 2 (302 from POST): becomes GET, body and Content-Type dropped, same-origin auth/secrets kept.
        assert_eq!(a[1].method, "GET");
        assert!(a[1].body.is_empty());
        assert_eq!(a[1].header("content-type"), None);
        assert_eq!(a[1].header("authorization"), Some("Bearer super-secret-value"));
        assert_eq!(a[1].header("x-multi"), Some("super-secret-value:second-piece"));
        assert_eq!(a[1].header("cookie"), Some("sid=1"));
        assert_eq!(a[1].header("x-plain"), Some("keep-me"));
    }

    // Cross-origin redirect drops Authorization, Cookie, and every secret-bearing header.
    let res_cross = http
        .fetch(
            &test_owner(),
            &origins,
            &asker,
            &json!({
                "url": format!("{origin_a}/cross"),
                "headers": [
                    ["Authorization", "Bearer plain-auth"],
                    ["Cookie", "sid=1"],
                    ["X-Api-Key", "{{secret:tok}}"],
                    ["X-Plain", "still-here"]
                ]
            }),
        )
        .await
        .unwrap();
    assert_eq!(res_cross["redirected"], true);
    assert_eq!(res_cross["body"], json!({ "text": "from-b" }));

    {
        let b = rec_b.lock().unwrap();
        assert_eq!(b.len(), 1);
        assert_eq!(b[0].header("authorization"), None);
        assert_eq!(b[0].header("cookie"), None);
        assert_eq!(b[0].header("x-api-key"), None);
        assert_eq!(b[0].header("x-plain"), Some("still-here"));
    }

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn redirect_to_disallowed_origin_and_modes_and_limit() {
    let (port_b, _) = spawn_server(|_| MockResponse::ok("b")).await;
    let (port_a, rec_a) = spawn_server(move |req| match req.path.as_str() {
        "/to-b" => MockResponse::redirect(302, format!("http://127.0.0.1:{port_b}/")),
        "/loop" => MockResponse::redirect(302, "/loop"),
        "/nowhere" => MockResponse { status: 302, ..MockResponse::ok("nowhere") },
        "/303" => MockResponse::redirect(303, "/done"),
        "/307" => MockResponse::redirect(307, "/done"),
        "/done" => MockResponse::ok("done"),
        _ => MockResponse::ok("ok"),
    })
    .await;

    let origin_a = format!("http://127.0.0.1:{port_a}");
    let (core, root) = test_core("redirect-rules");
    let http = Http::with_test_deps(core, Arc::new(FakeSecrets::empty()), Arc::new(FakeResolver::new([])));
    // Only port A is allowed, not port B.
    let origins = Origins::new(vec![origin_a.clone()], BTreeMap::new());
    let asker = Asker::fake(|_| panic!("should not ask"));

    // Redirect to disallowed origin B is refused.
    let err = http
        .fetch(&test_owner(), &origins, &asker, &json!({ "url": format!("{origin_a}/to-b") }))
        .await
        .unwrap_err();
    assert!(err.contains(&format!("http://127.0.0.1:{port_b}")), "{err}");

    // Manual redirect returns 302 itself with redirected = false.
    let manual = http
        .fetch(
            &test_owner(),
            &origins,
            &asker,
            &json!({ "url": format!("{origin_a}/to-b"), "redirect": "manual" }),
        )
        .await
        .unwrap();
    assert_eq!(manual["status"], 302);
    assert_eq!(manual["redirected"], false);

    // Error redirect mode fails, also when the answer doesn't say where to.
    for path in ["to-b", "nowhere"] {
        let params = json!({ "url": format!("{origin_a}/{path}"), "redirect": "error" });
        assert!(http.fetch(&test_owner(), &origins, &asker, &params).await.is_err(), "{path}");
    }
    let nowhere = json!({ "url": format!("{origin_a}/nowhere") });
    assert_eq!(http.fetch(&test_owner(), &origins, &asker, &nowhere).await.unwrap()["status"], 302);

    // More than 10 redirects fails.
    assert!(http.fetch(&test_owner(), &origins, &asker, &json!({ "url": format!("{origin_a}/loop") })).await.is_err());

    // 303 on HEAD keeps HEAD; 307 on POST keeps POST and body.
    rec_a.lock().unwrap().clear();
    http.fetch(&test_owner(), &origins, &asker, &json!({ "url": format!("{origin_a}/303"), "method": "HEAD" }))
        .await
        .unwrap();
    http.fetch(
        &test_owner(),
        &origins,
        &asker,
        &json!({ "url": format!("{origin_a}/307"), "method": "POST", "body": { "text": "keep" } }),
    )
    .await
    .unwrap();
    {
        let reqs = rec_a.lock().unwrap();
        assert_eq!(reqs[1].method, "HEAD");
        assert_eq!(reqs[3].method, "POST");
        assert_eq!(reqs[3].body, b"keep");
    }

    // https -> http downgrade is refused.
    let https_url = Url::parse("https://example.com/a").unwrap();
    assert!(resolve_redirect_url(&https_url, "http://example.com/b").is_err());

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn baton_own_mcp_port_is_refused() {
    let (core, root) = test_core("mcp-port");
    let orchestra = Orchestra::start(core.clone()).unwrap();
    let mcp_port = orchestra.port();
    core.manage(orchestra);

    let http = Http::with_test_deps(core, Arc::new(FakeSecrets::empty()), Arc::new(FakeResolver::new([])));
    let origins = Origins::new(vec!["http://127.0.0.1:*".into()], BTreeMap::new());
    let asker = Asker::fake(|_| panic!("should not ask"));

    let err = http
        .fetch(&test_owner(), &origins, &asker, &json!({ "url": format!("http://127.0.0.1:{mcp_port}/mcp") }))
        .await
        .unwrap_err();
    assert!(err.contains("내부 포트"), "{err}");

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn body_limits_and_binary_bodies() {
    let oversized = MAX_BODY_BYTES + 1;
    let binary = vec![0xffu8, 0x00, 0xfe, 0x01];
    let binary_resp = binary.clone();
    let (port, recorded) = spawn_server(move |req| match req.path.as_str() {
        "/cl-big" => {
            let mut r = MockResponse::ok("tiny");
            r.headers.push(("Content-Length".into(), oversized.to_string()));
            r
        }
        "/stream-big" => MockResponse {
            status: 200,
            reason: "OK",
            headers: Vec::new(),
            body: vec![b'a'; oversized],
            delay: Duration::ZERO,
            omit_content_length: true,
        },
        "/bin" => MockResponse::ok(binary_resp.clone()),
        _ => MockResponse::ok("ok"),
    })
    .await;

    let origin = format!("http://127.0.0.1:{port}");
    let (core, root) = test_core("bodies");
    let http = Http::with_test_deps(core, Arc::new(FakeSecrets::empty()), Arc::new(FakeResolver::new([])));
    let origins = Origins::new(vec!["http://127.0.0.1:*".into()], BTreeMap::new());
    let asker = Asker::fake(|_| panic!("should not ask"));

    // Request text > 5 MB refused.
    assert!(
        http.fetch(
            &test_owner(),
            &origins,
            &asker,
            &json!({ "url": format!("{origin}/ok"), "method": "POST", "body": { "text": "x".repeat(oversized) } }),
        )
        .await
        .is_err()
    );

    // Request base64 > 5 MB decoded refused.
    let big_b64 = STANDARD.encode(vec![1u8; oversized]);
    assert!(
        http.fetch(
            &test_owner(),
            &origins,
            &asker,
            &json!({ "url": format!("{origin}/ok"), "method": "POST", "body": { "base64": big_b64 } }),
        )
        .await
        .is_err()
    );

    // Response Content-Length > 5 MB refused immediately.
    let err = http
        .fetch(&test_owner(), &origins, &asker, &json!({ "url": format!("{origin}/cl-big") }))
        .await
        .unwrap_err();
    assert!(err.contains("5 MB"), "{err}");

    // Response streamed > 5 MB without Content-Length refused.
    let err = http
        .fetch(&test_owner(), &origins, &asker, &json!({ "url": format!("{origin}/stream-big") }))
        .await
        .unwrap_err();
    assert!(err.contains("5 MB"), "{err}");

    // Binary request (base64) and binary response (non-UTF-8 -> base64).
    let res = http
        .fetch(
            &test_owner(),
            &origins,
            &asker,
            &json!({
                "url": format!("{origin}/bin"),
                "method": "POST",
                "body": { "base64": STANDARD.encode(&binary) }
            }),
        )
        .await
        .unwrap();
    assert_eq!(res["body"], json!({ "base64": STANDARD.encode(&binary) }));
    assert_eq!(recorded.lock().unwrap().last().unwrap().body, binary);

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn timeout_fires_on_slow_server_but_excludes_user_wait() {
    let (port, _) = spawn_server(|req| {
        let mut r = MockResponse::ok("ok");
        if req.path == "/slow" {
            r.delay = Duration::from_millis(400);
        }
        r
    })
    .await;

    let origin = format!("http://127.0.0.1:{port}");
    let (core, root) = test_core("timeout");
    let http = Http::with_test_deps(core, Arc::new(FakeSecrets::empty()), Arc::new(FakeResolver::new([])));
    let origins = Origins::new(vec!["http://127.0.0.1:*".into()], BTreeMap::new());
    let asker = Asker::fake(|_| panic!("should not ask"));

    let err = http
        .fetch(&test_owner(), &origins, &asker, &json!({ "url": format!("{origin}/slow"), "timeout": 80 }))
        .await
        .unwrap_err();
    assert!(err.contains("시간"), "{err}");

    // Waiting 200 ms for the user with an 80 ms HTTP timeout must still succeed on a fast server.
    let origins_ask = Origins::new(vec![ASK.into()], BTreeMap::new());
    let (host_tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let (asked_tx, asked_rx) = oneshot::channel();
    tokio::spawn(async move {
        if let Some(crate::ext::HostMsg::Ask(q)) = rx.recv().await {
            let _ = asked_tx.send(());
            tokio::time::sleep(Duration::from_millis(200)).await;
            let _ = q.reply.send(Answer::Once);
        }
    });
    let delayed_asker = Asker { ext: "demo".into(), run_id: 1, host_tx };
    let res = http
        .fetch(&test_owner(), &origins_ask, &delayed_asker, &json!({ "url": format!("{origin}/fast"), "timeout": 80 }))
        .await
        .unwrap();
    asked_rx.await.unwrap();
    assert_eq!(res["status"], 200);

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn secrets_and_queries_never_leak_in_errors() {
    let (port, _) = spawn_server(|_| MockResponse::ok("ok")).await;
    let origin = format!("http://127.0.0.1:{port}");

    // Secret containing CR/LF fails header building without leaking the secret value.
    let secret_val = "TOP_SECRET_123\r\nX-Injected: yes";
    let secrets = Arc::new(FakeSecrets::with([(
        ("bad".into(), origin.clone()),
        Ok(secret_val.into()),
    )]));
    let (core, root) = test_core("no-leak");
    let http = Http::with_test_deps(core.clone(), secrets, Arc::new(FakeResolver::new([])));
    let origins = Origins::new(vec!["http://127.0.0.1:*".into()], BTreeMap::new());
    let asker = Asker::fake(|_| panic!("should not ask"));

    let err = http
        .fetch(
            &test_owner(),
            &origins,
            &asker,
            &json!({
                "url": format!("{origin}/?api_key=QUERY_SECRET_999"),
                "headers": [["X-Token", "{{secret:bad}}"]]
            }),
        )
        .await
        .unwrap_err();
    assert!(!err.contains("TOP_SECRET_123"), "secret leaked: {err}");
    assert!(!err.contains("X-Token"), "header leaked: {err}");
    assert!(!err.contains("QUERY_SECRET_999"), "query leaked: {err}");

    // Missing secret fails before sending, without leaking query.
    let err2 = http
        .fetch(
            &test_owner(),
            &origins,
            &asker,
            &json!({
                "url": format!("{origin}/?api_key=QUERY_SECRET_999"),
                "headers": [["X-Token", "{{secret:missing}}"]]
            }),
        )
        .await
        .unwrap_err();
    assert!(!err2.contains("QUERY_SECRET_999"), "query leaked: {err2}");

    // Connection refused error never leaks URL query.
    let closed_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let closed_port = closed_listener.local_addr().unwrap().port();
    drop(closed_listener);
    let err3 = http
        .fetch(
            &test_owner(),
            &origins,
            &asker,
            &json!({ "url": format!("http://127.0.0.1:{closed_port}/path?secret=DO_NOT_SHOW") }),
        )
        .await
        .unwrap_err();
    assert!(!err3.contains("DO_NOT_SHOW"), "query leaked: {err3}");

    // DNS rebinding via FakeResolver changing from public to private between calls under Once.
    let resolver = Arc::new(FakeResolver::new([("shift.test", vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))])]));
    let origins_shift = Origins::new(vec![ASK.into()], BTreeMap::new());
    {
        let mut st = origins_shift.state.lock().unwrap();
        st.once.insert(format!("http://shift.test:{port}"), false);
    }
    resolver.set("shift.test", vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]);
    let http_shift = Http::with_test_deps(core, Arc::new(FakeSecrets::empty()), resolver);
    let asked = Arc::new(AtomicUsize::new(0));
    let asked_c = asked.clone();
    let asker_shift = Asker::fake(move |ask| {
        asked_c.fetch_add(1, Ordering::SeqCst);
        assert_eq!(ask, Ask::Origin { origin: format!("http://shift.test:{port}"), private: true });
        Answer::Deny
    });
    assert!(
        http_shift
            .fetch(&test_owner(), &origins_shift, &asker_shift, &json!({ "url": format!("http://shift.test:{port}/") }))
            .await
            .is_err()
    );
    assert_eq!(asked.load(Ordering::SeqCst), 1);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_text_that_would_get_too_long_is_sent_in_another_way() {
    assert_eq!(answer_body(b"a\"b".to_vec()), json!({ "text": "a\"b" }));
    assert_eq!(answer_body(vec![0xff]), json!({ "base64": "/w==" }));
    for byte in [b'"', b'\n', 1, b'a', 0xff] {
        let sent = answer_body(vec![byte; MAX_BODY_BYTES]).to_string().len();
        assert!(sent < baton_ext::protocol::MAX_LINE - 512 * 1024, "{byte}: {sent}");
    }
}
