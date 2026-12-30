use std::collections::BTreeMap;
use std::io::Write as _;
use std::net::Ipv4Addr;

use baton_core::Core;
use baton_core::orchestra::Orchestra;
use baton_ext::origin::ASK;
use rustls::pki_types::PrivateKeyDer;
use rustls::server::WebPkiClientVerifier;
use rustls::{ProtocolVersion, ServerConfig, ServerConnection};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_rustls::TlsAcceptor;

use super::*;
use crate::ext::HostMsg;
use crate::ext_ask::{Answer, Ask, Question};
use crate::ext_net::tests::{FakeResolver, test_core};

// Made for these tests only; nothing trusts them.
const CA: &str = include_str!("../fixtures/throwaway-test-ca.pem");
const OTHER_CA: &str = include_str!("../fixtures/throwaway-test-other-ca.pem");
const CERT: &str = include_str!("../fixtures/throwaway-test-server.pem");
const KEY: &str = include_str!("../fixtures/throwaway-test-server.key");
const CLIENT_CERT: &str = include_str!("../fixtures/throwaway-test-client.pem");
const CLIENT_KEY: &str = include_str!("../fixtures/throwaway-test-client.key");
/// Both self-signed for `localhost` with `KEY`, and marked as an authority.
const SELF_SIGNED: &str = include_str!("../fixtures/throwaway-test-self-signed.pem");
const EXPIRED: &str = include_str!("../fixtures/throwaway-test-expired.pem");

/// An extension with a server to connect to.
struct Demo {
    sockets: Sockets,
    server: TcpListener,
    port: u16,
}

impl Demo {
    async fn new(name: &str, listed: &[&str]) -> Self {
        Self::with(test_core(name).0, listed, Asker::fake(|_| panic!("should not ask"))).await
    }

    async fn with(core: Core, listed: &[&str], asker: Asker) -> Self {
        let local = || vec![IpAddr::V4(Ipv4Addr::LOCALHOST)];
        let resolver = FakeResolver::new([("localhost", local()), ("db.example.com", local())]);
        let listed: Vec<String> = listed.iter().map(|&pattern| pattern.to_owned()).collect();
        let origins = Arc::new(Origins::of_sockets(&listed, BTreeMap::new()));
        let picked = Picked::certificates(core.data_dir(), "demo", "s");
        let sockets = Sockets::new(Arc::new(Net::with_resolver(core, Arc::new(resolver))), origins, Apps::new(Vec::new()), picked, asker);
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = server.local_addr().unwrap().port();
        Self { sockets, server, port }
    }

    fn ask(&mut self, method: &str, params: Value) -> oneshot::Receiver<Result<Value, String>> {
        let (reply, answer) = oneshot::channel();
        self.sockets.request(method, &params, move |result| drop(reply.send(result)));
        answer
    }

    async fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        done(self.ask(method, params)).await
    }

    fn params(&self, id: u64, host: &str, tls: Value) -> Value {
        json!({ "id": id, "host": host, "port": self.port, "tls": tls, "timeout": null })
    }

    /// Connects socket `id` without TLS and gives the server's side.
    async fn open(&mut self, id: u64) -> TcpStream {
        let params = self.params(id, "localhost", Value::Null);
        self.call("socket.connect", params).await.unwrap();
        self.server.accept().await.unwrap().0
    }

    /// Connects with TLS to a server that has the certificate, and gives what both say.
    async fn open_tls(&mut self, id: u64, host: &str, tls: Value) -> (Result<Value, String>, io::Result<ServerTls>) {
        self.open_tls_to(CERT, id, host, tls).await
    }

    async fn open_tls_to(&mut self, cert: &str, id: u64, host: &str, tls: Value) -> (Result<Value, String>, io::Result<ServerTls>) {
        let answer = self.ask("socket.connect", self.params(id, host, tls));
        let peer = self.server.accept().await.unwrap().0;
        tokio::join!(done(answer), acceptor_with(cert).accept(peer))
    }

    async fn write(&mut self, id: u64, data: &[u8]) -> Result<Value, String> {
        self.call("socket.write", write(id, data)).await
    }

    /// Writes until the system takes no more, and gives the write that waits.
    /// Windows takes a whole write at once, however large, so the first may not wait.
    async fn write_until_full(&mut self, id: u64) -> oneshot::Receiver<Result<Value, String>> {
        let data = vec![0; 4_000_000];
        for _ in 0..20 {
            let mut answer = self.ask("socket.write", write(id, &data));
            match tokio::time::timeout(Duration::from_millis(500), &mut answer).await {
                Ok(result) => assert_eq!(result.unwrap(), Ok(Value::Null)),
                Err(_) => return answer,
            }
        }
        panic!("no write had to wait");
    }

    async fn read(&mut self, id: u64) -> Result<Option<Vec<u8>>, String> {
        self.call("socket.read", json!({ "id": id })).await.map(bytes)
    }
}

type ServerTls = tokio_rustls::server::TlsStream<TcpStream>;

/// A request that hangs fails the test.
async fn done(answer: oneshot::Receiver<Result<Value, String>>) -> Result<Value, String> {
    tokio::time::timeout(Duration::from_secs(20), answer).await.expect("no answer").unwrap()
}

fn write(id: u64, data: &[u8]) -> Value {
    json!({ "id": id, "base64": STANDARD.encode(data) })
}

