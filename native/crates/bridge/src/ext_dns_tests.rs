use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicUsize, Ordering};

use baton_core::extensions::ext_list_installed;
use baton_ext::origin::ASK;
use serde_json::json;
use tokio::sync::{Notify, mpsc, oneshot};

use super::*;
use crate::ext::HostMsg;
use crate::ext_ask::{Answer, Ask, Question};
use crate::ext_net::Net;
use crate::ext_net::tests::{FakeResolver, install_dummy_ext, test_core};

type Handler = Box<dyn Fn(&str, RecordKind) -> Pin<Box<dyn Future<Output = Result<RawAnswer, String>> + Send>> + Send + Sync>;

struct FakeDns {
    calls: AtomicUsize,
    last_fqdn: Mutex<Option<String>>,
    handler: Handler,
}

impl FakeDns {
    fn new(
        handler: impl Fn(&str, RecordKind) -> Pin<Box<dyn Future<Output = Result<RawAnswer, String>> + Send>> + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self { calls: AtomicUsize::new(0), last_fqdn: Mutex::new(None), handler: Box::new(handler) })
    }

    fn fixed(answer: Result<RawAnswer, String>) -> Arc<Self> {
        Self::new(move |_, _| {
            let answer = answer.clone();
            Box::pin(async move { answer })
        })
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn last_fqdn(&self) -> Option<String> {
        self.last_fqdn.lock().unwrap().clone()
    }
}

impl DnsResolver for FakeDns {
    fn resolve<'a>(
        &'a self,
        fqdn: &'a str,
        kind: RecordKind,
    ) -> Pin<Box<dyn Future<Output = Result<RawAnswer, String>> + Send + 'a>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        *self.last_fqdn.lock().unwrap() = Some(fqdn.to_owned());
        (self.handler)(fqdn, kind)
    }
}

async fn resolve_once(dns: &mut Dns, params: Value) -> Result<Value, String> {
    let (tx, rx) = oneshot::channel();
    dns.resolve(&params, move |res| {
        let _ = tx.send(res);
    });
    rx.await.unwrap()
}

fn srv_req(id: u64, name: &str) -> Value {
    json!({ "id": id, "name": name, "type": "SRV", "timeout": null })
}

fn txt_req(id: u64, name: &str) -> Value {
    json!({ "id": id, "name": name, "type": "TXT", "timeout": null })
}

