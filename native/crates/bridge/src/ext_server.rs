//! Web servers of extensions, reachable from this computer only. Baton serves the files of the folder itself; other
//! requests go to the script as events, which it answers by `server.respond`.
//!
//! Any web site the user visits can send requests to 127.0.0.1. So the first thing looked at is always who asks
//! ([`check_sender`]), and nothing tells a file that may not be shown from one that isn't there.

use std::collections::HashMap;
use std::convert::Infallible;
use std::fs::{self, File};
use std::future::poll_fn;
use std::io::{self, Read, Seek, SeekFrom};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context, Poll, ready};
use std::time::{Duration, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use hyper::body::{Body, Bytes, Frame, Incoming, SizeHint};
use hyper::ext::ReasonPhrase;
use hyper::header::{self, HeaderMap, HeaderName, HeaderValue};
use hyper::http::request::Parts;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, oneshot};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::{Instant, sleep, timeout, timeout_at};

use crate::ext_access::{self, Access};
use crate::ext_http::{MAX_BODY_BYTES, answer_body, is_forbidden_header};
use crate::ext_socket::UsedIds;

/// Servers of one extension at the same time, those being opened too.
const MAX_SERVERS: usize = 4;
/// Of a request: the first line and all headers.
const MAX_HEAD: usize = 64 * 1024;
/// Of an answer of the script.
const MAX_HEADERS: usize = 200;
const MAX_HEADERS_BYTES: usize = 64 * 1024;
/// Files looked up at the same time, for all servers of a run: a drive that hangs must not take all blocking threads.
const MAX_LOOKUPS: usize = 16;
const CHUNK: u64 = 128 * 1024;
const BIND_AGAIN: Duration = Duration::from_millis(50);
/// This computer answers at once, but Windows takes seconds to say that nobody listens.
const PROBE_TIME: Duration = Duration::from_millis(200);
/// For the rest of a body that is too large. A client that still sends when the connection ends may miss the answer.
const DISCARD_TIME: Duration = Duration::from_millis(500);
const INDEX: &str = "index.html";

const FORMAT_ERROR: &str = mark!("The request isn't valid.");
const CLOSED_ERROR: &str = mark!("The server was closed.");

/// For all servers of one run together.
#[derive(Clone, Copy)]
struct Limits {
    connections: usize,
    /// Requests that the script is answering; more wait for a place.
    answering: usize,
    /// To send the head of a request, and between two requests of a connection.
    head_time: Duration,
    /// From the request to the script's answer.
    answer_time: Duration,
    /// How long a port may still be in use: the run before has perhaps just been stopped.
    bind_time: Duration,
}

const LIMITS: Limits = Limits {
    connections: 64,
    answering: 32,
    head_time: Duration::from_secs(20),
    answer_time: Duration::from_secs(30),
    bind_time: Duration::from_secs(1),
};

/// The servers of one run of an extension. Dropping it closes them all, with their connections.
pub(crate) struct Servers {
    run: Arc<Run>,
    /// In the order they were opened; those being opened are among them.
    servers: Vec<Server>,
    used: UsedIds,
}

struct Server {
    /// The helper's number.
    id: u64,
    /// Once it is open.
    port: Option<u16>,
    /// Opens it, then takes connections and holds them. Dropping it ends all that.
    _task: JoinSet<()>,
}

/// What the servers of a run share.
struct Run {
    access: Arc<Access>,
    /// Tells the script of a request.
    tell: Box<dyn Fn(Value) + Send + Sync>,
    limits: Limits,
    connections: Arc<Semaphore>,
    places: Semaphore,
    lookups: Arc<Semaphore>,
    asked: Mutex<Asked>,
}

/// Requests the script hasn't answered yet, by their numbers.
#[derive(Default)]
struct Asked {
    last: u64,
    waiting: HashMap<u64, oneshot::Sender<Answer>>,
}

enum Answer {
    Response(Box<Response<Content>>),
    /// The script leaves it to Baton.
    NotMine,
    Failed,
}

type Started = Box<dyn FnOnce(u64, Result<u16, String>) + Send>;

/// Answers a start exactly once: when its task is dropped, by an error.
struct Reply(u64, Option<Started>);

impl Reply {
    fn send(mut self, result: Result<u16, String>) {
        if let Some(answer) = self.1.take() {
            answer(self.0, result);
        }
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        if let Some(answer) = self.1.take() {
            answer(self.0, Err(baton_i18n::text(CLOSED_ERROR).into()));
        }
    }
}

