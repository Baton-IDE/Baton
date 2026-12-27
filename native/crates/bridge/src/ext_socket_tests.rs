use std::collections::BTreeMap;
use std::net::Ipv4Addr;

use baton_core::Core;
use baton_core::orchestra::Orchestra;
use baton_ext::origin::ASK;
use rustls::ServerConfig;
use rustls::pki_types::PrivateKeyDer;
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
        let origins = Origins::of_sockets(&listed, BTreeMap::new());
        let sockets = Sockets::new(Arc::new(Net::with_resolver(core, Arc::new(resolver))), origins, Apps::new(Vec::new()), asker);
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