#[test]
fn names_are_validated_and_subjects_extracted() {
    let ok = [
        ("_mongodb._tcp.cluster0.abcde.mongodb.net", "_mongodb._tcp.cluster0.abcde.mongodb.net.", "cluster0.abcde.mongodb.net"),
        ("_MONGODB._TCP.Cluster0.ABCDE.MongoDB.NET.", "_mongodb._tcp.cluster0.abcde.mongodb.net.", "cluster0.abcde.mongodb.net"),
        ("_dmarc.example.com", "_dmarc.example.com.", "example.com"),
        ("_http-alt._tcp.sub-1.example.com", "_http-alt._tcp.sub-1.example.com.", "sub-1.example.com"),
        ("cluster0.abcde.mongodb.net", "cluster0.abcde.mongodb.net.", "cluster0.abcde.mongodb.net"),
        ("_mongodb._tcp.münchen.de", "_mongodb._tcp.xn--mnchen-3ya.de.", "xn--mnchen-3ya.de"),
        ("münchen.de", "xn--mnchen-3ya.de.", "xn--mnchen-3ya.de"),
        ("a.b", "a.b.", "a.b"),
    ];
    for (input, fqdn, subject) in ok {
        let parsed = parse_dns_name(input).unwrap_or_else(|e| panic!("{input}: {e}"));
        assert_eq!(parsed, ParsedName { fqdn: fqdn.into(), subject: subject.into() }, "{input}");
    }

    // Exact boundary lengths: 63-byte label and 253-byte name are allowed; 64 and 254 are refused.
    let label_63 = "a".repeat(63);
    let label_64 = "a".repeat(64);
    assert!(parse_dns_name(&format!("{label_63}.com")).is_ok());
    assert!(parse_dns_name(&format!("{label_64}.com")).is_err());
    assert!(parse_dns_name(&format!("_{}.example.com", "a".repeat(62))).is_ok());
    assert!(parse_dns_name(&format!("_{}.example.com", "a".repeat(63))).is_err());

    let name_253 = format!("{}.{}.{}.{}", "a".repeat(63), "b".repeat(63), "c".repeat(63), "d".repeat(61));
    assert_eq!(name_253.len(), 253);
    assert!(parse_dns_name(&name_253).is_ok());
    let name_254 = format!("{}.{}.{}.{}", "a".repeat(63), "b".repeat(63), "c".repeat(63), "d".repeat(62));
    assert_eq!(name_254.len(), 254);
    assert!(parse_dns_name(&name_254).is_err());

    let bad = [
        "",
        ".",
        "localhost",
        "_mongodb._tcp.localhost",
        "_mongodb._tcp",
        "_.example.com",
        "_-a.example.com",
        "_a-.example.com",
        "_a_b.example.com",
        "a._tcp.example.com",
        "_service.a._tcp.example.com",
        "foo.bar_baz.com",
        "127.0.0.1",
        "127.0.0.1.",
        "_mongodb._tcp.127.0.0.1",
        "127.1",
        "2130706433",
        "::1",
        "[::1]",
        "a..b.com",
        ".example.com",
        "example.com..",
        "-a.example.com",
        "a-.example.com",
        "*.example.com",
        "example.com:53",
        "a b.com",
        "a\nb.com",
        "a.b/c",
        "a.b?x=1",
        "u@a.b",
    ];
    for input in bad {
        assert!(parse_dns_name(input).is_err(), "should be rejected: {input:?}");
    }
}