impl Servers {
    pub fn new(access: Arc<Access>, tell: impl Fn(Value) + Send + Sync + 'static) -> Self {
        Self::with_limits(access, tell, LIMITS)
    }

    fn with_limits(access: Arc<Access>, tell: impl Fn(Value) + Send + Sync + 'static, limits: Limits) -> Self {
        let run = Run {
            access,
            tell: Box::new(tell),
            limits,
            connections: Arc::new(Semaphore::new(limits.connections)),
            places: Semaphore::new(limits.answering),
            lookups: Arc::new(Semaphore::new(MAX_LOOKUPS)),
            asked: Mutex::default(),
        };
        Self { run: Arc::new(run), servers: Vec::new(), used: UsedIds::default() }
    }

    /// Opens a server for `folder`. Unless this fails, `answer` is called once, later, with the server's number, and its
    /// result has to be passed to [`Self::started`]. The server takes no request before it was called.
    pub fn start(
        &mut self,
        params: &Value,
        folder: Option<String>,
        answer: impl FnOnce(u64, Result<u16, String>) + Send + 'static,
    ) -> Result<(), String> {
        let id = params["id"].as_u64().ok_or(baton_i18n::text(FORMAT_ERROR))?;
        let port = match &params["port"] {
            Value::Null => None,
            port => {
                let port = port.as_u64().and_then(|port| u16::try_from(port).ok()).filter(|port| *port >= 1024);
                Some(port.ok_or(t!("The server port must be between 1024 and 65535."))?)
            }
        };
        let fetch = params["fetch"].as_bool().ok_or(baton_i18n::text(FORMAT_ERROR))?;
        let files = Some(&params["files"]).filter(|files| !files.is_null());
        let files = files.map(|files| self.read_files(files, folder)).transpose()?;
        if files.is_none() && !fetch {
            return Err(t!("Either files or fetch is required.").into());
        }
        if self.servers.len() >= MAX_SERVERS {
            return Err(t!("Up to 4 servers can be open. Close one you don't use.").into());
        }
        if !self.used.take(id) {
            return Err(t!("This server number is already used.").into());
        }

        let (run, reply) = (self.run.clone(), Reply(id, Some(Box::new(answer))));
        let mut task = JoinSet::new();
        task.spawn(async move {
            let opened = async {
                let files = match files {
                    Some(files) => {
                        let files = tokio::task::spawn_blocking(|| files.locate()).await;
                        Some(Arc::new(files.map_err(|_| t!("Couldn't open the server."))??))
                    },
                    None => None,
                };
                let listener = listen(port, run.limits.bind_time).await?;
                let port = listener.local_addr().map_err(|_| t!("Couldn't open the server."))?.port();
                Ok::<_, String>((listener, Site { run, id, port, files, fetch }))
            };
            match opened.await {
                Ok((listener, site)) => {
                    reply.send(Ok(site.port));
                    serve(listener, Arc::new(site)).await;
                }
                Err(error) => reply.send(Err(error)),
            }
        });
        self.servers.push(Server { id, port: None, _task: task });
        Ok(())
    }

    fn read_files(&self, files: &Value, folder: Option<String>) -> Result<Files, String> {
        self.run.access.require("files.read")?;
        let root = folder.filter(|folder| !folder.is_empty()).ok_or(baton_i18n::text(ext_access::NO_FOLDER))?.into();
        let dir = files["dir"].as_str().ok_or(baton_i18n::text(FORMAT_ERROR))?.to_owned();
        let fallback = match &files["fallback"] {
            Value::Null => None,
            fallback => Some(join(&dir, fallback.as_str().ok_or(baton_i18n::text(FORMAT_ERROR))?)),
        };
        Ok(Files { root, dir, fallback })
    }

    /// Takes in what became of a start; the answer for the script.
    pub fn started(&mut self, id: u64, result: Result<u16, String>) -> Result<u16, String> {
        // It may have been closed meanwhile.
        let at = self.servers.iter().position(|server| server.id == id).ok_or(baton_i18n::text(CLOSED_ERROR))?;
        let mut server = self.servers.remove(at);
        let port = result?;
        server.port = Some(port);
        self.servers.push(server);
        Ok(port)
    }

