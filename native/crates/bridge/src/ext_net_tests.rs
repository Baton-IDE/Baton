use std::sync::atomic::{AtomicUsize, Ordering};

use baton_core::{Dirs, EventSink, Options};
use serde_json::json;

use super::*;

struct NullSink;

impl EventSink for NullSink {
    fn emit(&self, _event: &str, _payload: Value) {}
}

pub fn test_core(name: &str) -> (Core, std::path::PathBuf) {
    static SEQ: AtomicUsize = AtomicUsize::new(0);
    let id = SEQ.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!("baton-ext-net-{name}-{}-{id}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let dirs = Dirs { config: root.join("config"), data: root.join("data") };
    std::fs::create_dir_all(&dirs.config).unwrap();
    std::fs::create_dir_all(&dirs.data).unwrap();
    let core = Core::new(dirs, "0.0.0-test", Arc::new(NullSink), tokio::runtime::Handle::current(), Options::default());
    (core, root)
}

pub fn install_dummy_ext(root: &std::path::Path, ext_id: &str) {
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

impl Origins {
    pub fn allow_once(&self, origin: &str, private: bool) {
        self.state.lock().unwrap().once.insert(origin.into(), private);
    }
}

pub struct FakeResolver {
    map: Mutex<HashMap<String, Vec<IpAddr>>>,
}

impl FakeResolver {
    pub fn new(entries: impl IntoIterator<Item = (&'static str, Vec<IpAddr>)>) -> Self {
        let map = entries.into_iter().map(|(k, v)| (k.to_owned(), v)).collect();
        Self { map: Mutex::new(map) }
    }

    pub fn set(&self, host: &str, ips: Vec<IpAddr>) {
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
        Box::pin(async move { addrs.ok_or_else(|| "Couldn't find the host address.".to_owned()) })
    }
}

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
fn pattern_private_matching() {
    assert!(pattern_allows_private("http://localhost:*"));
    assert!(pattern_allows_private("http://localhost:3000"));
    assert!(pattern_allows_private("http://app.localhost:3000"));
    assert!(pattern_allows_private("http://*.localhost:*"));
    assert!(pattern_allows_private("http://*.dev.localhost:*"));
    assert!(pattern_allows_private("http://127.0.0.1:*"));
    assert!(pattern_allows_private("http://[::1]:*"));
    assert!(pattern_allows_private("http://192.168.1.5:8080"));
    for local in ["localhost:*", "localhost:5432", "*.localhost:1", "127.0.0.1:5432", "10.0.0.1:*", "[::1]:*", "[::1]:5432", "[fd00::1]:1"] {
        assert!(pattern_allows_private(&format!("tcp://{local}")), "{local}");
    }
    for public in ["db.example.com:5432", "*.example.com:*", "8.8.8.8:53", "[2606:4700::1]:53", "localhost.example.com:1"] {
        assert!(!pattern_allows_private(&format!("tcp://{public}")), "{public}");
    }
    assert!(!pattern_allows_private("https://api.example.com"));
    assert!(!pattern_allows_private("https://*.example.com"));
    assert!(!pattern_allows_private("https://localhost.example.com"));
    assert!(!pattern_allows_private("http://8.8.8.8"));
}

#[test]
fn a_denied_origin_is_asked_about_again_after_a_while() {
    let (origin, now) = ("https://a.b", Instant::now());
    let denied = HashMap::from([(origin.to_owned(), now + DENY_COOLDOWN)]);
    let state = OriginState { always: BTreeMap::new(), once: BTreeMap::new(), srv_granted: 0, denied };
    let decide = |origin, now| decide_access(&[ASK.into()], &state, origin, false, now);
    assert!(matches!(decide(origin, now + Duration::from_secs(9)), Decision::Deny(_)));
    assert_eq!(decide(origin, now + DENY_COOLDOWN), Decision::Ask);
    assert_eq!(decide("https://c.d", now), Decision::Ask);
}

/// `ask` and the answers of one kind of connection don't count for the other.
#[test]
fn web_requests_and_sockets_are_allowed_apart() {
    let (web, socket) = ("http://db.example.com:5432", "tcp://db.example.com:5432");
    for listed in ["db.example.com:5432", "*.example.com:*"] {
        let origins = Origins::of_sockets(&[listed.into()], BTreeMap::new());
        assert!(can_ever_allow(&origins, socket));
        assert!(!can_ever_allow(&origins, web));
        assert!(can_ever_allow(&origins, "dns://db.example.com"));
    }
    let listed = Origins::new(vec!["http://db.example.com:*".into()], BTreeMap::new());
    assert!(!can_ever_allow(&listed, socket));
    assert!(!can_ever_allow(&listed, "dns://db.example.com"));

    let decide = |origins: &Origins, origin| decide_access(&origins.listed, &origins.state.lock().unwrap(), origin, false, Instant::now());
    for (saved, other) in [(web, socket), (socket, web), ("dns://db.example.com", socket), (socket, "dns://db.example.com")] {
        let origins = Origins::of_sockets(&[ASK.into()], BTreeMap::from([(saved.to_owned(), true)]));
        assert_eq!(decide(&origins, saved), Decision::Allow);
        assert_eq!(decide(&origins, other), Decision::Ask);
    }
    assert!(unlisted_origin_error(web).contains("http permission"));
    assert!(unlisted_origin_error(socket).starts_with("To connect to db.example.com:5432, list it in the socket permission"));
    assert_eq!(unlisted_origin_error("dns://db.example.com"), "To look up db.example.com, list it in the socket permission.");
}

/// Only the copy from where the run's came from: what it was always allowed counts, and answers are saved for it.
#[tokio::test]
async fn saved_origins_are_those_of_the_installed_copy() {
    let (core, root) = test_core("saved");
    install_dummy_ext(&root, "demo");
    let saved = async || baton_core::extensions::ext_list_installed(&core).await.unwrap()[0].origins.clone();
    let (first, second) = ("https://a.example", "https://b.example");
    let run = |source: &str| Origins::new(vec![ASK.into()], BTreeMap::new()).saved_for(source);
    let (same, other) = (run("test"), run("elsewhere"));
    ext_set_origin(&core, "demo".into(), first.into(), Some(false)).await.unwrap();

    let deny = Asker::fake(|_| Answer::Deny);
    assert_eq!(authorize_origin(&core, &same, &deny, first, false).await, Ok(()));
    assert!(authorize_origin(&core, &other, &deny, first, false).await.is_err());

    let always = Asker::fake(|_| Answer::Always);
    assert_eq!(authorize_origin(&core, &other, &always, second, false).await, Ok(()));
    assert_eq!(saved().await, BTreeMap::from([(first.to_owned(), false)]));
    assert_eq!(authorize_origin(&core, &same, &always, second, false).await, Ok(()));
    assert_eq!(saved().await.len(), 2);

    ext_set_origin(&core, "demo".into(), first.into(), None).await.unwrap();
    same.forget(first);
    assert!(authorize_origin(&core, &same, &deny, first, false).await.is_err());
    let _ = std::fs::remove_dir_all(root);
}