fn bytes(answer: Value) -> Option<Vec<u8>> {
    answer["base64"].as_str().map(|text| STANDARD.decode(text).unwrap())
}

fn acceptor() -> TlsAcceptor {
    acceptor_with(CERT)
}

fn acceptor_with(cert: &str) -> TlsAcceptor {
    let certs = CertificateDer::pem_slice_iter(cert.as_bytes()).map(Result::unwrap).collect();
    let key = PrivateKeyDer::from_pem_slice(KEY.as_bytes()).unwrap();
    let config = ServerConfig::builder_with_provider(Arc::new(ring::default_provider())).with_safe_default_protocol_versions().unwrap();
    TlsAcceptor::from(Arc::new(config.with_no_client_auth().with_single_cert(certs, key).unwrap()))
}

/// The extension's side is gone: the end, or a reset if something was left unread.
async fn assert_closed(peer: &mut TcpStream) {
    let read = async { while peer.read(&mut [0; 4096]).await.is_ok_and(|len| len > 0) {} };
    tokio::time::timeout(Duration::from_secs(5), read).await.expect("still open");
}

#[tokio::test]
async fn data_goes_both_ways_until_each_side_ends() {
    let mut demo = Demo::new("echo", &["localhost:*"]).await;
    let mut peer = demo.open(1).await;
    // A read that waits holds up no write.
    let reading = demo.ask("socket.read", json!({ "id": 1 }));
    assert_eq!(demo.write(1, b"hello").await, Ok(Value::Null));
    let mut got = [0; 5];
    peer.read_exact(&mut got).await.unwrap();
    peer.write_all(&got).await.unwrap();
    assert_eq!(bytes(done(reading).await.unwrap()).unwrap(), b"hello");

    // Writes keep their order, and the end comes after them.
    let writes: Vec<_> = (0..100u8).map(|n| demo.ask("socket.write", write(1, &[n]))).collect();
    assert_eq!(demo.call("socket.end", json!({ "id": 1 })).await, Ok(Value::Null));
    for write in writes {
        assert_eq!(done(write).await, Ok(Value::Null));
    }
    let mut all = Vec::new();
    peer.read_to_end(&mut all).await.unwrap();
    assert_eq!(all, (0..100).collect::<Vec<u8>>());
    assert!(demo.write(1, b"x").await.unwrap_err().contains("end"));

    // Reads go on.
    peer.write_all(b"bye").await.unwrap();
    assert_eq!(demo.read(1).await.unwrap().unwrap(), b"bye");
    drop(peer);
    assert_eq!((demo.read(1).await, demo.read(1).await), (Ok(None), Ok(None)));

    demo.sockets.close(Some(1));
    demo.sockets.close(Some(1));
    demo.sockets.close(None);
    assert_eq!(demo.read(1).await, Err(NOT_OPEN_ERROR.into()));
}

#[tokio::test]
async fn much_data_both_ways_at_once() {
    let mut demo = Demo::new("big", &["localhost:*"]).await;
    let data: Vec<u8> = (0..4_000_000u32).map(|n| (n % 251) as u8).collect();
    for (id, tls) in [(1, false), (2, true)] {
        let mut peer: Stream = if tls {
            let (opened, peer) = demo.open_tls(id, "localhost", json!({ "ca": CA })).await;
            opened.unwrap();
            Box::new(peer.unwrap())
        } else {
            Box::new(demo.open(id).await)
        };
        // Neither side reads before it has begun to write more than the system holds back.
        let sent = data.clone();
        let server = tokio::spawn(async move {
            let (mut reader, mut writer) = tokio::io::split(&mut peer);
            let mut got = vec![0; 2 * sent.len()];
            let (read, written) = tokio::join!(reader.read_exact(&mut got), async {
                writer.write_all(&sent).await?;
                writer.flush().await
            });
            read.unwrap();
            written.unwrap();
            got
        });
        let writes = [demo.ask("socket.write", write(id, &data)), demo.ask("socket.write", write(id, &data))];
        let mut got = Vec::new();
        while got.len() < data.len() {
            let chunk = demo.read(id).await.unwrap().unwrap();
            assert!(!chunk.is_empty() && chunk.len() <= MAX_READ);
            got.extend(chunk);
        }
        assert!(got == data);
        for write in writes {
            done(write).await.unwrap();
        }
        assert!(server.await.unwrap() == [data.clone(), data.clone()].concat());
    }
}

#[tokio::test]
async fn closing_ends_what_waits() {
    let mut demo = Demo::new("close", &["localhost:*"]).await;
    let mut peer = demo.open(1).await;
    let reading = demo.ask("socket.read", json!({ "id": 1 }));
    assert!(demo.read(1).await.unwrap_err().contains("one at a time"));
    demo.sockets.close(Some(1));
    assert_eq!(done(reading).await, Err(CLOSED_ERROR.into()));
    assert_closed(&mut peer).await;

    // While it connects: this server never answers the handshake.
    let connecting = demo.ask("socket.connect", demo.params(2, "localhost", json!({})));
    let mut peer = demo.server.accept().await.unwrap().0;
    assert_eq!(demo.write(2, b"x").await, Err(NOT_READY_ERROR.into()));
    demo.sockets.close(Some(2));
    assert_eq!(done(connecting).await, Err(CLOSED_ERROR.into()));
    assert_closed(&mut peer).await;

    let reused = demo.params(2, "localhost", Value::Null);
    assert!(demo.call("socket.connect", reused).await.unwrap_err().contains("number"));
}