    /// Whether an open one was closed. One that is being opened ends with an error.
    pub fn close(&mut self, id: Option<u64>) -> bool {
        let Some(at) = self.servers.iter().position(|server| Some(server.id) == id) else { return false };
        self.servers.remove(at).port.is_some()
    }

    pub fn ports(&self) -> Vec<u16> {
        self.servers.iter().filter_map(|server| server.port).collect()
    }

    /// Whether the client of a request, as the script is told of it, still waits.
    pub fn is_waiting(&self, request: &Value) -> bool {
        request["request"].as_u64().is_some_and(|id| self.run.asked().waiting.contains_key(&id))
    }

    /// The script's answer to a request, which may be over already. After an invalid one the client gets an error.
    pub fn respond(&self, params: &Value) -> Result<(), String> {
        let id = params["request"].as_u64().ok_or(baton_i18n::text(FORMAT_ERROR))?;
        let Some(client) = self.run.asked().waiting.remove(&id) else { return Ok(()) };
        let answer = match params.get("response") {
            _ if params["error"] == true => Ok(Answer::Failed),
            Some(Value::Null) => Ok(Answer::NotMine),
            Some(response) => read_response(response).map(|response| Answer::Response(Box::new(response))),
            None => Err(baton_i18n::text(FORMAT_ERROR).into()),
        };
        let (answer, result) = match answer {
            Ok(answer) => (answer, Ok(())),
            Err(error) => (Answer::Failed, Err(error)),
        };
        let _ = client.send(answer);
        result
    }
}

impl Run {
    fn asked(&self) -> MutexGuard<'_, Asked> {
        self.asked.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Listens on this computer only.
async fn listen(port: Option<u16>, patience: Duration) -> Result<TcpListener, String> {
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port.unwrap_or(0)));
    let end = Instant::now() + patience;
    loop {
        // macOS and Windows let us have 127.0.0.1 although another program listens on all addresses, and we would get
        // what is meant for it. So whether someone answers there is asked first.
        let taken = port.is_some() && timeout(PROBE_TIME, TcpStream::connect(address)).await.is_ok_and(|probe| probe.is_ok());
        if !taken {
            match TcpListener::bind(address).await {
                Ok(listener) => return Ok(listener),
                Err(error) if error.kind() == io::ErrorKind::AddrInUse => {}
                Err(_) => return Err(t!("Couldn't open the server. Try another port.").into()),
            }
        }
        if Instant::now() >= end {
            return Err(t!("Port {port} is already used by another program.", port = address.port()));
        }
        sleep(BIND_AGAIN).await;
    }
}

async fn serve(listener: TcpListener, site: Arc<Site>) {
    let mut connections = JoinSet::new();
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            // Out of file handles, for example.
            sleep(Duration::from_millis(100)).await;
            continue;
        };
        let Ok(place) = site.run.connections.clone().acquire_owned().await else { return };
        while connections.try_join_next().is_some() {}
        let site = site.clone();
        connections.spawn(async move {
            let _place = place;
            let _ = stream.set_nodelay(true);
            let head_time = site.run.limits.head_time;
            let service = service_fn(move |request| {
                let site = site.clone();
                async move { Ok::<_, Infallible>(site.answer(request).await) }
            });
            // Nothing is ever upgraded, so a WebSocket or HTTP/2 can't start here.
            let mut http = http1::Builder::new();
            http.timer(TokioTimer::new()).header_read_timeout(head_time).max_header_size(MAX_HEAD);
            let _ = http.serve_connection(TokioIo::new(stream), service).await;
        });
    }
}

/// One open server.
struct Site {
    run: Arc<Run>,
    id: u64,
    port: u16,
    files: Option<Arc<Files>>,
    /// Whether the script answers requests.
    fetch: bool,
}

impl Site {
    async fn answer(&self, request: Request<Incoming>) -> Response<Content> {
        let (head, body) = request.into_parts();
        let host = match check_sender(&head, self.port) {
            Ok(host) => host,
            Err(refused) => return refused,
        };
        let reads = head.method == Method::GET || head.method == Method::HEAD;
        if reads {
            let uri = head.uri.clone();
            match self.look_up(move |files, access| files.find(access, uri.path())).await {
                Found::File(file) => return file.answer(&head),
                Found::Folder => return to_folder(&head),
                Found::Nothing => {}
            }
        } else if !self.fetch {
            let mut response = plain(StatusCode::METHOD_NOT_ALLOWED, t!("This server only serves files."));
            response.headers_mut().insert(header::ALLOW, HeaderValue::from_static("GET, HEAD"));
            return response;
        }
        if self.fetch
            && let Some(response) = self.ask_script(&head, &host, body).await
        {
            return response;
        }
        let page = |value: &HeaderValue| value.as_bytes().to_ascii_lowercase().windows(9).any(|part| part == b"text/html");
        if reads
            && head.headers.get_all(header::ACCEPT).iter().any(page)
            && let Found::File(file) = self.look_up(|files, access| files.fallback(access)).await
        {
            return file.answer(&head);
        }
        plain(StatusCode::NOT_FOUND, t!("Not found."))
    }

