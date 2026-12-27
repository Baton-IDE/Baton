use std::sync::atomic::{AtomicU64, Ordering};

use baton_ext::permissions::Permissions;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

use super::*;

struct Temp(PathBuf);

impl Temp {
    fn new(name: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("baton-ext-server-{name}-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn put(&self, path: &str, text: impl AsRef<[u8]>) -> &Self {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
        self
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// An extension with servers.
struct Demo {
    servers: Servers,
    events: mpsc::UnboundedReceiver<Value>,
    folder: Option<String>,
    next: u64,
}

impl Demo {
    fn new(allowed: Value, folder: Option<&Temp>) -> Self {
        Self::with(allowed, folder, LIMITS)
    }

    fn with(allowed: Value, folder: Option<&Temp>, limits: Limits) -> Self {
        let access = Access::new(Permissions::read(allowed.as_object().unwrap()).unwrap());
        let (tx, events) = mpsc::unbounded_channel();
        let servers = Servers::with_limits(Arc::new(access), move |data| drop(tx.send(data)), limits);
        Self { servers, events, folder: folder.map(|folder| folder.0.to_string_lossy().into_owned()), next: 1 }
    }

    /// One that only the script answers.
    async fn script(limits: Limits) -> (Self, u16) {
        let mut demo = Self::with(json!({ "server": true }), None, limits);
        let port = demo.open(json!(null), json!(null), true).await.unwrap();
        (demo, port)
    }

    async fn open(&mut self, port: Value, files: Value, fetch: bool) -> Result<u16, String> {
        let id = self.next;
        self.next += 1;
        let params = json!({ "id": id, "port": port, "files": files, "fetch": fetch });
        let (tx, rx) = oneshot::channel();
        self.servers.start(&params, self.folder.clone(), move |id, result| drop(tx.send((id, result))))?;
        let (id, result) = soon(rx).await.unwrap();
        self.servers.started(id, result)
    }

    /// The next request that the script is told of.
    async fn asked(&mut self) -> Value {
        soon(self.events.recv()).await.unwrap()
    }

    fn respond(&self, asked: &Value, response: Value) -> Result<(), String> {
        self.servers.respond(&json!({ "request": asked["request"], "response": response }))
    }
}

/// Something that hangs fails the test.
async fn soon<T>(what: impl Future<Output = T>) -> T {
    timeout(Duration::from_secs(10), what).await.expect("took too long")
}

#[derive(Debug, PartialEq)]
struct Got {
    status: u16,
    /// The first line and the headers, without the date.
    head: String,
    body: Vec<u8>,
}

impl Got {
    fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().find_map(|line| line.split_once(": ").filter(|(one, _)| one.eq_ignore_ascii_case(name)).map(|(_, value)| value))
    }

    fn text(&self) -> &str {
        std::str::from_utf8(&self.body).unwrap()
    }
}

/// Sends exactly this, and reads until the server ends the connection.
async fn raw(port: u16, request: impl AsRef<[u8]>) -> Got {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    stream.write_all(request.as_ref()).await.unwrap();
    read(stream).await
}

async fn read(mut stream: TcpStream) -> Got {
    let mut bytes = Vec::new();
    let _ = soon(stream.read_to_end(&mut bytes)).await;
    let end = bytes.windows(4).position(|part| part == b"\r\n\r\n").unwrap_or_else(|| panic!("no answer: {bytes:?}"));
    let head = String::from_utf8_lossy(&bytes[..end]);
    let head = head.lines().filter(|line| !line.starts_with("date: ")).collect::<Vec<_>>().join("\n");
    Got { status: head[9..12].parse().unwrap(), head, body: bytes[end + 4..].to_vec() }
}

fn request(port: u16, method: &str, path: &str, headers: &str) -> String {
    format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n{headers}\r\n")
}

async fn get(port: u16, path: &str, headers: &str) -> Got {
    raw(port, request(port, "GET", path, headers)).await
}

fn all_files() -> Value {
    json!({ "server": true, "files.read": ["**"] })
}

fn dir(dir: &str) -> Value {
    json!({ "dir": dir, "fallback": null })
}

#[tokio::test]
async fn files_are_sent_with_their_type_and_only_what_changed() {
    let temp = Temp::new("files");
    let big: Vec<u8> = (0..700_000u32).map(|n| (n % 251) as u8).collect();
    temp.put("dist/index.html", "<p>root").put("dist/sub/index.html", "sub").put("dist/한 글.TXT", "안녕").put("dist/big.bin", &big);
    temp.put("dist/empty.js", "").put("dist/bare/x.css", "x").put("outside.txt", "no");
    let mut demo = Demo::new(all_files(), Some(&temp));
    let port = demo.open(json!(null), dir("dist"), false).await.unwrap();

    let got = get(port, "/", "").await;
    assert_eq!((got.status, got.text(), got.header("content-type")), (200, "<p>root", Some("text/html; charset=utf-8")));
    assert_eq!((got.header("content-length"), got.header("cache-control")), (Some("7"), Some("no-cache")));
    assert_eq!((got.header("x-content-type-options"), got.header("access-control-allow-origin")), (Some("nosniff"), None));
    let got = get(port, "/%ED%95%9C%20%EA%B8%80.TXT?v=1", "").await;
    assert_eq!((got.text(), got.header("content-type")), ("안녕", Some("text/plain; charset=utf-8")));
    let got = get(port, "/empty.js", "").await;
    assert_eq!((got.status, got.header("content-length"), got.body.len()), (200, Some("0"), 0));
    let got = get(port, "/big.bin", "").await;
    assert!(got.body == big && got.header("content-type") == Some("application/octet-stream"));
    let head = raw(port, request(port, "HEAD", "/big.bin", "")).await;
    assert_eq!((head.status, head.header("content-length"), head.body.len()), (200, Some("700000"), 0));

    // A folder is its page, at the address with a slash at its end.
    assert_eq!(get(port, "/sub/", "").await.text(), "sub");
    let got = get(port, "/sub?a=//b", "").await;
    assert_eq!((got.status, got.header("location")), (308, Some("/sub/?a=//b")));
    for none in ["/bare", "/bare/", "//sub", "//sub/", "/sub//", "//", "/index.html/", "/outside.txt", "/../outside.txt", "/%2e%2e/outside.txt"] {
        assert_eq!(get(port, none, "").await.status, 404, "{none}");
    }

    // The same version isn't sent again.
    let tag = get(port, "/", "").await.header("etag").unwrap().to_owned();
    for known in [tag.clone(), format!("\"x\", W/{tag}"), "*".into()] {
        let got = get(port, "/", &format!("If-None-Match: {known}\r\n")).await;
        assert_eq!((got.status, got.body.len(), got.header("etag")), (304, 0, Some(tag.as_str())));
    }
    temp.put("dist/index.html", "<p>new root");
    assert_eq!(get(port, "/", &format!("If-None-Match: {tag}\r\n")).await.text(), "<p>new root");

    let post = raw(port, request(port, "POST", "/", "Content-Length: 0\r\n")).await;
    assert_eq!((post.status, post.header("allow")), (405, Some("GET, HEAD")));
}

#[tokio::test]
async fn one_range_of_a_file_can_be_asked_for() {
    let temp = Temp::new("range");
    temp.put("a.mp4", "0123456789").put("empty.mp4", "");
    let mut demo = Demo::new(all_files(), Some(&temp));
    let port = demo.open(json!(null), dir(""), false).await.unwrap();
    let tag = get(port, "/a.mp4", "").await.header("etag").unwrap().to_owned();
    let range = async |range: &str| get(port, "/a.mp4", &format!("Range: {range}\r\n")).await;

    for (asked, body, told) in [
        ("bytes=2-4", "234", "bytes 2-4/10"), ("bytes=7-", "789", "bytes 7-9/10"), ("bytes=-2", "89", "bytes 8-9/10"),
        ("bytes=0-99", "0123456789", "bytes 0-9/10"), ("bytes=-99", "0123456789", "bytes 0-9/10"), ("bytes=9-18446744073709551615", "9", "bytes 9-9/10"),
    ] {
        let got = range(asked).await;
        assert_eq!((got.status, got.text(), got.header("content-range")), (206, body, Some(told)), "{asked}");
        assert_eq!(got.header("content-length"), Some(body.len().to_string().as_str()));
    }
    for asked in ["bytes=10-", "bytes=10-11", "bytes=-0"] {
        let got = range(asked).await;
        assert_eq!((got.status, got.header("content-range")), (416, Some("bytes */10")), "{asked}");
    }
    for asked in ["bytes=0-1,3-4", "bytes=4-2", "bytes=a-b", "bytes=-", "bytes=+1-2", "lines=1-2", "bytes=1-2\r\nRange: bytes=3-4"] {
        assert_eq!(range(asked).await.status, 200, "{asked}");
    }
    let got = range(&format!("bytes=1-1\r\nIf-Range: {tag}")).await;
    assert_eq!((got.status, got.text()), (206, "1"));
    assert_eq!(range("bytes=1-1\r\nIf-Range: \"old\"").await.status, 200);
    assert_eq!(get(port, "/empty.mp4", "Range: bytes=0-\r\n").await.status, 416);
}

#[tokio::test]
async fn files_that_may_not_be_shown_look_like_missing_ones() {
    let temp = Temp::new("hidden");
    for path in [".env", ".env.local", "site/.git/config", "site/.git/index.html", "site/key.pem", "private/a.txt", "private/index.html", "site/a.txt"] {
        temp.put(path, "secret");
    }
    let elsewhere = Temp::new("elsewhere");
    elsewhere.put("a.txt", "secret").put("index.html", "secret");
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink(&elsewhere.0, temp.0.join("site/out")).unwrap();
        symlink(elsewhere.0.join("a.txt"), temp.0.join("site/out.txt")).unwrap();
        symlink("../private/a.txt", temp.0.join("site/in.txt")).unwrap();
        symlink("../.env", temp.0.join("site/env.txt")).unwrap();
        symlink("a.txt", temp.0.join("site/ok.txt")).unwrap();
    }
    let mut demo = Demo::new(json!({ "server": true, "files.read": ["site/**", ".env*"] }), Some(&temp));
    let port = demo.open(json!(null), dir(""), false).await.unwrap();
    let missing = get(port, "/site/nothing", "").await;
    assert_eq!(missing.status, 404);
    #[cfg(unix)]
    assert_eq!(get(port, "/site/ok.txt", "").await.text(), "secret");
    for path in [
        "/.env", "/.ENV", "/.env.local", "/%2eenv", "/site/.git/config", "/site/.git/", "/site/.git", "/site/key.pem", "/private/a.txt", "/private",
        "/private/", "/site/../.env", "/site/%2e%2e/.env", "/site/..%2f.env", "/site/%2E%2E%2F.env", "/site/%252e%252e/.env", "/site/..%5c.env",
        "/site%2fa.txt", "/site/a.txt%00", "/site/a.txt%", "/site/a.txt%2", "/site/a.txt%zz", "/site/a.txt%+1", "/site/%ff", "/site/a.txt::$DATA",
        "/site/a.txt.", "/site/a.txt%20", "/./site/a.txt", "/site/out", "/site/out/", "/site/out/a.txt", "/site/out.txt", "/site/in.txt", "/site/env.txt",
    ] {
        assert_eq!(get(port, path, "").await, missing, "{path}");
    }
    assert_eq!(get(port, "/site/a.txt", "").await.text(), "secret");
}

#[tokio::test]
async fn only_this_computer_and_its_own_pages_are_answered() {
    let temp = Temp::new("sender");
    temp.put("a.txt", "x");
    let mut demo = Demo::new(all_files(), Some(&temp));
    let port = demo.open(json!(null), dir(""), true).await.unwrap();
    assert!(TcpListener::bind(("127.0.0.1", port)).await.is_err());

    let with_host = |hosts: &str| format!("GET /a.txt HTTP/1.1\r\n{hosts}Connection: close\r\n\r\n");
    for host in [format!("127.0.0.1:{port}"), format!("localhost:{port}"), format!("LocalHost:{port}")] {
        assert_eq!(raw(port, with_host(&format!("Host: {host}\r\n"))).await.status, 200, "{host}");
    }
    let own = format!("Host: localhost:{port}\r\n");
    for hosts in [
        String::new(), "Host: \r\n".into(), "Host: localhost\r\n".into(), format!("Host: localhost:{}\r\n", port - 1), format!("Host: evil.com:{port}\r\n"),
        format!("Host: localhost.evil.com:{port}\r\n"), format!("Host: 127.0.0.1:{port}@evil.com\r\n"), format!("Host: [::1]:{port}\r\n"),
        format!("Host: 0.0.0.0:{port}\r\n"), format!("{own}{own}"), format!("{own}Host: evil.com\r\n"),
    ] {
        assert_eq!(raw(port, with_host(&hosts)).await.status, 403, "{hosts}");
    }
    assert_eq!(raw(port, "GET /a.txt HTTP/1.0\r\n\r\n").await.status, 403);
    for line in [format!("GET http://localhost:{port}/a.txt"), "GET http://evil.com/a.txt".into(), format!("CONNECT localhost:{port}"), "OPTIONS *".into()] {
        assert_eq!(raw(port, format!("{line} HTTP/1.1\r\n{own}\r\n")).await.status, 400, "{line}");
    }

    let origin = |origin: &str| format!("Origin: {origin}\r\n");
    for ok in ["http://localhost", "https://localhost:5173", "http://127.0.0.1:1", &format!("http://127.0.0.1:{port}")] {
        // The origin decides, also for a page of `localhost` that asks `127.0.0.1`.
        let got = get(port, "/a.txt", &format!("{}Sec-Fetch-Site: cross-site\r\n", origin(ok))).await;
        assert_eq!((got.status, got.header("access-control-allow-origin")), (200, None), "{ok}");
    }
    for bad in [
        "null", "", "http://evil.com", "http://localhost.evil.com", "http://localhost:80.evil.com", "http://localhost@evil.com", "http://localhost:",
        "http://localhost:99999", "http://localhost/", "ftp://localhost", "file://", "http://127.0.0.2", "http://localhost\r\nOrigin: http://localhost",
    ] {
        assert_eq!(get(port, "/a.txt", &origin(bad)).await.status, 403, "{bad}");
    }

    let from = |site: &str, mode: &str, dest: &str| format!("Sec-Fetch-Site: {site}\r\nSec-Fetch-Mode: {mode}\r\nSec-Fetch-Dest: {dest}\r\n");
    for (headers, status) in [
        (from("same-origin", "cors", "empty"), 200), (from("none", "navigate", "document"), 200), (from("cross-site", "navigate", "document"), 200),
        (from("cross-site", "no-cors", "script"), 403), (from("cross-site", "navigate", "iframe"), 403), (from("cross-site", "cors", "document"), 403),
        ("Sec-Fetch-Site: Cross-Site\r\n".into(), 403), ("Sec-Fetch-Site: none\r\nSec-Fetch-Site: cross-site\r\n".into(), 403),
    ] {
        assert_eq!(get(port, "/a.txt", &headers).await.status, status, "{headers}");
    }
    let form = format!("{}Content-Length: 0\r\n", from("cross-site", "navigate", "document"));
    assert_eq!(raw(port, request(port, "POST", "/a", &form)).await.status, 403);
    // The script hears of none of them.
    assert!(demo.events.try_recv().is_err());
}

#[tokio::test]
async fn the_script_answers_what_is_no_file() {
    let temp = Temp::new("script");
    temp.put("a.txt", "file").put("app.html", "app");
    let mut demo = Demo::new(all_files(), Some(&temp));
    let port = demo.open(json!(null), json!({ "dir": "", "fallback": "app.html" }), true).await.unwrap();
    assert_eq!(get(port, "/a.txt", "").await.text(), "file");

    // With text in, and binary out.
    let sent = request(port, "POST", "/a.txt?q=%20", "X-One: 1\r\nx-one: 둘\r\nTE: x\r\nUpgrade: websocket\r\nContent-Length: 6\r\n") + "안녕";
    let client = tokio::spawn(raw(port, sent));
    let asked = demo.asked().await;
    let headers = json!([["host", format!("127.0.0.1:{port}")], ["x-one", "1"], ["x-one", "둘"], ["content-length", "6"]]);
    let expected = json!({
        "server": 1, "request": 1, "method": "POST", "url": format!("http://127.0.0.1:{port}/a.txt?q=%20"), "headers": headers, "body": { "text": "안녕" },
    });
    assert_eq!(asked, expected);
    let headers = json!([
        ["Set-Cookie", "a=1"], ["set-cookie", "b=2"], ["Access-Control-Allow-Origin", "*"], ["Content-Length", "999"], ["Transfer-Encoding", "chunked"],
        ["Connection", "upgrade"], ["Upgrade", "x"],
    ]);
    let body = json!({ "base64": STANDARD.encode([0, 255, 1]) });
    demo.respond(&asked, json!({ "status": 201, "statusText": "Made it", "headers": headers, "body": body })).unwrap();
    let got = client.await.unwrap();
    assert!(got.head.starts_with("HTTP/1.1 201 Made it\n"), "{}", got.head);
    assert_eq!((got.body.as_slice(), got.header("content-length")), ([0, 255, 1].as_slice(), Some("3")));
    assert!(got.head.contains("set-cookie: a=1\nset-cookie: b=2") && got.header("access-control-allow-origin") == Some("*"), "{}", got.head);
    assert!(got.header("transfer-encoding").is_none() && got.header("upgrade").is_none() && got.header("connection") == Some("close"));
    // It is over, so another answer changes nothing.
    assert_eq!(demo.respond(&asked, json!({ "status": 1 })), Ok(()));

    // Binary in chunks.
    let head = request(port, "PUT", "/", "Transfer-Encoding: chunked\r\n");
    let client = tokio::spawn(raw(port, [head.as_bytes(), b"2\r\n\xff\x00\r\n1\r\n\x01\r\n0\r\n\r\n"].concat()));
    let asked = demo.asked().await;
    assert_eq!((&asked["request"], &asked["body"]), (&json!(2), &json!({ "base64": STANDARD.encode([255, 0, 1]) })));
    demo.respond(&asked, json!({ "status": 204, "statusText": "", "headers": [], "body": { "text": "dropped" } })).unwrap();
    let got = client.await.unwrap();
    assert_eq!((got.status, got.body.len()), (204, 0));

    // Nothing of its body for HEAD.
    let client = tokio::spawn(raw(port, request(port, "HEAD", "/x", "")));
    let asked = demo.asked().await;
    assert_eq!((&asked["method"], &asked["body"]), (&json!("HEAD"), &Value::Null));
    demo.respond(&asked, json!({ "status": 200, "statusText": null, "headers": [], "body": { "text": "12345" } })).unwrap();
    let got = client.await.unwrap();
    assert_eq!((got.status, got.body.len()), (200, 0));

    // What it leaves to us.
    for (method, accept, status, body) in [
        ("GET", "Accept: a/b, Text/HTML;q=1\r\n", 200, "app"), ("HEAD", "Accept: text/html\r\n", 200, ""), ("GET", "Accept: */*\r\n", 404, "Not found."),
        ("GET", "", 404, "Not found."), ("DELETE", "Accept: text/html\r\n", 404, "Not found."),
    ] {
        let client = tokio::spawn(raw(port, request(port, method, "/route", accept)));
        let asked = demo.asked().await;
        demo.respond(&asked, Value::Null).unwrap();
        let got = client.await.unwrap();
        assert_eq!((got.status, got.text()), (status, body), "{method} {accept}");
    }
    assert!(demo.servers.run.asked().waiting.is_empty());
}

#[tokio::test]
async fn failed_and_invalid_answers_tell_the_client_nothing() {
    let (mut demo, port) = Demo::script(LIMITS).await;
    let ok = |name: &str, value: Value| {
        let mut response = json!({ "status": 200, "statusText": "", "headers": [], "body": null });
        response[name] = value;
        response
    };
    let many: Vec<_> = (0..201).map(|_| ["a", "b"]).collect();
    let mut failed = None;
    for (response, error) in [
        (json!("error"), None), (ok("status", json!(101)), Some("status")), (ok("status", json!(600)), Some("status")), (ok("status", json!("200")), Some("status")),
        (ok("statusText", json!("a\r\nb: c")), Some("statusText")), (ok("headers", json!([["a b", "c"]])), Some("header name")),
        (ok("headers", json!([["a", "b\r\nc: d"]])), Some("header value")), (ok("headers", json!([["a"]])), Some("isn't valid")), (ok("headers", json!("a")), Some("isn't valid")),
        (ok("headers", json!(many)), Some("200 headers")), (ok("headers", json!([["a", "x".repeat(65536)]])), Some("64 KB")),
        (ok("body", json!({ "text": "x".repeat(MAX_BODY_BYTES + 1) })), Some("5 MB")), (ok("body", json!({ "base64": "!" })), Some("isn't valid")),
        (ok("body", json!({ "base64": STANDARD.encode(vec![0; MAX_BODY_BYTES + 1]) })), Some("5 MB")), (ok("body", json!("text")), Some("isn't valid")),
    ] {
        let client = tokio::spawn(get(port, "/", ""));
        let asked = demo.asked().await;
        let result = if response == "error" {
            demo.servers.respond(&json!({ "request": asked["request"], "error": true }))
        } else {
            demo.respond(&asked, response)
        };
        assert!(match error {
            Some(error) => result.as_ref().is_err_and(|result| result.contains(error)),
            None => result.is_ok(),
        }, "{error:?}: {result:?}");
        let got = client.await.unwrap();
        assert_eq!(got.status, 500, "{error:?}");
        assert_eq!(*failed.get_or_insert(got.body.clone()), got.body);
    }
    assert!(demo.servers.respond(&json!({})).is_err());
    assert_eq!(demo.servers.respond(&json!({ "request": 999 })), Ok(()));
    // The largest that is allowed.
    let client = tokio::spawn(get(port, "/", ""));
    let asked = demo.asked().await;
    demo.respond(&asked, ok("body", json!({ "text": "x".repeat(MAX_BODY_BYTES) }))).unwrap();
    assert_eq!(client.await.unwrap().body.len(), MAX_BODY_BYTES);
}

#[tokio::test]
async fn requests_have_limits_of_time_and_size() {
    let limits = Limits { head_time: Duration::from_millis(150), answer_time: Duration::from_millis(400), ..LIMITS };
    let (mut demo, port) = Demo::script(limits).await;
    // Nobody answers, or the body doesn't come.
    let (late, stuck) = tokio::join!(get(port, "/", ""), raw(port, request(port, "POST", "/", "Content-Length: 9\r\n") + "x"));
    assert_eq!((late.status, stuck.status), (504, 408));
    let asked = demo.asked().await;
    assert_eq!(demo.respond(&asked, Value::Null), Ok(()));
    assert!(demo.servers.run.asked().waiting.is_empty());

    // A head that never ends, and a connection that isn't used any more.
    for start in ["", "GET / HTTP/1.1\r\nHost: "] {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        stream.write_all(start.as_bytes()).await.unwrap();
        let _ = soon(stream.read_to_end(&mut Vec::new())).await;
    }
    assert_eq!(get(port, "/", &format!("A: {}\r\n", "x".repeat(MAX_HEAD))).await.status, 431);

    // Too much is refused as soon as that is known.
    let refused = raw(port, request(port, "POST", "/", &format!("Content-Length: {}\r\n", MAX_BODY_BYTES + 1))).await;
    assert_eq!((refused.status, refused.header("connection")), (413, Some("close")));
    let mut chunked = request(port, "POST", "/", "Transfer-Encoding: chunked\r\n").into_bytes();
    chunked.extend(format!("{:x}\r\n", MAX_BODY_BYTES + 1).bytes().chain(std::iter::repeat_n(b'x', MAX_BODY_BYTES + 1)));
    assert_eq!(raw(port, chunked).await.status, 413);
    // It is told also to a client that only listens after sending it all.
    let len = 3 * MAX_BODY_BYTES;
    let large = request(port, "POST", "/", &format!("Content-Length: {len}\r\n")) + &"x".repeat(len);
    assert_eq!(raw(port, large).await.status, 413);
    assert!(demo.events.try_recv().is_err());
}

#[tokio::test]
async fn requests_wait_for_a_place_that_a_lost_client_gives_back() {
    let limits = Limits { answering: 2, connections: 4, ..LIMITS };
    let (mut demo, port) = Demo::script(limits).await;
    // One more server, as the limits are for all together.
    let other = demo.open(json!(null), json!(null), true).await.unwrap();
    let open = async |port: u16, path: &str| {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        stream.write_all(request(port, "GET", path, "").as_bytes()).await.unwrap();
        stream
    };
    let one = open(port, "/1").await;
    demo.asked().await;
    let two = open(other, "/2").await;
    let asked = demo.asked().await;
    assert_eq!((&asked["server"], &asked["request"]), (&json!(2), &json!(2)));
    let three = open(port, "/3").await;
    assert!(timeout(Duration::from_millis(100), demo.events.recv()).await.is_err());
    drop(one);
    let third = demo.asked().await;
    assert!(third["url"].as_str().unwrap().ends_with("/3"));

    // Only so many connections; the next is served once one has ended.
    let (four, five) = (open(port, "/4").await, open(port, "/5").await);
    let six = open(port, "/6").await;
    let none = json!({ "status": 200, "statusText": "", "headers": [], "body": null });
    demo.respond(&asked, none.clone()).unwrap();
    demo.respond(&third, none.clone()).unwrap();
    for _ in 0..3 {
        let asked = demo.asked().await;
        demo.respond(&asked, none.clone()).unwrap();
    }
    for stream in [two, three, four, five, six] {
        assert_eq!(read(stream).await.status, 200);
    }
    assert!(demo.servers.run.asked().waiting.is_empty());
}

#[tokio::test]
async fn a_port_in_use_is_waited_for_a_moment() {
    let limits = Limits { bind_time: Duration::from_millis(200), ..LIMITS };
    let (mut demo, _) = Demo::script(limits).await;
    // On all addresses: some systems would let us have 127.0.0.1 all the same.
    for address in ["127.0.0.1:0", "0.0.0.0:0"] {
        let taken = TcpListener::bind(address).await.unwrap();
        let port = taken.local_addr().unwrap().port();
        let error = demo.open(json!(port), json!(null), true).await.unwrap_err();
        assert!(error.contains(&port.to_string()) && error.contains("already"), "{error}");
        assert_eq!(demo.servers.servers.len(), 1);
    }

    // The next run gets the port that the last one still has, with a client that waits.
    let mut port = json!(null);
    for _ in 0..5 {
        let mut demo = Demo::new(json!({ "server": true }), None);
        let opened = demo.open(port.clone(), json!(null), true).await.unwrap();
        assert!(port.is_null() || port == json!(opened));
        port = json!(opened);
        let mut client = TcpStream::connect(("127.0.0.1", opened)).await.unwrap();
        client.write_all(request(opened, "GET", "/", "").as_bytes()).await.unwrap();
        demo.asked().await;
    }
}

#[tokio::test]
async fn what_a_server_is_started_with_is_checked() {
    let temp = Temp::new("start");
    temp.put("dist/index.html", "x");
    #[cfg(unix)]
    std::os::unix::fs::symlink(std::env::temp_dir(), temp.0.join("out")).unwrap();
    let mut demo = Demo::new(all_files(), Some(&temp));
    for port in [json!(0), json!(80), json!(1023), json!(65536), json!("3000"), json!(-1), json!(3000.5)] {
        assert!(demo.open(port.clone(), json!(null), true).await.unwrap_err().contains("1024"), "{port}");
    }
    assert!(demo.open(json!(null), json!(null), false).await.unwrap_err().contains("files or fetch"));
    let mut bad = vec!["..", "../x", "/", "/etc", "a//b", "a\\b", "C:", ".git", "x/.env", "dist/"];
    if cfg!(unix) {
        bad.push("out");
    }
    for path in bad {
        assert!(demo.open(json!(null), dir(path), true).await.is_err(), "{path}");
        assert!(demo.open(json!(null), json!({ "dir": "", "fallback": path }), true).await.is_err(), "{path}");
    }
    assert!(demo.open(json!(null), json!({ "dir": 1, "fallback": null }), true).await.is_err());
    assert!(demo.servers.servers.is_empty());

    let start = |id: u64| json!({ "id": id, "port": null, "files": null, "fetch": true });
    let mut without = Demo::new(json!({ "server": true }), Some(&temp));
    assert!(without.open(json!(null), dir(""), true).await.unwrap_err().starts_with("The files.read permission"));
    let mut without = Demo::new(all_files(), None);
    assert!(without.open(json!(null), dir(""), true).await.unwrap_err().contains("No folder is open"));

    // A folder that is made later is found then. Four at most, those being opened too.
    let later = demo.open(json!(null), dir("later"), false).await.unwrap();
    assert_eq!(get(later, "/", "").await.status, 404);
    temp.put("later/index.html", "made");
    assert_eq!(get(later, "/", "").await.text(), "made");
    let (tx, mut rx) = mpsc::unbounded_channel();
    for id in 100..103 {
        let tx = tx.clone();
        demo.servers.start(&start(id), None, move |id, result| drop(tx.send((id, result)))).unwrap();
    }
    assert!(demo.servers.start(&start(103), None, |_, _| panic!("already failed")).unwrap_err().contains("4 servers"));

    // One closed too early only ends with an error, and its number stays used.
    assert!(!demo.servers.close(Some(100)) && !demo.servers.close(None));
    assert!(demo.servers.start(&start(100), None, |_, _| panic!("already failed")).unwrap_err().contains("number"));
    let mut ports = vec![later];
    for _ in 0..3 {
        let (id, result) = soon(rx.recv()).await.unwrap();
        let result = demo.servers.started(id, result);
        assert_eq!(result.is_err(), id == 100);
        ports.extend(result);
    }
    assert_eq!(demo.servers.ports(), ports);
    assert!(demo.servers.close(Some(101)) && !demo.servers.close(Some(101)));
    assert_eq!(demo.servers.ports().len(), 2);
}

#[tokio::test]
async fn closing_ends_the_connections_of_that_server() {
    let (mut demo, port) = Demo::script(LIMITS).await;
    let other = demo.open(json!(null), json!(null), true).await.unwrap();
    let client = async |port: u16| {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        stream.write_all(request(port, "GET", "/", "").as_bytes()).await.unwrap();
        stream
    };
    let (mut one, two) = (client(port).await, client(other).await);
    let asked = [demo.asked().await, demo.asked().await];
    assert!(demo.servers.close(Some(1)));
    assert!(!soon(one.read(&mut [0; 9])).await.is_ok_and(|len| len > 0));
    for asked in &asked {
        demo.respond(asked, json!({ "status": 200, "statusText": "", "headers": [], "body": null })).unwrap();
    }
    assert_eq!(read(two).await.status, 200);
    let gone = async {
        while TcpStream::connect(("127.0.0.1", port)).await.is_ok() {
            sleep(Duration::from_millis(10)).await;
        }
    };
    soon(gone).await;
}