#[tokio::test]
async fn an_answer_counts_when_the_socket_was_closed() {
    let (host_tx, mut questions) = mpsc::unbounded_channel();
    let asker = Asker { ext: "demo".into(), run_id: 1, host_tx };
    let mut demo = Demo::with(test_core("ask").0, &[ASK], asker).await;
    let port = demo.port;
    // The time the user takes doesn't count.
    let mut params = demo.params(1, "db.example.com", Value::Null);
    params["timeout"] = json!(200);
    let connecting = demo.ask("socket.connect", params);
    let Some(HostMsg::Ask(Question { ask, reply, .. })) = questions.recv().await else { panic!("expected a question") };
    assert_eq!(ask, Ask::Origin { origin: format!("tcp://db.example.com:{port}"), private: true });
    demo.sockets.close(Some(1));
    assert_eq!(done(connecting).await, Err(CLOSED_ERROR.into()));

    let mut params = demo.params(2, "db.example.com", Value::Null);
    params["timeout"] = json!(200);
    let connecting = demo.ask("socket.connect", params);
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(questions.try_recv().is_err(), "asked again");
    reply.send(Answer::Once).unwrap();
    assert_eq!(done(connecting).await, Ok(Value::Null));
    assert!(questions.try_recv().is_err(), "asked again");
}

#[tokio::test]
async fn all_end_when_the_extension_stops() {
    let mut demo = Demo::new("stop", &["localhost:*"]).await;
    let mut peers = vec![demo.open(1).await, demo.open(2).await, demo.open(3).await, demo.open(4).await];
    let mut waiting = vec![demo.ask("socket.read", json!({ "id": 2 }))];
    waiting.push(demo.write_until_full(3).await);
    waiting.push(demo.ask("socket.write", write(3, &vec![0; 4_000_000])));
    waiting.push(demo.ask("socket.startTls", json!({ "id": 4 })));
    waiting.push(demo.ask("socket.connect", demo.params(5, "localhost", json!({}))));
    peers.push(demo.server.accept().await.unwrap().0);
    drop(demo);
    for mut peer in peers {
        assert_closed(&mut peer).await;
    }
    for answer in waiting {
        assert_eq!(done(answer).await, Err(CLOSED_ERROR.into()));
    }
}

#[tokio::test]
async fn there_are_limits() {
    let mut demo = Demo::new("limits", &["localhost:*"]).await;
    let _peer = demo.open(1).await;
    assert!(demo.write(1, &vec![0; MAX_WRITE + 1]).await.unwrap_err().contains("5 MB"));
    let first = demo.ask("socket.write", write(1, &vec![0; MAX_WRITE]));
    assert!(demo.write(1, &vec![0; MAX_WRITE]).await.unwrap_err().contains("8 MB"));
    demo.sockets.close(Some(1));
    done(first).await.unwrap_err();

    let _peer = demo.open(2).await;
    let waiting: Vec<_> = (0..MAX_WAITING).map(|_| demo.ask("socket.write", write(2, b""))).collect();
    assert!(demo.read(2).await.unwrap_err().contains("Too many"));
    for answer in waiting {
        done(answer).await.unwrap();
    }

    // One that failed takes no place.
    let failing = demo.params(3, "localhost", json!({ "servername": "not a name" }));
    assert!(demo.call("socket.connect", failing).await.is_err());
    for id in 4..19 {
        demo.open(id).await;
    }
    let one_more = demo.params(19, "localhost", Value::Null);
    assert!(demo.call("socket.connect", one_more.clone()).await.unwrap_err().contains("16 sockets"));
    demo.sockets.close(Some(2));
    assert!(demo.call("socket.connect", one_more).await.is_ok());

    for (key, value) in [("port", json!(0)), ("port", json!(65536)), ("host", json!("a/b")), ("host", json!("")), ("id", json!(-1)), ("tls", json!(true))] {
        let mut params = demo.params(100, "localhost", Value::Null);
        params[key] = value;
        assert!(demo.call("socket.connect", params).await.is_err(), "{key}");
    }
}

#[test]
fn numbers_of_sockets_are_used_once() {
    let mut used = UsedIds::default();
    for id in (0..5000).chain([u64::MAX]) {
        assert!(used.take(id));
        assert!(!used.take(id));
        assert!(used.known.len() <= USED_IDS);
    }
    assert!([0, 3000, 4999].into_iter().all(|id| !used.take(id)));
}