    async fn look_up(&self, find: impl FnOnce(&Files, &Access) -> Found + Send + 'static) -> Found {
        let Some(files) = self.files.clone() else { return Found::Nothing };
        let Ok(place) = self.run.lookups.clone().acquire_owned().await else { return Found::Nothing };
        let access = self.run.access.clone();
        let work = tokio::task::spawn_blocking(move || {
            // Kept until the thread is free, also when the client has gone.
            let _place = place;
            find(&files, &access)
        });
        work.await.unwrap_or(Found::Nothing)
    }

    /// `None` if the script leaves the request to Baton.
    async fn ask_script(&self, head: &Parts, host: &str, mut body: Incoming) -> Option<Response<Content>> {
        let end = Instant::now() + self.run.limits.answer_time;
        let body = match timeout_at(end, read_body(&mut body)).await {
            Ok(Ok(body)) => body,
            Ok(Err(status)) => {
                discard(body).await;
                return Some(close(plain(status, t!("Couldn't receive the body. Up to 5 MB can be sent."))));
            }
            Err(_) => return Some(close(plain(StatusCode::REQUEST_TIMEOUT, t!("The body didn't arrive in time.")))),
        };
        let answered = async {
            let _place = self.run.places.acquire().await.ok()?;
            let (waits, answer) = Waits::new(&self.run);
            (self.run.tell)(self.describe(waits.id, head, host, body));
            answer.await.ok()
        };
        // Dropping it frees the place: after the answer, when it took too long, and when the client has gone.
        match timeout_at(end, answered).await {
            Ok(Some(Answer::Response(response))) => Some(*response),
            Ok(Some(Answer::NotMine)) => None,
            Ok(Some(Answer::Failed) | None) => Some(plain(StatusCode::INTERNAL_SERVER_ERROR, t!("Something went wrong on the server."))),
            Err(_) => Some(plain(StatusCode::GATEWAY_TIMEOUT, t!("The server didn't answer in time."))),
        }
    }

    fn describe(&self, request: u64, head: &Parts, host: &str, body: Vec<u8>) -> Value {
        let target = head.uri.path_and_query().map_or("/", |target| target.as_str());
        let told = |name: &HeaderName| !is_forbidden_header(name.as_str()) || name == header::HOST || name == header::CONTENT_LENGTH;
        let headers = head.headers.iter().filter(|(name, _)| told(name));
        let headers = headers.map(|(name, value)| [name.as_str().to_owned(), String::from_utf8_lossy(value.as_bytes()).into_owned()]);
        json!({
            "server": self.id, "request": request, "method": head.method.as_str(), "url": format!("http://{host}{target}"),
            "headers": headers.collect::<Vec<_>>(), "body": if body.is_empty() { Value::Null } else { answer_body(body) },
        })
    }
}

/// A request that waits for the script's answer. Dropping it forgets the request.
struct Waits<'a> {
    run: &'a Run,
    id: u64,
}

impl<'a> Waits<'a> {
    fn new(run: &'a Run) -> (Self, oneshot::Receiver<Answer>) {
        let (client, answer) = oneshot::channel();
        let mut asked = run.asked();
        asked.last += 1;
        let id = asked.last;
        asked.waiting.insert(id, client);
        (Self { run, id }, answer)
    }
}

impl Drop for Waits<'_> {
    fn drop(&mut self) {
        self.run.asked().waiting.remove(&self.id);
    }
}

