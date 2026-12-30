use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::oneshot;

use super::*;
use crate::ext_ask::Asker;
use crate::ext_net::tests::test_core;
use crate::ext_net::{Net, Origins};
use crate::ext_picked::Picked;
use crate::ext_socket::Sockets;

const OFF: &str = "Discord isn't running.";

/// The connections of an extension that may connect to Discord, looked for in `places`, never at the real ones.
struct Demo(Sockets);

impl Demo {
    fn new(places: Places) -> Self {
        let apps = Apps { allowed: vec!["discord".into()], places };
        let origins = Arc::new(Origins::of_sockets(&["127.0.0.1:*".into()], BTreeMap::new()));
        let core = test_core("ipc").0;
        let picked = Picked::certificates(core.data_dir(), "demo", "s");
        Self(Sockets::new(Arc::new(Net::new(core)), origins, apps, picked, Asker::fake(|_| panic!("should not ask"))))
    }

    fn ask(&mut self, method: &str, params: Value) -> oneshot::Receiver<Result<Value, String>> {
        let (reply, answer) = oneshot::channel();
        self.0.request(method, &params, move |result| drop(reply.send(result)));
        answer
    }

    async fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        done(self.ask(method, params)).await
    }

    async fn connect(&mut self, id: u64) -> Result<Value, String> {
        self.call("ipc.connect", json!({ "id": id, "app": "discord", "timeout": 5000 })).await
    }
}

/// A request that hangs fails the test.
async fn done(answer: oneshot::Receiver<Result<Value, String>>) -> Result<Value, String> {
    tokio::time::timeout(Duration::from_secs(20), answer).await.expect("no answer").unwrap()
}

/// What both sides say arrives, for an open connection `id`.
async fn assert_echo(demo: &mut Demo, id: u64, peer: &mut (impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin)) {
    let hello = json!({ "base64": STANDARD.encode("hello") });
    assert_eq!(demo.call("socket.write", json!({ "id": id, "base64": hello["base64"] })).await, Ok(Value::Null));
    let mut got = [0; 5];
    peer.read_exact(&mut got).await.unwrap();
    peer.write_all(&got).await.unwrap();
    assert_eq!(demo.call("socket.read", json!({ "id": id })).await, Ok(hello));
}

#[test]
fn every_app_of_the_permission_is_known() {
    assert!(KNOWN.iter().map(|known| known.name).eq(IPC_APPS.iter().copied()));
    let apps = |allowed: &[&str]| Apps::new(allowed.iter().map(|&name| name.to_owned()).collect());
    assert!(apps(&["discord"]).find("discord").is_ok());
    assert!(apps(&[]).find("discord").unwrap_err().contains("ipc permission"));
    for name in ["", "docker", "Discord", "../discord", "/var/run/docker.sock"] {
        assert_eq!(apps(&["discord", name]).find(name).unwrap_err(), "This version of Baton can't connect to that app.");
    }
}