#[tokio::test]
async fn only_permitted_addresses_are_connected_to() {
    let (core, _) = test_core("addresses");
    let orchestra = Orchestra::start(core.clone()).unwrap();
    let own_port = orchestra.port();
    core.manage(orchestra);
    let asker = || Asker::fake(|_| panic!("should not ask"));

    // The name is listed, but as one of the internet.
    let mut demo = Demo::with(core.clone(), &["db.example.com:*", ASK], asker()).await;
    let error = demo.call("socket.connect", demo.params(1, "db.example.com", Value::Null)).await.unwrap_err();
    assert!(error.contains("local network") && !error.contains("127.0.0.1"), "{error}");

    let mut demo = Demo::with(core.clone(), &["127.0.0.1:*"], asker()).await;
    let error = demo.call("socket.connect", demo.params(1, "localhost", Value::Null)).await.unwrap_err();
    assert!(error.contains("socket permission"), "{error}");
    let own = json!({ "id": 2, "host": "127.0.0.1", "port": own_port });
    assert!(demo.call("socket.connect", own).await.unwrap_err().contains("own port"));

    // What the user allowed for web requests.
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = asked.clone();
    let asker = Asker::fake(move |ask| {
        seen.lock().unwrap().push(ask);
        Answer::Deny
    });
    let mut demo = Demo::with(core, &[ASK], asker).await;
    demo.sockets.origins.allow_once(&format!("http://localhost:{}", demo.port), true);
    assert!(demo.call("socket.connect", demo.params(1, "localhost", Value::Null)).await.unwrap_err().contains("denied"));
    assert_eq!(*asked.lock().unwrap(), [Ask::Origin { origin: format!("tcp://localhost:{}", demo.port), private: true }]);
}

/// On several threads, as in the app: checking a certificate gets out of the way there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tls_checks_the_server() {
    let mut demo = Demo::new("tls", &["localhost:*", "127.0.0.1:*"]).await;
    let right = [
        ("localhost", json!({ "ca": CA })),
        ("127.0.0.1", json!({ "ca": CA, "servername": null, "verify": null })),
        ("127.0.0.1", json!({ "ca": format!("{OTHER_CA}{CA}"), "servername": "db.example.com", "verify": true })),
        ("localhost", json!({ "verify": false })),
        ("localhost", json!({ "verify": false, "ca": OTHER_CA, "servername": "wrong.example.com" })),
    ];
    for (id, (host, tls)) in (1..).zip(right) {
        let (opened, peer) = demo.open_tls(id, host, tls.clone()).await;
        assert_eq!(opened, Ok(Value::Null), "{tls}");
        let mut peer = peer.unwrap();
        demo.write(id, b"ping").await.unwrap();
        let mut got = [0; 4];
        peer.read_exact(&mut got).await.unwrap();
        peer.write_all(b"pong").await.unwrap();
        assert_eq!((&got, demo.read(id).await), (b"ping", Ok(Some(b"pong".to_vec()))));

        // The end is told in TLS itself, and reads go on after it.
        demo.call("socket.end", json!({ "id": id })).await.unwrap();
        assert_eq!(peer.read(&mut got).await.unwrap(), 0);
        peer.write_all(b"last").await.unwrap();
        assert_eq!(demo.read(id).await, Ok(Some(b"last".to_vec())));
        if id == 1 {
            // Cut off without its end.
            drop(peer);
            assert!(demo.read(id).await.unwrap_err().contains("cut off"));
        } else {
            peer.shutdown().await.unwrap();
            assert_eq!((demo.read(id).await, demo.read(id).await), (Ok(None), Ok(None)));
        }
    }

    let wrong = [
        (json!({ "ca": OTHER_CA }), "issuer"),
        (json!({ "ca": CA, "servername": "wrong.example.com" }), "for this name"),
        // What the system trusts.
        (json!({}), ""),
    ];
    for (id, (tls, expected)) in (10..).zip(wrong) {
        let error = demo.open_tls(id, "localhost", tls.clone()).await.0.unwrap_err();
        assert!(error.contains(expected), "{tls}: {error}");
        assert_eq!(demo.read(id).await, Err(NOT_OPEN_ERROR.into()));
    }
    for tls in [json!({ "ca": "" }), json!({ "ca": KEY }), json!({ "ca": " ".repeat(MAX_CA + 1) }), json!({ "verify": 0 }), json!({ "servername": "a b" })] {
        let params = demo.params(20, "localhost", tls.clone());
        assert!(demo.call("socket.connect", params).await.is_err(), "{tls}");
    }

    // A server that says nothing.
    let mut params = demo.params(21, "localhost", json!({ "ca": CA }));
    params["timeout"] = json!(100);
    assert!(demo.call("socket.connect", params).await.unwrap_err().contains("timed out"));
}

#[tokio::test]
async fn a_self_signed_certificate_can_be_given() {
    let mut demo = Demo::new("self-signed", &["localhost:*", "127.0.0.1:*"]).await;
    for (id, ca) in [(1, SELF_SIGNED.to_owned()), (2, format!("{CA}{SELF_SIGNED}"))] {
        let (opened, peer) = demo.open_tls_to(SELF_SIGNED, id, "localhost", json!({ "ca": ca })).await;
        assert_eq!(opened, Ok(Value::Null));
        peer.unwrap().write_all(b"hello").await.unwrap();
        assert_eq!(demo.read(id).await, Ok(Some(b"hello".to_vec())));
    }

    let wrong = [
        // Only the very same one is taken, though this one has the same name and key.
        (SELF_SIGNED, "localhost", json!({ "ca": EXPIRED }), "Couldn't verify"),
        (SELF_SIGNED, "localhost", json!({ "ca": CA }), "Couldn't verify"),
        (SELF_SIGNED, "localhost", json!({}), ""),
        (SELF_SIGNED, "127.0.0.1", json!({ "ca": SELF_SIGNED }), "for this name"),
        (SELF_SIGNED, "localhost", json!({ "ca": SELF_SIGNED, "servername": "wrong.example.com" }), "for this name"),
        (EXPIRED, "localhost", json!({ "ca": EXPIRED }), "expired"),
    ];
    for (id, (cert, host, tls, expected)) in (10..).zip(wrong) {
        let error = demo.open_tls_to(cert, id, host, tls.clone()).await.0.unwrap_err();
        assert!(error.contains(expected), "{id}: {error}");
    }
}