/// Whether the request may be answered at all; gives the host it was sent to, with the port.
fn check_sender(head: &Parts, port: u16) -> Result<String, Response<Content>> {
    let refuse = |text| Err(close(plain(StatusCode::FORBIDDEN, text)));
    // A name of another site can be made to lead to this computer, but the browser still sends that name.
    let host = only(&head.headers, &header::HOST).map(str::to_ascii_lowercase);
    let Some(host) = host.filter(|host| *host == format!("127.0.0.1:{port}") || *host == format!("localhost:{port}")) else {
        return refuse(t!("It can't be opened at this address."));
    };
    // For proxies (`GET http://…`, `CONNECT`), or no path at all (`*`).
    if head.method == Method::CONNECT || head.uri.scheme().is_some() || head.uri.authority().is_some() || !head.uri.path().starts_with('/') {
        return Err(close(plain(StatusCode::BAD_REQUEST, t!("Bad request."))));
    }
    if head.headers.contains_key(header::ORIGIN) {
        if !only(&head.headers, &header::ORIGIN).is_some_and(is_local_origin) {
            return refuse(t!("It can't be opened from another site."));
        }
    } else {
        let has = |name: &str, value: &str| head.headers.get_all(name).iter().any(|one| one.as_bytes().eq_ignore_ascii_case(value.as_bytes()));
        let opens_page = head.method == Method::GET && has("sec-fetch-mode", "navigate") && has("sec-fetch-dest", "document");
        if has("sec-fetch-site", "cross-site") && !opens_page {
            return refuse(t!("It can't be opened from another site."));
        }
    }
    Ok(host)
}

/// The value of a header that is there exactly once.
fn only<'a>(headers: &'a HeaderMap, name: &HeaderName) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

/// `http(s)://localhost` or `127.0.0.1`, with any port.
fn is_local_origin(origin: &str) -> bool {
    let Some(host) = origin.strip_prefix("http://").or_else(|| origin.strip_prefix("https://")) else { return false };
    let (host, port) = host.split_once(':').map_or((host, None), |(host, port)| (host, Some(port)));
    let is_port = |port: &str| port.bytes().all(|b| b.is_ascii_digit()) && port.parse::<u16>().is_ok();
    matches!(host, "localhost" | "127.0.0.1") && port.is_none_or(is_port)
}

async fn discard(mut body: Incoming) {
    let rest = async { while next_frame(&mut body).await.is_some_and(|frame| frame.is_ok()) {} };
    let _ = timeout(DISCARD_TIME, rest).await;
}

async fn next_frame(body: &mut Incoming) -> Option<hyper::Result<Frame<Bytes>>> {
    poll_fn(|cx| Pin::new(&mut *body).poll_frame(cx)).await
}

async fn read_body(body: &mut Incoming) -> Result<Vec<u8>, StatusCode> {
    if body.size_hint().lower() > MAX_BODY_BYTES as u64 {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    let mut bytes = Vec::new();
    while let Some(frame) = next_frame(body).await {
        let frame = frame.map_err(|_| StatusCode::BAD_REQUEST)?;
        let Some(data) = frame.data_ref() else { continue };
        if bytes.len() + data.len() > MAX_BODY_BYTES {
            return Err(StatusCode::PAYLOAD_TOO_LARGE);
        }
        bytes.extend_from_slice(data);
    }
    Ok(bytes)
}

fn read_response(response: &Value) -> Result<Response<Content>, String> {
    let status = response["status"].as_u64().and_then(|status| u16::try_from(status).ok());
    let status = status.filter(|status| (200..=599).contains(status)).and_then(|status| StatusCode::from_u16(status).ok());
    let status = status.ok_or(t!("The response status must be between 200 and 599."))?;
    let mut answer = Response::new(Content::empty());
    *answer.status_mut() = status;
    match &response["statusText"] {
        Value::Null => {}
        text => {
            let text = text.as_str().ok_or(baton_i18n::text(FORMAT_ERROR))?;
            if text.len() > MAX_HEADERS_BYTES {
                return Err(t!("The response statusText is too long.").into());
            }
            if !text.is_empty() {
                let reason = ReasonPhrase::try_from(text.to_owned()).map_err(|_| t!("The response statusText has characters that aren't allowed."))?;
                answer.extensions_mut().insert(reason);
            }
        }
    }
    let given = match &response["headers"] {
        Value::Null => &[][..],
        headers => headers.as_array().ok_or(baton_i18n::text(FORMAT_ERROR))?,
    };
    if given.len() > MAX_HEADERS {
        return Err(t!("A response can have up to 200 headers.").into());
    }
    let mut size = 0;
    for pair in given {
        let (Some(name), Some(value), None) = (pair[0].as_str(), pair[1].as_str(), pair.get(2)) else { return Err(baton_i18n::text(FORMAT_ERROR).into()) };
        size += name.len() + value.len();
        if size > MAX_HEADERS_BYTES {
            return Err(t!("The response headers are larger than 64 KB.").into());
        }
        let name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| t!("A response header name isn't valid."))?;
        let value = HeaderValue::from_bytes(value.as_bytes()).map_err(|_| t!("A response header value isn't valid: {name}", name))?;
        // Those of the connection and the length are up to us; two lengths could make one answer look like two.
        if !is_forbidden_header(name.as_str()) {
            answer.headers_mut().append(name, value);
        }
    }
    let body = read_response_body(&response["body"])?;
    if !matches!(status, StatusCode::NO_CONTENT | StatusCode::RESET_CONTENT | StatusCode::NOT_MODIFIED) {
        *answer.body_mut() = Content::of(body);
    }
    Ok(answer)
}