#[cfg(unix)]
mod unix {
    use std::os::unix::fs::symlink;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};

    use tokio::net::{TcpListener, UnixListener, UnixStream};

    use super::*;

    const FLATPAK: &str = "app/com.discordapp.Discord";

    /// In `/tmp` itself, as the path of a socket can't be long.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static SEQ: AtomicUsize = AtomicUsize::new(0);
            let dir = PathBuf::from(format!("/tmp/bt-ipc-{}-{}", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed)));
            std::fs::create_dir(&dir).unwrap();
            Self(dir)
        }

        fn places(&self) -> Places {
            Places { dirs: vec![self.0.clone()], ..Places::of_system() }
        }

        fn at(&self, path: &str) -> PathBuf {
            let path = self.0.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            path
        }

        fn listen(&self, path: &str) -> UnixListener {
            UnixListener::bind(self.at(path)).unwrap()
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    async fn accept(listener: &UnixListener) -> UnixStream {
        tokio::time::timeout(Duration::from_secs(5), listener.accept()).await.expect("not connected to").unwrap().0
    }

    #[test]
    fn candidates_have_an_order() {
        let dirs = ["/run/user/1", "relative", "", "/t/", "/t", "/t/snap.discord", "/run/user/1"].map(PathBuf::from).to_vec();
        let found = Places { dirs, user: 1 }.candidates(&KNOWN[0]);
        let folders = [
            "/run/user/1",
            "/run/user/1/app/com.discordapp.Discord",
            "/run/user/1/snap.discord",
            "/t",
            "/t/app/com.discordapp.Discord",
            "/t/snap.discord",
            "/t/snap.discord/app/com.discordapp.Discord",
            "/t/snap.discord/snap.discord",
        ];
        let expected: Vec<_> = folders.iter().flat_map(|dir| (0..10).map(move |n| Path::new(dir).join(format!("discord-ipc-{n}")))).collect();
        assert_eq!(found.into_iter().map(|candidate| candidate.path).collect::<Vec<_>>(), expected);
        assert_eq!(Places::of_system().dirs.last().unwrap(), Path::new("/tmp"));
    }

    #[tokio::test]
    async fn data_goes_both_ways_until_it_is_closed() {
        let tmp = TempDir::new();
        let mut demo = Demo::new(tmp.places());
        assert_eq!(demo.connect(1).await, Err(OFF.into()));
        assert!(demo.call("socket.read", json!({ "id": 1 })).await.unwrap_err().contains("isn't open"));

        // The later ones are taken only without the earlier ones.
        let mut listeners = Vec::new();
        for (id, path) in (2..).zip([format!("{FLATPAK}/discord-ipc-3"), "discord-ipc-9".into(), "discord-ipc-1".into()]) {
            listeners.push(tmp.listen(&path));
            assert_eq!(demo.connect(id).await, Ok(Value::Null));
            let mut peer = accept(listeners.last().unwrap()).await;
            assert_echo(&mut demo, id, &mut peer).await;

            let error = demo.call("socket.startTls", json!({ "id": id, "servername": "localhost" })).await.unwrap_err();
            assert!(error.contains("startTls"), "{error}");
            assert_echo(&mut demo, id, &mut peer).await;

            assert_eq!(demo.call("socket.end", json!({ "id": id })).await, Ok(Value::Null));
            assert_eq!(peer.read(&mut [0; 8]).await.unwrap(), 0);
            drop(peer);
            assert_eq!(demo.call("socket.read", json!({ "id": id })).await, Ok(Value::Null));
        }
        assert!(demo.connect(2).await.unwrap_err().contains("number"));

        for (wrong, expected) in [(json!({ "id": 9 }), "isn't valid"), (json!({ "id": 9, "app": "docker" }), "can't connect to that app"), (json!({ "id": 9, "app": "discord", "timeout": "1" }), "timeout")] {
            assert!(demo.call("ipc.connect", wrong).await.unwrap_err().contains(expected), "{expected}");
        }
    }

    #[tokio::test]
    async fn what_is_not_a_socket_of_the_user_is_skipped() {
        let tmp = TempDir::new();
        // Another program of the user, which nothing may lead to.
        let other = tmp.listen("other/discord-ipc-0");
        std::fs::write(tmp.at("discord-ipc-0"), "").unwrap();
        symlink(tmp.at("other/discord-ipc-0"), tmp.at("discord-ipc-1")).unwrap();
        // The app isn't running any more. Not a listener: a program another test starts at that moment could inherit it and
        // keep it answering.
        drop(std::os::unix::net::UnixDatagram::bind(tmp.at("discord-ipc-2")).unwrap());
        std::fs::create_dir(tmp.at("discord-ipc-3")).unwrap();
        symlink(tmp.at("other"), tmp.at("snap.discord")).unwrap();
        let mut demo = Demo::new(tmp.places());
        assert_eq!(demo.connect(1).await, Err(OFF.into()));
        // One more name for the same socket. Not every system makes one.
        if std::fs::hard_link(tmp.at("other/discord-ipc-0"), tmp.at("discord-ipc-4")).is_ok() {
            assert_eq!(demo.connect(2).await, Err(OFF.into()));
        }
        assert!(tokio::time::timeout(Duration::from_millis(50), other.accept()).await.is_err());

        let right = tmp.listen("discord-ipc-5");
        assert_eq!(demo.connect(3).await, Ok(Value::Null));
        assert_echo(&mut demo, 3, &mut accept(&right).await).await;
    }

    #[tokio::test]
    async fn sockets_of_other_users_are_skipped() {
        let tmp = TempDir::new();
        let _listener = tmp.listen("discord-ipc-0");
        let places = tmp.places();
        let me = places.user;
        assert!(places.trusts(me) && places.trusts(0) && !places.trusts(me + 1));
        // Whatever root has is taken from anyone.
        if me != 0 {
            assert_eq!(Demo::new(Places { user: me + 1, ..places }).connect(1).await, Err(OFF.into()));
        }
    }

    #[tokio::test]
    async fn the_limit_is_shared_with_sockets_and_all_are_closed_at_the_end() {
        let tmp = TempDir::new();
        let (app, server) = (tmp.listen("discord-ipc-0"), TcpListener::bind("127.0.0.1:0").await.unwrap());
        let port = server.local_addr().unwrap().port();
        let mut demo = Demo::new(tmp.places());
        let mut peers = Vec::new();
        for id in 0..8 {
            assert_eq!(demo.call("socket.connect", json!({ "id": 2 * id, "host": "127.0.0.1", "port": port })).await, Ok(Value::Null));
            assert_eq!(demo.connect(2 * id + 1).await, Ok(Value::Null));
            peers.push(accept(&app).await);
        }
        assert!(demo.connect(16).await.unwrap_err().contains("16 sockets"));
        demo.0.close(Some(0));
        assert_eq!(demo.connect(16).await, Ok(Value::Null));
        peers.push(accept(&app).await);

        let reading = demo.ask("socket.read", json!({ "id": 1 }));
        drop(demo);
        assert!(done(reading).await.unwrap_err().contains("closed"));
        for mut peer in peers {
            let read = tokio::time::timeout(Duration::from_secs(5), peer.read(&mut [0; 8])).await;
            assert_eq!(read.expect("still open").unwrap(), 0);
        }
    }
}