#[tokio::test]
async fn tls_starts_on_an_open_connection() {
    let mut demo = Demo::new("start-tls", &["localhost:*"]).await;
    // Like PostgreSQL.
    let mut peer = demo.open(1).await;
    demo.write(1, b"SSLRequest").await.unwrap();
    peer.read_exact(&mut [0; 10]).await.unwrap();
    peer.write_all(b"S").await.unwrap();
    assert_eq!(demo.read(1).await, Ok(Some(b"S".to_vec())));
    let starting = demo.ask("socket.startTls", json!({ "id": 1, "servername": null, "verify": null, "ca": CA }));
    let (started, peer) = tokio::join!(done(starting), acceptor().accept(peer));
    assert_eq!(started, Ok(Value::Null));
    let mut peer = peer.unwrap();
    demo.write(1, b"secret").await.unwrap();
    let mut got = [0; 6];
    peer.read_exact(&mut got).await.unwrap();
    assert_eq!(&got, b"secret");
    assert!(demo.call("socket.startTls", json!({ "id": 1, "ca": CA })).await.unwrap_err().contains("already"));

    // Not while something is under way.
    let _peer = demo.open(2).await;
    let _reading = demo.ask("socket.read", json!({ "id": 2 }));
    assert!(demo.call("socket.startTls", json!({ "id": 2 })).await.unwrap_err().contains("have finished"));
    let _peer = demo.open(3).await;
    let _writing = demo.ask("socket.write", write(3, b"x"));
    assert!(demo.call("socket.startTls", json!({ "id": 3 })).await.unwrap_err().contains("have finished"));
}

/// What someone on the way puts in before TLS starts is never taken for data of the server.
#[tokio::test]
async fn injected_plaintext_fails_the_handshake() {
    let mut demo = Demo::new("injected", &["localhost:*"]).await;
    let mut peer = demo.open(1).await;
    peer.write_all(b"S").await.unwrap();
    assert_eq!(demo.read(1).await, Ok(Some(b"S".to_vec())));
    peer.write_all(b"injected").await.unwrap();
    let starting = demo.ask("socket.startTls", json!({ "id": 1, "ca": CA }));
    let (started, _) = tokio::join!(done(starting), acceptor().accept(peer));
    assert!(started.unwrap_err().contains("TLS"));
    assert_eq!(demo.read(1).await, Err(NOT_OPEN_ERROR.into()));
}

fn mtls_acceptor(client_ca_pem: &str, versions: &[&'static rustls::SupportedProtocolVersion], alpn: &[&[u8]]) -> TlsAcceptor {
    let provider = Arc::new(ring::default_provider());
    let mut roots = RootCertStore::empty();
    for cert in CertificateDer::pem_slice_iter(client_ca_pem.as_bytes()) {
        roots.add(cert.unwrap()).unwrap();
    }
    let verifier = WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider.clone()).build().unwrap();
    let certs = CertificateDer::pem_slice_iter(CERT.as_bytes()).map(Result::unwrap).collect();
    let key = PrivateKeyDer::from_pem_slice(KEY.as_bytes()).unwrap();
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(versions)
        .unwrap()
        .with_client_cert_verifier(verifier)
        .with_single_cert(certs, key)
        .unwrap();
    config.alpn_protocols = alpn.iter().map(|p| p.to_vec()).collect();
    TlsAcceptor::from(Arc::new(config))
}