fn read_response_body(body: &Value) -> Result<Vec<u8>, String> {
    let too_large = || Err(t!("The response body can be up to 5 MB.").into());
    if body.is_null() {
        return Ok(Vec::new());
    }
    if let Some(text) = body["text"].as_str() {
        return if text.len() > MAX_BODY_BYTES { too_large() } else { Ok(text.into()) };
    }
    let text = body["base64"].as_str().ok_or(baton_i18n::text(FORMAT_ERROR))?;
    if text.len() > MAX_BODY_BYTES.div_ceil(3) * 4 {
        return too_large();
    }
    let bytes = STANDARD.decode(text).map_err(|_| baton_i18n::text(FORMAT_ERROR))?;
    if bytes.len() > MAX_BODY_BYTES { too_large() } else { Ok(bytes) }
}

/// An answer of Baton itself.
fn plain(status: StatusCode, text: &'static str) -> Response<Content> {
    let mut response = Response::new(Content::of(text.into()));
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain; charset=utf-8"));
    own_headers(headers);
    response
}

fn own_headers(headers: &mut HeaderMap) {
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
}

/// Ends the connection after the answer: more may come that nobody reads.
fn close(mut response: Response<Content>) -> Response<Content> {
    response.headers_mut().insert(header::CONNECTION, HeaderValue::from_static("close"));
    response
}

/// To the same path with a slash at its end, so that the page's relative links lead into the folder.
fn to_folder(head: &Parts) -> Response<Content> {
    // The path has been found, so it has no empty part: it can't start with `//`, which would be another host.
    let query = head.uri.query().map(|query| format!("?{query}")).unwrap_or_default();
    let Ok(target) = HeaderValue::from_str(&format!("{}/{query}", head.uri.path())) else {
        return plain(StatusCode::NOT_FOUND, t!("Not found."));
    };
    let mut response = plain(StatusCode::PERMANENT_REDIRECT, "");
    response.headers_mut().insert(header::LOCATION, target);
    response
}

/// Which files a server shows.
struct Files {
    /// The folder that was open at the start.
    root: PathBuf,
    /// In the folder; "" is the folder itself.
    dir: String,
    /// In the folder too.
    fallback: Option<String>,
}

enum Found {
    File(Opened),
    /// It is a folder with a page to show, but was asked for like a file.
    Folder,
    Nothing,
}

fn join(dir: &str, path: &str) -> String {
    if dir.is_empty() { path.to_owned() } else { format!("{dir}/{path}") }
}

impl Files {
    /// Fixes where the folder really is, and checks the paths. What doesn't exist yet may still be made. Blocks.
    fn locate(mut self) -> Result<Self, String> {
        self.root = fs::canonicalize(&self.root).map_err(|_| t!("Couldn't find the workspace folder."))?;
        if !self.dir.is_empty() {
            ext_access::check_place(&self.root, &self.dir)?;
        }
        if let Some(fallback) = &self.fallback {
            ext_access::check_place(&self.root, fallback)?;
        }
        Ok(self)
    }