#[cfg(windows)]
mod windows {
    use tokio::net::windows::named_pipe::ServerOptions;

    use super::*;

    #[tokio::test]
    async fn data_goes_both_ways_through_a_pipe() {
        let places = Places { prefix: format!(r"\\.\pipe\baton-test-{}-", std::process::id()) };
        let name = format!("{}discord-ipc-3", places.prefix);
        let mut demo = Demo::new(places);
        assert_eq!(demo.connect(1).await, Err(OFF.into()));

        let mut first = ServerOptions::new().first_pipe_instance(true).create(&name).unwrap();
        assert_eq!(demo.connect(2).await, Ok(Value::Null));
        first.connect().await.unwrap();
        assert_echo(&mut demo, 2, &mut first).await;
        assert!(demo.call("socket.startTls", json!({ "id": 2 })).await.unwrap_err().contains("startTls"));

        // Its only instance is taken, until the app makes another one.
        let mut waiting = demo.ask("ipc.connect", json!({ "id": 3, "app": "discord", "timeout": 10_000 }));
        assert!(tokio::time::timeout(Duration::from_millis(200), &mut waiting).await.is_err());
        let mut second = ServerOptions::new().create(&name).unwrap();
        assert_eq!(done(waiting).await, Ok(Value::Null));
        second.connect().await.unwrap();
        assert_echo(&mut demo, 3, &mut second).await;

        drop(first);
        assert_eq!(demo.call("socket.read", json!({ "id": 2 })).await, Ok(Value::Null));
        drop(demo);
        let read = tokio::time::timeout(Duration::from_secs(5), second.read(&mut [0; 8])).await;
        assert!(!read.expect("still open").is_ok_and(|len| len > 0));
    }
}