#[tokio::test]
async fn alpn_negotiation_and_validation() {
    let mut demo = Demo::new("alpn", &["localhost:*"]).await;
    let certs = CertificateDer::pem_slice_iter(CERT.as_bytes()).map(Result::unwrap).collect();
    let key = PrivateKeyDer::from_pem_slice(KEY.as_bytes()).unwrap();
    let mut config = ServerConfig::builder_with_provider(Arc::new(ring::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .unwrap();
    config.alpn_protocols = vec![b"tds/8.0".to_vec()];
    let srv_acceptor = TlsAcceptor::from(Arc::new(config));

    let answer = demo.ask("socket.connect", demo.params(1, "localhost", json!({ "ca": CA, "alpn": ["h2", "tds/8.0"] })));
    let peer = demo.server.accept().await.unwrap().0;
    let (opened, accepted) = tokio::join!(done(answer), srv_acceptor.accept(peer));
    assert_eq!(opened, Ok(Value::Null));
    let mut peer = accepted.unwrap();
    assert_eq!(peer.get_ref().1.alpn_protocol(), Some(b"tds/8.0".as_slice()));
    peer.write_all(b"ok").await.unwrap();
    assert_eq!(demo.read(1).await, Ok(Some(b"ok".to_vec())));

    let too_many: Vec<&str> = vec!["a"; 9];
    let too_long = "a".repeat(256);
    for bad in [
        json!({ "alpn": "tds/8.0" }),
        json!({ "alpn": too_many }),
        json!({ "alpn": [""] }),
        json!({ "alpn": [too_long] }),
        json!({ "alpn": ["가"] }),
        json!({ "alpn": [123] }),
    ] {
        let params = demo.params(20, "localhost", bad.clone());
        assert!(demo.call("socket.connect", params).await.is_err(), "{bad}");
    }
}

#[tokio::test]
async fn client_certificates_mtls_and_errors() {
    let mut demo = Demo::new("mtls", &["localhost:*"]).await;
    let combined = format!("{CLIENT_CERT}\n{CLIENT_KEY}");

    // Both TLS 1.3 and TLS 1.2 succeed with inline cert + key (and combined cert+key).
    for (id, versions, cert_val, key_val) in [
        (1, &[&rustls::version::TLS13][..], CLIENT_CERT, CLIENT_KEY),
        (2, &[&rustls::version::TLS12][..], combined.as_str(), combined.as_str()),
    ] {
        let srv = mtls_acceptor(CLIENT_CERT, versions, &[]);
        let answer = demo.ask("socket.connect", demo.params(id, "localhost", json!({ "ca": CA, "cert": cert_val, "key": key_val })));
        let peer = demo.server.accept().await.unwrap().0;
        let (opened, accepted) = tokio::join!(done(answer), srv.accept(peer));
        assert_eq!(opened, Ok(Value::Null), "id={id}");
        let mut peer = accepted.unwrap();
        demo.write(id, b"hi").await.unwrap();
        let mut got = [0u8; 2];
        peer.read_exact(&mut got).await.unwrap();
        assert_eq!(&got, b"hi");
        peer.write_all(b"yo").await.unwrap();
        assert_eq!(demo.read(id).await, Ok(Some(b"yo".to_vec())));
    }

    // Missing client certificate: TLS 1.2 fails during handshake; TLS 1.3 fails on first read.
    {
        let srv = mtls_acceptor(CLIENT_CERT, &[&rustls::version::TLS12], &[]);
        let answer = demo.ask("socket.connect", demo.params(3, "localhost", json!({ "ca": CA })));
        let peer = demo.server.accept().await.unwrap().0;
        let (opened, _) = tokio::join!(done(answer), srv.accept(peer));
        let err = opened.unwrap_err();
        assert!(err.contains("client certificate"), "{err}");
    }
    {
        let srv = mtls_acceptor(CLIENT_CERT, &[&rustls::version::TLS13], &[]);
        let answer = demo.ask("socket.connect", demo.params(4, "localhost", json!({ "ca": CA })));
        let peer = demo.server.accept().await.unwrap().0;
        let (opened, accepted) = tokio::join!(done(answer), srv.accept(peer));
        assert_eq!(opened, Ok(Value::Null));
        assert!(accepted.is_err());
        let err = demo.read(4).await.unwrap_err();
        assert!(err.contains("client certificate"), "{err}");
    }

    // Untrusted client certificate (signed by CA, not trusted by server's client CA).
    {
        let srv = mtls_acceptor(CLIENT_CERT, &[&rustls::version::TLS13], &[]);
        let answer = demo.ask("socket.connect", demo.params(5, "localhost", json!({ "ca": CA, "cert": CERT, "key": KEY })));
        let peer = demo.server.accept().await.unwrap().0;
        let (opened, accepted) = tokio::join!(done(answer), srv.accept(peer));
        assert_eq!(opened, Ok(Value::Null));
        assert!(accepted.is_err());
        let err = demo.read(5).await.unwrap_err();
        assert!(err.contains("client certificate"), "{err}");
    }

    // Validation and key-error messages.
    let encrypted_pkcs8 = "-----BEGIN ENCRYPTED PRIVATE KEY-----\nAAAA\n-----END ENCRYPTED PRIVATE KEY-----\n";
    let encrypted_traditional = "-----BEGIN RSA PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\nDEK-Info: AES-128-CBC,00\n\nAAAA\n-----END RSA PRIVATE KEY-----\n";
    let bad_cases = [
        (json!({ "ca": CA, "cert": CLIENT_CERT }), "key"),
        (json!({ "ca": CA, "key": CLIENT_KEY }), "cert"),
        (json!({ "ca": CA, "cert": "", "key": CLIENT_KEY }), "no certificate"),
        (json!({ "ca": CA, "cert": CLIENT_CERT, "key": "" }), "no private key"),
        (json!({ "ca": CA, "cert": CLIENT_CERT, "key": encrypted_pkcs8 }), "openssl pkey -in key.pem -out new.pem"),
        (json!({ "ca": CA, "cert": CLIENT_CERT, "key": encrypted_traditional }), "openssl pkey -in key.pem -out new.pem"),
        (json!({ "ca": CA, "cert": " ".repeat(MAX_CA + 1), "key": CLIENT_KEY }), "100 KB"),
        (json!({ "ca": CA, "cert": CLIENT_CERT, "key": " ".repeat(MAX_CA + 1) }), "100 KB"),
    ];
    for (tls, expected) in bad_cases {
        let err = demo.call("socket.connect", demo.params(30, "localhost", tls.clone())).await.unwrap_err();
        assert!(err.contains(expected), "{tls}: {err}");
    }

    // Mismatched key and certificate.
    let err = demo.call("socket.connect", demo.params(31, "localhost", json!({ "ca": CA, "cert": CLIENT_CERT, "key": KEY }))).await.unwrap_err();
    assert!(err.contains("doesn't match"), "{err}");
    assert!(!err.contains("BEGIN PRIVATE KEY"), "leaked key: {err}");
}

#[tokio::test]
async fn picked_pem_files_work_and_never_leak_paths() {
    let (core, tmp) = test_core("picked-pem");
    let ca_path = tmp.join("my-ca.pem");
    let client_path = tmp.join("my-client.pem");
    let bad_path = tmp.join("not-pem.txt");
    let big_path = tmp.join("huge.pem");
    let enc_path = tmp.join("enc.key");
    fs::write(&ca_path, CA).unwrap();
    fs::write(&client_path, format!("{CLIENT_CERT}\n{CLIENT_KEY}")).unwrap();
    fs::write(&bad_path, "just some text").unwrap();
    fs::write(&big_path, format!("{CA}{}", " ".repeat(MAX_CA))).unwrap();
    fs::write(&enc_path, "-----BEGIN ENCRYPTED PRIVATE KEY-----\nAAAA\n-----END ENCRYPTED PRIVATE KEY-----\n").unwrap();

    let next_answer: Arc<Mutex<Answer>> = Arc::new(Mutex::new(Answer::Deny));
    let shared_answer = next_answer.clone();
    let asker = Asker::fake(move |ask| {
        assert_eq!(ask, Ask::PemFile);
        std::mem::replace(&mut *shared_answer.lock().unwrap(), Answer::Deny)
    });
    let mut demo = Demo::with(core.clone(), &["localhost:*"], asker).await;

    // Cancel -> null.
    assert_eq!(demo.call("socket.pickPem", json!({})).await, Ok(Value::Null));

    // Invalid files are refused at pick time.
    *next_answer.lock().unwrap() = Answer::Path(bad_path.clone());
    assert!(demo.call("socket.pickPem", json!({})).await.unwrap_err().contains("PEM"));
    *next_answer.lock().unwrap() = Answer::Path(big_path.clone());
    assert!(demo.call("socket.pickPem", json!({})).await.unwrap_err().contains("100 KB"));
    *next_answer.lock().unwrap() = Answer::Path(enc_path.clone());
    assert!(demo.call("socket.pickPem", json!({})).await.unwrap_err().contains("openssl pkey"));

    // Pick CA and combined client cert+key.
    *next_answer.lock().unwrap() = Answer::Path(ca_path.clone());
    let ca_picked = demo.call("socket.pickPem", json!({})).await.unwrap();
    assert_eq!(ca_picked["name"], "my-ca.pem");
    let ca_id = ca_picked["id"].as_str().unwrap().to_owned();

    *next_answer.lock().unwrap() = Answer::Path(client_path.clone());
    let client_picked = demo.call("socket.pickPem", json!({})).await.unwrap();
    assert_eq!(client_picked["name"], "my-client.pem");
    let client_id = client_picked["id"].as_str().unwrap().to_owned();

    // Connect with mTLS using only `{ file: id }` references.
    let srv = mtls_acceptor(CLIENT_CERT, &[&rustls::version::TLS13], &[]);
    let tls = json!({ "ca": { "file": ca_id }, "cert": { "file": client_id }, "key": { "file": client_id } });
    let answer = demo.ask("socket.connect", demo.params(1, "localhost", tls));
    let peer = demo.server.accept().await.unwrap().0;
    let (opened, accepted) = tokio::join!(done(answer), srv.accept(peer));
    assert_eq!(opened, Ok(Value::Null));
    let mut peer = accepted.unwrap();
    peer.write_all(b"ok").await.unwrap();
    assert_eq!(demo.read(1).await, Ok(Some(b"ok".to_vec())));

    // A database id from `databases.json` must not work as a certificate id.
    let db_picked = Picked::databases(core.data_dir(), "demo", "s");
    let (db_id, _) = db_picked.remember(&ca_path, false, false).unwrap();
    let err = demo.call("socket.connect", demo.params(2, "localhost", json!({ "ca": { "file": db_id } }))).await.unwrap_err();
    assert!(err.contains("certificate or key file"), "{err}");

    // Bad `{ file }` shapes fail without leaking paths.
    let abs = ca_path.to_string_lossy().into_owned();
    for bad in [json!({}), json!({ "file": "" }), json!({ "file": ca_id, "extra": 1 })] {
        assert!(demo.call("socket.connect", demo.params(3, "localhost", json!({ "ca": bad }))).await.is_err());
    }
    let err = demo.call("socket.connect", demo.params(4, "localhost", json!({ "ca": { "file": abs } }))).await.unwrap_err();
    assert!(!err.contains(&abs), "leaked path: {err}");

    // Missing file at connect time reports ONLY its name, never its path.
    fs::remove_file(&client_path).unwrap();
    let err = demo.call("socket.connect", demo.params(5, "localhost", json!({ "ca": CA, "cert": { "file": client_id }, "key": { "file": client_id } }))).await.unwrap_err();
    assert_eq!(err, "File not found: my-client.pem");

    // Replacing with a symlink (Unix) is refused with only the file name.
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&ca_path, &client_path).unwrap();
        let err = demo.call("socket.connect", demo.params(6, "localhost", json!({ "ca": { "file": client_id } }))).await.unwrap_err();
        assert_eq!(err, "Not a file: my-client.pem");
    }
}