    fn open(&self, access: &Access, path: &str) -> Option<Opened> {
        Opened::new(&access.readable(&self.root, path)?, path)
    }
    /// Looks for what `path`, as it is in the request, may show. Blocks.
    fn find(&self, access: &Access, path: &str) -> Found {
        let Some(path) = decode(path) else { return Found::Nothing };
        if path.is_empty() || path.ends_with('/') {
            return self.open(access, &join(&self.dir, &format!("{path}{INDEX}"))).map_or(Found::Nothing, Found::File);
        }
        let path = join(&self.dir, &path);
        match self.open(access, &path) {
            Some(file) => Found::File(file),
            // Without a page in it, it looks like nothing at all.
            None if access.readable(&self.root, &format!("{path}/{INDEX}")).is_some() => Found::Folder,
            None => Found::Nothing,
        }
    }

    fn fallback(&self, access: &Access) -> Found {
        self.fallback.as_ref().and_then(|path| self.open(access, path)).map_or(Found::Nothing, Found::File)
    }
}

/// The path of a request without the slash at its start, decoded once; that it stays in the folder is checked later.
/// `None` for one that can't be a file: broken encodings, encoded slashes, and empty parts.
fn decode(path: &str) -> Option<String> {
    let parts: Vec<&str> = path.strip_prefix('/')?.split('/').collect();
    let mut decoded = Vec::new();
    for (at, part) in parts.iter().enumerate() {
        if part.is_empty() && at + 1 < parts.len() {
            return None;
        }
        let mut bytes = Vec::with_capacity(part.len());
        let mut rest = part.bytes();
        while let Some(byte) = rest.next() {
            let hex = |byte: Option<u8>| char::from(byte?).to_digit(16);
            bytes.push(if byte == b'%' { (hex(rest.next())? * 16 + hex(rest.next())?) as u8 } else { byte });
        }
        decoded.push(String::from_utf8(bytes).ok().filter(|part| !part.contains('/'))?);
    }
    Some(decoded.join("/"))
}

/// A file to send.
struct Opened {
    file: File,
    len: u64,
    kind: &'static str,
    /// Changes with the file.
    tag: Option<HeaderValue>,
}

impl Opened {
    fn new(real: &Path, path: &str) -> Option<Self> {
        let file = File::open(real).ok()?;
        let meta = file.metadata().ok().filter(|meta| meta.is_file())?;
        let modified = meta.modified().ok().and_then(|time| time.duration_since(UNIX_EPOCH).ok());
        let tag = modified.and_then(|time| HeaderValue::from_str(&format!("\"{:x}-{:x}\"", time.as_nanos(), meta.len())).ok());
        Some(Self { file, len: meta.len(), kind: kind_of(path), tag })
    }

    fn answer(self, head: &Parts) -> Response<Content> {
        let mut response = Response::new(Content::empty());
        let headers = response.headers_mut();
        own_headers(headers);
        if let Some(tag) = &self.tag {
            headers.insert(header::ETAG, tag.clone());
        }
        if self.is_known(&head.headers) {
            *response.status_mut() = StatusCode::NOT_MODIFIED;
            return response;
        }
        headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(self.kind));
        headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
        let (mut at, mut len) = (0, self.len);
        match self.range(head) {
            Range::All => {}
            Range::Part(start, end) => {
                (at, len) = (start, end - start);
                headers.insert(header::CONTENT_RANGE, content_range(&format!("{start}-{}/{}", end - 1, self.len)));
                *response.status_mut() = StatusCode::PARTIAL_CONTENT;
            }
            Range::Outside => {
                let mut response = plain(StatusCode::RANGE_NOT_SATISFIABLE, t!("The range isn't in the file."));
                response.headers_mut().insert(header::CONTENT_RANGE, content_range(&format!("*/{}", self.len)));
                return response;
            }
        }
        response.headers_mut().insert(header::CONTENT_LENGTH, len.into());
        *response.body_mut() = Content::File(Sending { file: Some(self.file), read: None, at, left: len });
        response
    }

    /// Whether the client has this version of it.
    fn is_known(&self, headers: &HeaderMap) -> bool {
        let Some(tag) = self.tag.as_ref().and_then(|tag| tag.to_str().ok()) else { return false };
        let known = headers.get_all(header::IF_NONE_MATCH).iter().filter_map(|value| value.to_str().ok()).flat_map(|value| value.split(','));
        known.map(str::trim).any(|known| known == "*" || known.trim_start_matches("W/") == tag)
    }

    /// One range; several, or one that can't be read, get the whole file.
    fn range(&self, head: &Parts) -> Range {
        let same = head.headers.get(header::IF_RANGE).is_none_or(|known| Some(known) == self.tag.as_ref());
        if head.method != Method::GET || !same {
            return Range::All;
        }
        let range = only(&head.headers, &header::RANGE).and_then(|range| range.strip_prefix("bytes=")?.trim().split_once('-'));
        let number = |text: &str| if text.bytes().all(|b| b.is_ascii_digit()) { text.parse::<u64>().ok() } else { None };
        let (start, end) = match range.map(|(start, end)| (start, number(start), end, number(end))) {
            Some(("", _, _, Some(last))) => (self.len.saturating_sub(last), self.len),
            Some((_, Some(start), "", _)) => (start, self.len),
            Some((_, Some(start), _, Some(end))) if start <= end => (start, end.saturating_add(1).min(self.len)),
            _ => return Range::All,
        };
        if start < end { Range::Part(start, end) } else { Range::Outside }
    }
}