#[tokio::test]
async fn permission_pattern_ask_deny_always_and_none() {
    let (core, root) = test_core("dns-perm");
    install_dummy_ext(&root, "demo");

    // 1. Neither matching pattern nor `ask`: refused before touching the resolver, and never leaks `dns://`.
    let resolver = FakeDns::fixed(Ok(RawAnswer::Txt(vec![vec![b"v=1".to_vec()]])));
    let origins = Arc::new(Origins::of_sockets(&["other.example.com:5432".into()], BTreeMap::new()));
    let mut dns = Dns::new(core.clone(), resolver.clone(), origins, Asker::fake(|_| panic!("should not ask")));
    let err = resolve_once(&mut dns, txt_req(1, "_dmarc.example.com")).await.unwrap_err();
    assert_eq!(err, "To look up example.com, list it in the socket permission.");
    assert!(!err.contains("dns://"));
    assert_eq!(resolver.calls(), 0);

    // 2. Exact host pattern (any port) and wildcard pattern allow without asking.
    let origins = Arc::new(Origins::of_sockets(
        &["cluster0.abcde.mongodb.net:27017".into(), "*.example.org:*".into()],
        BTreeMap::new(),
    ));
    let mut dns = Dns::new(core.clone(), resolver.clone(), origins, Asker::fake(|_| panic!("should not ask")));
    assert_eq!(resolve_once(&mut dns, txt_req(1, "cluster0.abcde.mongodb.net")).await.unwrap(), json!([["v=1"]]));
    assert_eq!(resolve_once(&mut dns, txt_req(2, "_dmarc.sub.example.org")).await.unwrap(), json!([["v=1"]]));
    // Wildcard does not cover the parent itself.
    let err = resolve_once(&mut dns, txt_req(3, "example.org")).await.unwrap_err();
    assert_eq!(err, "To look up example.org, list it in the socket permission.");
    assert_eq!(resolver.calls(), 2);

    // 3. `ask` + Deny: asks with `dns://` and `private: false`, denies without exposing `dns://`, enforces cooldown.
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = asked.clone();
    let asker = Asker::fake(move |ask| {
        seen.lock().unwrap().push(ask);
        Answer::Deny
    });
    let resolver = FakeDns::fixed(Ok(RawAnswer::Txt(vec![])));
    let origins = Arc::new(Origins::of_sockets(&[ASK.into()], BTreeMap::new()).saved_for("test"));
    let mut dns = Dns::new(core.clone(), resolver.clone(), origins, asker);
    let err = resolve_once(&mut dns, srv_req(1, "_mongodb._tcp.db.example.net")).await.unwrap_err();
    assert!(!err.contains("dns://"), "{err}");
    assert!(err.contains("db.example.net"), "{err}");
    assert_eq!(resolver.calls(), 0);
    assert_eq!(
        *asked.lock().unwrap(),
        vec![Ask::Origin { origin: "dns://db.example.net".into(), private: false }]
    );
    // Cooldown: refused immediately without asking again or exposing `dns://`.
    let err = resolve_once(&mut dns, srv_req(2, "_mongodb._tcp.db.example.net")).await.unwrap_err();
    assert!(!err.contains("dns://"), "{err}");
    assert_eq!(asked.lock().unwrap().len(), 1);

    // 4. `ask` + Always: saved in InstalledExtension::origins under `dns://` with `private: false`, not asked again.
    let ask_count = Arc::new(AtomicUsize::new(0));
    let count = ask_count.clone();
    let asker = Asker::fake(move |_| {
        count.fetch_add(1, Ordering::SeqCst);
        Answer::Always
    });
    let origins = Arc::new(Origins::of_sockets(&[ASK.into()], BTreeMap::new()).saved_for("test"));
    let mut dns = Dns::new(core.clone(), resolver.clone(), origins, asker);
    assert_eq!(resolve_once(&mut dns, srv_req(1, "_mongodb._tcp.always.example.net")).await.unwrap(), json!([]));
    assert_eq!(resolve_once(&mut dns, txt_req(2, "always.example.net")).await.unwrap(), json!([]));
    assert_eq!(ask_count.load(Ordering::SeqCst), 1);
    let saved = ext_list_installed(&core).await.unwrap()[0].origins.clone();
    assert_eq!(saved.get("dns://always.example.net"), Some(&false));

    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn srv_results_sorted_normalized_and_root_omitted() {
    let (core, root) = test_core("dns-srv-shape");
    let resolver = FakeDns::fixed(Ok(RawAnswer::Srv(vec![
        RawSrv { target: ".".into(), port: 0, priority: 0, weight: 0 },
        RawSrv { target: "Shard-B.ABCDE.MongoDB.Net.".into(), port: 27017, priority: 10, weight: 5 },
        RawSrv { target: "shard-a.abcde.mongodb.net.".into(), port: 27017, priority: 10, weight: 1 },
        RawSrv { target: "primary.abcde.mongodb.net.".into(), port: 27018, priority: 5, weight: 0 },
    ])));
    let origins = Arc::new(Origins::of_sockets(&["cluster0.abcde.mongodb.net:27017".into()], BTreeMap::new()));
    let mut dns = Dns::new(core, resolver.clone(), origins, Asker::fake(|_| panic!("should not ask")));
    let got = resolve_once(&mut dns, srv_req(1, "_mongodb._tcp.cluster0.abcde.mongodb.net")).await.unwrap();
    assert_eq!(resolver.last_fqdn().as_deref(), Some("_mongodb._tcp.cluster0.abcde.mongodb.net."));
    assert_eq!(
        got,
        json!([
            { "name": "primary.abcde.mongodb.net", "port": 27018, "priority": 5, "weight": 0 },
            { "name": "shard-a.abcde.mongodb.net", "port": 27017, "priority": 10, "weight": 1 },
            { "name": "shard-b.abcde.mongodb.net", "port": 27017, "priority": 10, "weight": 5 },
        ])
    );
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn srv_targets_granted_below_parent_only_and_public_only() {
    let (core, root) = test_core("dns-srv-grant");
    let pub_ip = vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))];
    let priv_ip = vec![IpAddr::V4(Ipv4Addr::LOCALHOST)];
    let ip_resolver = Arc::new(FakeResolver::new([
        ("shard0.abcde.mongodb.net", pub_ip.clone()),
        ("deep.sub.abcde.mongodb.net", pub_ip.clone()),
        ("local.abcde.mongodb.net", priv_ip.clone()),
        ("abcde.mongodb.net", pub_ip.clone()),
        ("evilabcde.mongodb.net", pub_ip.clone()),
        ("elsewhere.example.com", pub_ip.clone()),
        ("sibling.com", pub_ip.clone()),
    ]));
    let net = Net::with_resolver(core.clone(), ip_resolver);

    let srv_resolver = FakeDns::new(|fqdn, _| {
        let records = if fqdn == "_mongodb._tcp.cluster0.abcde.mongodb.net." {
            vec![
                RawSrv { target: "shard0.abcde.mongodb.net.".into(), port: 27017, priority: 0, weight: 0 },
                RawSrv { target: "deep.sub.abcde.mongodb.net.".into(), port: 27017, priority: 0, weight: 0 },
                RawSrv { target: "local.abcde.mongodb.net.".into(), port: 27017, priority: 0, weight: 0 },
                RawSrv { target: "abcde.mongodb.net.".into(), port: 27017, priority: 0, weight: 0 },
                RawSrv { target: "evilabcde.mongodb.net.".into(), port: 27017, priority: 0, weight: 0 },
                RawSrv { target: "elsewhere.example.com.".into(), port: 27017, priority: 0, weight: 0 },
            ]
        } else {
            vec![RawSrv { target: "sibling.com.".into(), port: 27017, priority: 0, weight: 0 }]
        };
        Box::pin(async move { Ok(RawAnswer::Srv(records)) })
    });

    // Pattern-only socket permission (NO `ask`, NO wildcard): granted targets still pass `can_ever_allow` and `Net::check`.
    let origins = Arc::new(Origins::of_sockets(
        &["cluster0.abcde.mongodb.net:27017".into(), "two.com:27017".into()],
        BTreeMap::new(),
    ));
    let no_ask = Asker::fake(|_| panic!("should not ask"));
    let mut dns = Dns::new(core.clone(), srv_resolver.clone(), origins.clone(), no_ask.clone());
    resolve_once(&mut dns, srv_req(1, "_mongodb._tcp.cluster0.abcde.mongodb.net")).await.unwrap();
    resolve_once(&mut dns, srv_req(2, "_mongodb._tcp.two.com")).await.unwrap();

    async fn check(
        net: &Net,
        origins: &Origins,
        asker: &Asker,
        origin: &str,
        host: &str,
        port: u16,
    ) -> Result<crate::ext_net::Checked, String> {
        let mut budget = Budget::new(Duration::from_secs(5));
        net.check(origins, asker, &mut budget, origin, Host::Domain(host), port).await
    }

    // Public targets below parent pass on the returned port.
    assert!(check(&net, &origins, &no_ask, "tcp://shard0.abcde.mongodb.net:27017", "shard0.abcde.mongodb.net", 27017).await.is_ok());
    assert!(check(&net, &origins, &no_ask, "tcp://deep.sub.abcde.mongodb.net:27017", "deep.sub.abcde.mongodb.net", 27017).await.is_ok());
    // Wrong port is NOT granted.
    assert!(check(&net, &origins, &no_ask, "tcp://shard0.abcde.mongodb.net:27018", "shard0.abcde.mongodb.net", 27018).await.is_err());
    // Parent itself, suffix trap, unrelated host, and sibling of a 2-label subject are NOT granted.
    for (host, port) in [
        ("abcde.mongodb.net", 27017),
        ("evilabcde.mongodb.net", 27017),
        ("elsewhere.example.com", 27017),
        ("sibling.com", 27017),
    ] {
        let origin = format!("tcp://{host}:{port}");
        assert!(check(&net, &origins, &no_ask, &origin, host, port).await.is_err(), "{origin}");
    }
    // Private IP target without `ask`: refused.
    let err = check(&net, &origins, &no_ask, "tcp://local.abcde.mongodb.net:27017", "local.abcde.mongodb.net", 27017)
        .await
        .err()
        .unwrap();
    assert!(err.contains("local network"), "{err}");

    // HTTP permission (`Origins::new`) is never affected.
    let http_origins = Origins::new(vec!["https://cluster0.abcde.mongodb.net".into()], BTreeMap::new());
    assert!(check(&net, &http_origins, &no_ask, "https://shard0.abcde.mongodb.net", "shard0.abcde.mongodb.net", 443).await.is_err());
    assert!(check(&net, &origins, &no_ask, "http://shard0.abcde.mongodb.net:27017", "shard0.abcde.mongodb.net", 27017).await.is_err());

    // After the run ends (fresh Origins with same listed patterns), the granted target is gone.
    let next_run = Origins::of_sockets(&["cluster0.abcde.mongodb.net:27017".into()], BTreeMap::new());
    assert!(check(&net, &next_run, &no_ask, "tcp://shard0.abcde.mongodb.net:27017", "shard0.abcde.mongodb.net", 27017).await.is_err());

    // With `ask`: SRV asks once, public target connects without asking, private target DOES ask with `private: true`.
    let asks = Arc::new(Mutex::new(Vec::new()));
    let seen = asks.clone();
    let asker = Asker::fake(move |ask| {
        seen.lock().unwrap().push(ask);
        Answer::Once
    });
    let ask_origins = Arc::new(Origins::of_sockets(&[ASK.into()], BTreeMap::new()));
    let mut dns = Dns::new(core.clone(), srv_resolver, ask_origins.clone(), asker.clone());
    resolve_once(&mut dns, srv_req(1, "_mongodb._tcp.cluster0.abcde.mongodb.net")).await.unwrap();
    assert_eq!(asks.lock().unwrap().len(), 1);
    assert!(check(&net, &ask_origins, &asker, "tcp://shard0.abcde.mongodb.net:27017", "shard0.abcde.mongodb.net", 27017).await.is_ok());
    assert_eq!(asks.lock().unwrap().len(), 1, "public SRV target should not ask again");
    assert!(check(&net, &ask_origins, &asker, "tcp://local.abcde.mongodb.net:27017", "local.abcde.mongodb.net", 27017).await.is_ok());
    assert_eq!(
        *asks.lock().unwrap(),
        vec![
            Ask::Origin { origin: "dns://cluster0.abcde.mongodb.net".into(), private: false },
            Ask::Origin { origin: "tcp://local.abcde.mongodb.net:27017".into(), private: true },
        ]
    );

    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn srv_grant_caps_32_per_lookup_and_256_per_run() {
    let (core, root) = test_core("dns-srv-caps");
    let pub_ip = vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))];
    let mut ips = Vec::new();
    for round in 0..10 {
        for idx in 0..40 {
            ips.push((format!("s{round:02}-{idx:02}.abcde.mongodb.net"), pub_ip.clone()));
        }
    }
    let ip_resolver = Arc::new(FakeResolver::new([]));
    for (host, list) in ips {
        ip_resolver.set(&host, list);
    }
    let net = Net::with_resolver(core.clone(), ip_resolver);

    let round_counter = Arc::new(AtomicUsize::new(0));
    let rc = round_counter.clone();
    let srv_resolver = FakeDns::new(move |_, _| {
        let round = rc.fetch_add(1, Ordering::SeqCst);
        let records = (0..40)
            .map(|idx| RawSrv {
                target: format!("s{round:02}-{idx:02}.abcde.mongodb.net."),
                port: 27017,
                priority: 0,
                weight: 0,
            })
            .collect();
        Box::pin(async move { Ok(RawAnswer::Srv(records)) })
    });

    let origins = Arc::new(Origins::of_sockets(&["cluster0.abcde.mongodb.net:27017".into()], BTreeMap::new()));
    let no_ask = Asker::fake(|_| panic!("should not ask"));
    let mut dns = Dns::new(core, srv_resolver, origins.clone(), no_ask.clone());

    // First lookup has 40 targets: first 32 granted, 33rd (index 32) not granted.
    resolve_once(&mut dns, srv_req(1, "_mongodb._tcp.cluster0.abcde.mongodb.net")).await.unwrap();
    let mut b = Budget::new(Duration::from_secs(5));
    assert!(net.check(&origins, &no_ask, &mut b, "tcp://s00-31.abcde.mongodb.net:27017", Host::Domain("s00-31.abcde.mongodb.net"), 27017).await.is_ok());
    assert!(net.check(&origins, &no_ask, &mut b, "tcp://s00-32.abcde.mongodb.net:27017", Host::Domain("s00-32.abcde.mongodb.net"), 27017).await.is_err());

    // 7 more lookups (rounds 1..=7) grant 7 * 32 = 224 more -> 256 total.
    for id in 2..=8 {
        resolve_once(&mut dns, srv_req(id, "_mongodb._tcp.cluster0.abcde.mongodb.net")).await.unwrap();
    }
    assert!(net.check(&origins, &no_ask, &mut b, "tcp://s07-31.abcde.mongodb.net:27017", Host::Domain("s07-31.abcde.mongodb.net"), 27017).await.is_ok());

    // 9th lookup (round 8): already at 256 cap, so even index 0 is NOT granted.
    resolve_once(&mut dns, srv_req(9, "_mongodb._tcp.cluster0.abcde.mongodb.net")).await.unwrap();
    assert!(net.check(&origins, &no_ask, &mut b, "tcp://s08-00.abcde.mongodb.net:27017", Host::Domain("s08-00.abcde.mongodb.net"), 27017).await.is_err());

    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn limits_lossy_utf8_and_empty_answers() {
    let (core, root) = test_core("dns-limits");
    let origins = Arc::new(Origins::of_sockets(&["example.com:*".into()], BTreeMap::new()));
    let no_ask = Asker::fake(|_| panic!("should not ask"));

    // Empty / NXDOMAIN -> []
    let mut dns = Dns::new(core.clone(), FakeDns::fixed(Ok(RawAnswer::Srv(vec![]))), origins.clone(), no_ask.clone());
    assert_eq!(resolve_once(&mut dns, srv_req(1, "_svc._tcp.example.com")).await.unwrap(), json!([]));
    let mut dns = Dns::new(core.clone(), FakeDns::fixed(Ok(RawAnswer::Txt(vec![]))), origins.clone(), no_ask.clone());
    assert_eq!(resolve_once(&mut dns, txt_req(1, "example.com")).await.unwrap(), json!([]));

    // Lossy UTF-8 in TXT
    let txt = FakeDns::fixed(Ok(RawAnswer::Txt(vec![vec![b"ok".to_vec(), vec![0xff, b'!']]])));
    let mut dns = Dns::new(core.clone(), txt, origins.clone(), no_ask.clone());
    assert_eq!(resolve_once(&mut dns, txt_req(1, "example.com")).await.unwrap(), json!([["ok", "\u{FFFD}!"]]));

    // > 100 records -> error (SRV and TXT)
    let many_srv = (0..101)
        .map(|i| RawSrv { target: format!("h{i}.example.com."), port: 1, priority: 0, weight: 0 })
        .collect();
    let mut dns = Dns::new(core.clone(), FakeDns::fixed(Ok(RawAnswer::Srv(many_srv))), origins.clone(), no_ask.clone());
    assert!(resolve_once(&mut dns, srv_req(1, "_svc._tcp.example.com")).await.unwrap_err().contains("too many"));

    let many_txt = (0..101).map(|_| vec![b"x".to_vec()]).collect();
    let mut dns = Dns::new(core.clone(), FakeDns::fixed(Ok(RawAnswer::Txt(many_txt))), origins.clone(), no_ask.clone());
    assert!(resolve_once(&mut dns, txt_req(1, "example.com")).await.unwrap_err().contains("too many"));

    // > 64 KB total -> error
    let big_txt = vec![vec![vec![b'a'; 65 * 1024]]];
    let mut dns = Dns::new(core.clone(), FakeDns::fixed(Ok(RawAnswer::Txt(big_txt))), origins.clone(), no_ask.clone());
    assert!(resolve_once(&mut dns, txt_req(1, "example.com")).await.unwrap_err().contains("too large"));

    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn concurrency_abort_timeout_and_drop() {
    let (core, root) = test_core("dns-ctrl");
    let origins = Arc::new(Origins::of_sockets(&["example.com:*".into()], BTreeMap::new()));
    let no_ask = Asker::fake(|_| panic!("should not ask"));

    // 4 concurrent max, 5th fails, aborting one frees a slot.
    let release = Arc::new(Notify::new());
    let wait = release.clone();
    let hanging = FakeDns::new(move |_, _| {
        let wait = wait.clone();
        Box::pin(async move {
            wait.notified().await;
            Ok(RawAnswer::Txt(vec![]))
        })
    });
    let mut dns = Dns::new(core.clone(), hanging.clone(), origins.clone(), no_ask.clone());
    let mut rxs = Vec::new();
    for id in 1..=4 {
        let (tx, rx) = oneshot::channel();
        dns.resolve(&txt_req(id, "example.com"), move |res| {
            let _ = tx.send(res);
        });
        rxs.push(rx);
    }
    let busy = resolve_once(&mut dns, txt_req(5, "example.com")).await.unwrap_err();
    assert!(busy.contains("4 DNS"), "{busy}");

    dns.abort(Some(1));
    let aborted = rxs.remove(0).await.unwrap().unwrap_err();
    assert_eq!(aborted, ABORTED_ERROR);

    // Slot freed: another lookup can start now.
    let (tx, rx5) = oneshot::channel();
    dns.resolve(&txt_req(5, "example.com"), move |res| {
        let _ = tx.send(res);
    });
    rxs.push(rx5);

    // Dropping Dns cancels all remaining lookups.
    drop(dns);
    for rx in rxs {
        assert_eq!(rx.await.unwrap().unwrap_err(), ABORTED_ERROR);
    }

    // Timeout works.
    let slow = FakeDns::new(|_, _| {
        Box::pin(async {
            tokio::time::sleep(Duration::from_secs(10)).await;
            Ok(RawAnswer::Txt(vec![]))
        })
    });
    let mut dns = Dns::new(core.clone(), slow, origins, no_ask);
    let err = resolve_once(&mut dns, json!({ "id": 1, "name": "example.com", "type": "TXT", "timeout": 20 }))
        .await
        .unwrap_err();
    assert_eq!(err, TIMEOUT_ERROR);

    // Time spent waiting for user answer does NOT consume the timeout budget.
    let (host_tx, mut host_rx) = mpsc::unbounded_channel();
    let asker = Asker { ext: "demo".into(), run_id: 1, host_tx };
    let fast_after_ask = FakeDns::new(|_, _| {
        Box::pin(async {
            tokio::time::sleep(Duration::from_millis(10)).await;
            Ok(RawAnswer::Txt(vec![vec![b"ok".to_vec()]]))
        })
    });
    let ask_origins = Arc::new(Origins::of_sockets(&[ASK.into()], BTreeMap::new()));
    let mut dns = Dns::new(core, fast_after_ask, ask_origins, asker);
    let (tx, rx) = oneshot::channel();
    dns.resolve(&json!({ "id": 1, "name": "example.com", "type": "TXT", "timeout": 80 }), move |res| {
        let _ = tx.send(res);
    });
    let Some(HostMsg::Ask(Question { reply, .. })) = host_rx.recv().await else {
        panic!("expected Ask");
    };
    tokio::time::sleep(Duration::from_millis(150)).await;
    let _ = reply.send(Answer::Once);
    assert_eq!(rx.await.unwrap().unwrap(), json!([["ok"]]));

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn error_messages_never_leak_server_addresses() {
    let err = describe_dns_error(&NetError::Msg("failed to reach 192.168.1.53:53".into()));
    assert!(!err.contains("192.168.1.53"), "{err}");
    let err = describe_dns_error(&NetError::Timeout);
    assert_eq!(err, TIMEOUT_ERROR);
}