#[tokio::test]
async fn tds_start_tls_over_tcp_after_prelogin() {
    let mut demo = Demo::new("tds-tcp", &["localhost:*"]).await;

    // `wrap` in connect({ tls }) is an error, and unknown wrap in startTls is an error.
    assert!(demo.call("socket.connect", demo.params(99, "localhost", json!({ "ca": CA, "wrap": "tds" }))).await.unwrap_err().contains("startTls"));

    let mut peer = demo.open(1).await;
    assert!(demo.call("socket.startTls", json!({ "id": 1, "ca": CA, "wrap": "other" })).await.is_err());

    // 1. Plain PRELOGIN exchange before TLS.
    let prelogin_req = [0x12, 0x01, 0x00, 0x0C, 0, 0, 1, 0, 0xFF, 0x01, 0x02, 0x03];
    let prelogin_rep = [0x04, 0x01, 0x00, 0x0A, 0, 0, 1, 0, 0xAA, 0xBB];
    demo.write(1, &prelogin_req).await.unwrap();
    let mut got_req = [0u8; 12];
    peer.read_exact(&mut got_req).await.unwrap();
    assert_eq!(got_req, prelogin_req);
    peer.write_all(&prelogin_rep).await.unwrap();
    assert_eq!(demo.read(1).await, Ok(Some(prelogin_rep.to_vec())));

    // 2. TLS 1.2 handshake wrapped in TDS packets (also exercising client cert + TDS together).
    let srv_task = tokio::spawn(async move {
        let provider = Arc::new(ring::default_provider());
        let mut roots = RootCertStore::empty();
        roots.add(CertificateDer::from_pem_slice(CLIENT_CERT.as_bytes()).unwrap()).unwrap();
        let verifier = WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider.clone()).build().unwrap();
        let certs = CertificateDer::pem_slice_iter(CERT.as_bytes()).map(Result::unwrap).collect();
        let key = PrivateKeyDer::from_pem_slice(KEY.as_bytes()).unwrap();
        let config = ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS12])
            .unwrap()
            .with_client_cert_verifier(verifier)
            .with_single_cert(certs, key)
            .unwrap();
        let mut conn = ServerConnection::new(Arc::new(config)).unwrap();
        while conn.is_handshaking() {
            let mut msg = Vec::new();
            loop {
                let mut hdr = [0u8; 8];
                peer.read_exact(&mut hdr).await.unwrap();
                assert_eq!(hdr[0], 0x12);
                let len = u16::from_be_bytes([hdr[2], hdr[3]]) as usize;
                let start = msg.len();
                msg.resize(start + len - 8, 0);
                peer.read_exact(&mut msg[start..]).await.unwrap();
                if hdr[1] == 0x01 {
                    break;
                }
            }
            let mut slice = msg.as_slice();
            while !slice.is_empty() {
                conn.read_tls(&mut slice).unwrap();
                conn.process_new_packets().unwrap();
            }
            let mut out = Vec::new();
            while conn.wants_write() {
                conn.write_tls(&mut out).unwrap();
            }
            if !out.is_empty() {
                let total = (8 + out.len()) as u16;
                let mut hdr = [0x12, 0x01, 0, 0, 0, 0, 1, 0];
                hdr[2..4].copy_from_slice(&total.to_be_bytes());
                peer.write_all(&hdr).await.unwrap();
                peer.write_all(&out).await.unwrap();
                peer.flush().await.unwrap();
            }
        }
        assert_eq!(conn.protocol_version(), Some(ProtocolVersion::TLSv1_2));

        // 3. Plain TLS after handshake: read LOGIN7 and send reply.
        let mut login = Vec::new();
        let mut raw = [0u8; 256];
        let mut plain = [0u8; 256];
        while login.len() < 6 {
            let n = peer.read(&mut raw).await.unwrap();
            let mut slice = &raw[..n];
            while !slice.is_empty() {
                conn.read_tls(&mut slice).unwrap();
                conn.process_new_packets().unwrap();
                while let Ok(k) = conn.reader().read(&mut plain) {
                    if k == 0 {
                        break;
                    }
                    login.extend_from_slice(&plain[..k]);
                }
            }
        }
        assert_eq!(login, b"LOGIN7");
        conn.writer().write_all(b"OK-TDS").unwrap();
        let mut reply = Vec::new();
        while conn.wants_write() {
            conn.write_tls(&mut reply).unwrap();
        }
        peer.write_all(&reply).await.unwrap();
        peer.flush().await.unwrap();
    });

    let started = demo
        .call("socket.startTls", json!({ "id": 1, "ca": CA, "cert": CLIENT_CERT, "key": CLIENT_KEY, "wrap": "tds" }))
        .await;
    assert_eq!(started, Ok(Value::Null));
    demo.write(1, b"LOGIN7").await.unwrap();
    assert_eq!(demo.read(1).await, Ok(Some(b"OK-TDS".to_vec())));
    srv_task.await.unwrap();
}

#[test]
fn a_key_with_wide_characters_around_it_is_read() {
    let key = format!("가나다라마 메모\n한글 설명: 암호 없음\n{CLIENT_KEY}");
    assert!(read_private_key(key.as_bytes()).is_ok());
    let locked = format!("설명입니다아\n{CLIENT_KEY}\nProc-Type: 4,ENCRYPTED\n");
    assert_eq!(read_private_key(locked.as_bytes()).err(), Some(encrypted_key_error()));
}