enum Range {
    All,
    /// From, and up to but not with.
    Part(u64, u64),
    Outside,
}

fn content_range(range: &str) -> HeaderValue {
    HeaderValue::from_str(&format!("bytes {range}")).unwrap_or_else(|_| HeaderValue::from_static("bytes */*"))
}

fn kind_of(path: &str) -> &'static str {
    let name = path.rsplit('/').next().unwrap_or_default();
    let extension = name.rsplit_once('.').map(|(_, extension)| extension.to_ascii_lowercase()).unwrap_or_default();
    match extension.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "txt" => "text/plain; charset=utf-8",
        "md" => "text/markdown; charset=utf-8",
        "xml" => "text/xml; charset=utf-8",
        "json" | "map" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml; charset=utf-8",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "wasm" => "application/wasm",
        "pdf" => "application/pdf",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        _ => "application/octet-stream",
    }
}

/// The body of an answer.
enum Content {
    Bytes(Option<Bytes>),
    File(Sending),
}

/// The file, for the next piece, and what was read.
type Piece = io::Result<(File, Vec<u8>)>;

/// The rest of a file, read piece by piece on blocking threads.
struct Sending {
    /// Not while a piece is being read.
    file: Option<File>,
    read: Option<JoinHandle<Piece>>,
    at: u64,
    left: u64,
}

impl Content {
    fn empty() -> Self {
        Self::Bytes(None)
    }

    fn of(bytes: Vec<u8>) -> Self {
        Self::Bytes(Some(bytes).filter(|bytes| !bytes.is_empty()).map(Bytes::from))
    }
}

impl Body for Content {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<io::Result<Frame<Bytes>>>> {
        match self.get_mut() {
            Self::Bytes(bytes) => Poll::Ready(bytes.take().map(|bytes| Ok(Frame::data(bytes)))),
            Self::File(sending) => sending.poll_next(cx).map(|next| next.map(|bytes| bytes.map(Frame::data))),
        }
    }

    fn is_end_stream(&self) -> bool {
        self.size_hint().exact() == Some(0)
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(match self {
            Self::Bytes(bytes) => bytes.as_ref().map_or(0, |bytes| bytes.len() as u64),
            Self::File(sending) => sending.left,
        })
    }
}

impl Sending {
    fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<Option<io::Result<Bytes>>> {
        if self.left == 0 {
            return Poll::Ready(None);
        }
        if let Some(mut file) = self.file.take() {
            let (at, len) = (self.at, self.left.min(CHUNK));
            self.read = Some(tokio::task::spawn_blocking(move || {
                let mut bytes = Vec::with_capacity(len as usize);
                file.seek(SeekFrom::Start(at))?;
                Read::by_ref(&mut file).take(len).read_to_end(&mut bytes)?;
                Ok((file, bytes))
            }));
        }
        let Some(read) = &mut self.read else { return Poll::Ready(None) };
        let read = ready!(Pin::new(read).poll(cx));
        self.read = None;
        Poll::Ready(Some(match read.unwrap_or_else(|error| Err(io::Error::other(error))) {
            // It has become shorter than was said. An error ends the connection, so the client learns of it.
            Ok((_, bytes)) if bytes.is_empty() => Err(io::ErrorKind::UnexpectedEof.into()),
            Ok((file, bytes)) => {
                self.file = Some(file);
                self.at += bytes.len() as u64;
                self.left -= bytes.len() as u64;
                Ok(bytes.into())
            }
            Err(error) => Err(error),
        }))
    }
}

#[cfg(test)]
#[path = "ext_server_tests.rs"]
mod tests;
