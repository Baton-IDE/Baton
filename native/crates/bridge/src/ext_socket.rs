//! TCP and TLS connections of extensions, and those to apps on this computer ([`crate::ext_ipc`]). The helper process
//! names a socket by a number of its own; the connection itself stays here.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::io::{self, Read as _};
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use baton_ext::origin::{TCP, address_of};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::{WebPkiServerVerifier, verify_server_name};
use rustls::crypto::{self, CryptoProvider, ring};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::server::ParsedCertificate;
use rustls::{AlertDescription, CertificateError, ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::net::TcpStream;
use tokio::sync::{Semaphore, oneshot};
use tokio::task::JoinSet;
use tokio_rustls::TlsConnector;
use url::{Host, Url};

use crate::ext_ask::{Answer as Chosen, Ask, Asker};
use crate::ext_ipc::Apps;
use crate::ext_net::{Budget, Net, Origins, parse_timeout};
use crate::ext_picked::Picked;
use crate::ext_tds::TdsStream;

/// Sockets of one extension at the same time, those connecting too.
const MAX_SOCKETS: usize = 16;
/// Requests of one extension that wait, for all of its sockets.
const MAX_WAITING: usize = 1024;
const MAX_READ: usize = 64 * 1024;
const MAX_WRITE: usize = 5 * 1024 * 1024;
/// What waits to be written to one socket.
const MAX_QUEUED: usize = 8 * 1024 * 1024;
const MAX_CA: usize = 100 * 1024;
const MAX_ALPN: usize = 8;
const MAX_ALPN_LEN: usize = 255;
const MAX_HOST: usize = 255;
/// Numbers remembered as used; anything below them counts as used too.
const USED_IDS: usize = 1024;
const START_TLS_TIMEOUT: Duration = Duration::from_secs(30);

const FORMAT_ERROR: &str = mark!("The request isn't valid.");
const CLOSED_ERROR: &str = mark!("The socket is closed.");
const NOT_OPEN_ERROR: &str = mark!("The socket isn't open.");
const NOT_READY_ERROR: &str = mark!("The socket is still connecting.");
const BROKEN_ERROR: &str = mark!("The connection was lost and can't be used anymore.");

pub(crate) trait Io: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Io for T {}
pub(crate) type Stream = Box<dyn Io>;

type Work = Pin<Box<dyn Future<Output = Result<Value, String>> + Send>>;

/// The sockets of one run of an extension. Dropping it closes them all and ends their tasks.
pub(crate) struct Sockets {
    net: Arc<Net>,
    origins: Arc<Origins>,
    apps: Apps,
    picked: Arc<Picked>,
    asker: Asker,
    /// By the helper's number.
    sockets: HashMap<u64, Socket>,
    used: UsedIds,
    waiting: Arc<Semaphore>,
}

/// The numbers that the helper has given to something in this run; each may be used once.
#[derive(Default)]
pub(crate) struct UsedIds {
    known: BTreeSet<u64>,
    /// Every number below was used, or is too old to be known.
    below: u64,
}

impl UsedIds {
    /// `false` if it was used before.
    pub fn take(&mut self, id: u64) -> bool {
        if id < self.below || !self.known.insert(id) {
            return false;
        }
        if self.known.len() > USED_IDS
            && let Some(oldest) = self.known.pop_first()
        {
            self.below = oldest + 1;
        }
        true
    }
}

/// Each half goes from one request to the next, so writes keep their order. It is gone once one of them has failed.
struct Socket {
    /// The name TLS checks. An app on this computer has none, and no TLS.
    host: Option<Host<String>>,
    state: Arc<Mutex<State>>,
    reader: oneshot::Receiver<ReadHalf<Stream>>,
    writer: oneshot::Receiver<WriteHalf<Stream>>,
    /// Requests that wait. Dropping it ends them.
    tasks: JoinSet<()>,
}

struct State {
    phase: Phase,
    reading: bool,
    /// Writes that wait or run (`end` too), and their bytes.
    writes: usize,
    queued: usize,
    ended: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    /// Connecting, or starting TLS.
    Opening,
    Plain,
    Tls,
    /// It couldn't be opened.
    Failed,
}

/// Where the halves of an opened stream go.
type Halves = (oneshot::Sender<ReadHalf<Stream>>, oneshot::Sender<WriteHalf<Stream>>);

type Answer = Box<dyn FnOnce(Result<Value, String>) + Send>;

/// Answers exactly once: when its task is dropped, by an error.
struct Reply(Option<Answer>);

impl Reply {
    fn send(mut self, result: Result<Value, String>) {
        if let Some(answer) = self.0.take() {
            answer(result);
        }
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        if let Some(answer) = self.0.take() {
            answer(Err(baton_i18n::text(CLOSED_ERROR).into()));
        }
    }
}

impl Sockets {
    /// See [`Origins::forget`].
    pub fn forget_origin(&self, origin: &str) {
        self.origins.forget(origin);
    }

    pub fn new(net: Arc<Net>, origins: Arc<Origins>, apps: Apps, picked: Picked, asker: Asker) -> Self {
        Self {
            net,
            origins,
            apps,
            picked: Arc::new(picked),
            asker,
            sockets: HashMap::new(),
            used: UsedIds::default(),
            waiting: Arc::new(Semaphore::new(MAX_WAITING)),
        }
    }

    /// Any request but `socket.close`. `answer` is called once, at once or later.
    pub fn request(&mut self, method: &str, params: &Value, answer: impl FnOnce(Result<Value, String>) + Send + 'static) {
        if method == "socket.pickPem" {
            return self.pick_pem(answer);
        }
        let reply = Reply(Some(Box::new(answer)));
        let Ok(permit) = self.waiting.clone().try_acquire_owned() else {
            return reply.send(Err(t!("Too many socket requests are waiting. Try again after an earlier one finishes.").into()));
        };
        match self.start(method, params) {
            Ok((socket, work)) => {
                while socket.tasks.try_join_next().is_some() {}
                socket.tasks.spawn(async move {
                    let result = work.await;
                    drop(permit);
                    reply.send(result);
                });
            }
            Err(error) => reply.send(Err(error)),
        }
    }

    /// The user picks a PEM certificate or key file; its contents are validated and never returned to the extension.
    fn pick_pem(&self, answer: impl FnOnce(Result<Value, String>) + Send + 'static) {
        let (asker, picked) = (self.asker.clone(), self.picked.clone());
        tokio::spawn(async move {
            let Chosen::Path(path) = asker.ask(Ask::PemFile).await else {
                return answer(Ok(Value::Null));
            };
            let kept = tokio::task::spawn_blocking(move || validate_and_remember_pem(&picked, &path)).await;
            let kept = kept.unwrap_or_else(|_| Err(t!("Couldn't handle the request.").into()));
            answer(kept.map(|(id, name)| json!({ "id": id, "name": name })));
        });
    }

    /// Requests of it that wait end with an error.
    pub fn close(&mut self, id: Option<u64>) {
        if let Some(id) = id {
            self.sockets.remove(&id);
        }
    }

    fn start(&mut self, method: &str, params: &Value) -> Result<(&mut Socket, Work), String> {
        let id = params["id"].as_u64().ok_or(baton_i18n::text(FORMAT_ERROR))?;
        if let "socket.connect" | "ipc.connect" = method {
            let (socket, work) = if method == "ipc.connect" { self.connect_app(id, params)? } else { self.connect(id, params)? };
            return Ok((self.sockets.entry(id).insert_entry(socket).into_mut(), work));
        }
        let picked = self.picked.clone();
        let socket = self.sockets.get_mut(&id).ok_or(baton_i18n::text(NOT_OPEN_ERROR))?;
        let work = match method {
            "socket.read" => socket.read()?,
            "socket.write" => socket.write(params)?,
            "socket.end" => socket.end()?,
            "socket.startTls" => socket.start_tls(Tls::read(params, true)?, picked)?,
            _ => return Err(t!("This request isn't allowed: {method}", method)),
        };
        Ok((socket, work))
    }

    fn connect(&mut self, id: u64, params: &Value) -> Result<(Socket, Work), String> {
        let host = params["host"].as_str().filter(|host| host.len() <= MAX_HOST).ok_or(t!("The name of the server to connect to isn't valid."))?;
        let port = params["port"].as_u64().and_then(|port| u16::try_from(port).ok()).filter(|port| *port > 0);
        let port = port.ok_or(t!("The port must be between 1 and 65535."))?;
        let address = address_of(host, port).ok_or(t!("The name of the server to connect to isn't valid."))?;
        // The host as it was understood there.
        let url = Url::parse(&address.replacen(TCP, "http://", 1)).ok();
        let host = url.as_ref().and_then(Url::host).map(|host| host.to_owned()).ok_or(t!("The name of the server to connect to isn't valid."))?;
        let tls = Some(&params["tls"]).filter(|tls| !tls.is_null()).map(|tls| Tls::read(tls, false)).transpose()?;
        let tls = tls.map(|tls| Ok::<_, String>((tls.name(&host)?, tls))).transpose()?;
        let mut budget = Budget::new(parse_timeout(params.get("timeout"))?);

        self.take_place(id)?;

        let (net, origins, picked, asker, at) =
            (self.net.clone(), self.origins.clone(), self.picked.clone(), self.asker.clone(), host.clone());
        let phase = if tls.is_some() { Phase::Tls } else { Phase::Plain };
        let (socket, halves) = Socket::new(Some(host));
        let work = open(socket.state.clone(), halves, phase, async move {
            let at = match &at {
                Host::Domain(name) => Host::Domain(name.as_str()),
                Host::Ipv4(ip) => Host::Ipv4(*ip),
                Host::Ipv6(ip) => Host::Ipv6(*ip),
            };
            let checked = net.check(&origins, &asker, &mut budget, &address, at, port).await?;
            let connected = async {
                let stream: Stream = Box::new(connect_to(&checked.addrs).await?);
                match tls {
                    Some((name, tls)) => handshake(stream, name, tls, picked).await,
                    None => Ok(stream),
                }
            };
            budget.run(connected).await
        });
        Ok((socket, work))
    }

    fn connect_app(&mut self, id: u64, params: &Value) -> Result<(Socket, Work), String> {
        let app = self.apps.find(params["app"].as_str().ok_or(baton_i18n::text(FORMAT_ERROR))?)?;
        let mut budget = Budget::new(parse_timeout(params.get("timeout"))?);
        self.take_place(id)?;
        let (socket, halves) = Socket::new(None);
        let work = open(socket.state.clone(), halves, Phase::Plain, async move { budget.run(app.connect()).await });
        Ok((socket, work))
    }

    /// Fails if there are too many already, or if `id` was used before.
    fn take_place(&mut self, id: u64) -> Result<(), String> {
        self.sockets.retain(|_, socket| socket.state().phase != Phase::Failed);
        if self.sockets.len() >= MAX_SOCKETS {
            return Err(t!("Up to 16 sockets can be open. Close one you don't use.").into());
        }
        if !self.used.take(id) {
            return Err(t!("This socket number is already used.").into());
        }
        Ok(())
    }
}

/// Waits for `opening` and passes its halves on.
fn open(
    state: Arc<Mutex<State>>,
    halves: Halves,
    phase: Phase,
    opening: impl Future<Output = Result<Stream, String>> + Send + 'static,
) -> Work {
    Box::pin(async move {
        let opened = opening.await;
        let mut state = lock(&state);
        match opened {
            Ok(stream) => {
                let (reader, writer) = tokio::io::split(stream);
                let _ = halves.0.send(reader);
                let _ = halves.1.send(writer);
                state.phase = phase;
                Ok(Value::Null)
            }
            Err(error) => {
                state.phase = Phase::Failed;
                Err(error)
            }
        }
    })
}

impl Socket {
    fn new(host: Option<Host<String>>) -> (Self, Halves) {
        let ((to_reader, reader), (to_writer, writer)) = (oneshot::channel(), oneshot::channel());
        let state = State { phase: Phase::Opening, reading: false, writes: 0, queued: 0, ended: false };
        (Self { host, state: Arc::new(Mutex::new(state)), reader, writer, tasks: JoinSet::new() }, (to_reader, to_writer))
    }

    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    fn opened(&self) -> Result<MutexGuard<'_, State>, String> {
        let state = self.state();
        match state.phase {
            Phase::Plain | Phase::Tls => Ok(state),
            Phase::Opening => Err(baton_i18n::text(NOT_READY_ERROR).into()),
            Phase::Failed => Err(baton_i18n::text(NOT_OPEN_ERROR).into()),
        }
    }

    /// Nothing is taken from the connection but for a request, so before TLS starts nothing unencrypted is held back.
    fn read(&mut self) -> Result<Work, String> {
        let mut state = self.opened()?;
        if state.reading {
            return Err(t!("The previous read hasn't finished. A socket can only read one at a time.").into());
        }
        state.reading = true;
        drop(state);
        let (next, reader) = oneshot::channel();
        let (reader, state) = (std::mem::replace(&mut self.reader, reader), self.state.clone());
        Ok(Box::pin(async move {
            let result = async {
                let mut reader = reader.await.map_err(|_| baton_i18n::text(BROKEN_ERROR))?;
                let mut buffer = vec![0; MAX_READ];
                let len = reader.read(&mut buffer).await.map_err(|error| read_error(&error))?;
                let _ = next.send(reader);
                Ok(if len == 0 { Value::Null } else { json!({ "base64": STANDARD.encode(&buffer[..len]) }) })
            };
            let result = result.await;
            lock(&state).reading = false;
            result
        }))
    }

    fn write(&mut self, params: &Value) -> Result<Work, String> {
        let text = params["base64"].as_str().ok_or(baton_i18n::text(FORMAT_ERROR))?;
        if text.len() > MAX_WRITE.div_ceil(3) * 4 {
            return Err(t!("One write can send up to 5 MB.").into());
        }
        let bytes = STANDARD.decode(text).map_err(|_| baton_i18n::text(FORMAT_ERROR))?;
        if bytes.len() > MAX_WRITE {
            return Err(t!("One write can send up to 5 MB.").into());
        }
        let len = bytes.len();
        self.send(len, |mut writer| async move {
            writer.write_all(&bytes).await?;
            writer.flush().await?;
            Ok(writer)
        })
    }

    /// Reads go on.
    fn end(&mut self) -> Result<Work, String> {
        let work = self.send(0, |mut writer| async move {
            match writer.shutdown().await {
                Err(error) if error.kind() != io::ErrorKind::NotConnected => Err(error),
                _ => Ok(writer),
            }
        })?;
        self.state().ended = true;
        Ok(work)
    }

    /// Runs `send` when everything before it was sent.
    fn send<F>(&mut self, len: usize, send: impl FnOnce(WriteHalf<Stream>) -> F + Send + 'static) -> Result<Work, String>
    where
        F: Future<Output = io::Result<WriteHalf<Stream>>> + Send,
    {
        let mut state = self.opened()?;
        if state.ended {
            return Err(t!("Nothing can be sent after end was called.").into());
        }
        if state.queued + len > MAX_QUEUED {
            return Err(t!("More than 8 MB of data is waiting to be sent. Send more after the earlier write finishes.").into());
        }
        state.queued += len;
        state.writes += 1;
        drop(state);
        let (next, writer) = oneshot::channel();
        let (writer, state) = (std::mem::replace(&mut self.writer, writer), self.state.clone());
        Ok(Box::pin(async move {
            let result = async {
                let writer = writer.await.map_err(|_| baton_i18n::text(BROKEN_ERROR))?;
                let writer = send(writer).await.map_err(|_| t!("Couldn't send because the connection was lost."))?;
                let _ = next.send(writer);
                Ok(Value::Null)
            };
            let result = result.await;
            let mut state = lock(&state);
            state.queued -= len;
            state.writes -= 1;
            result
        }))
    }

    fn start_tls(&mut self, tls: Tls, picked: Arc<Picked>) -> Result<Work, String> {
        let host = self.host.as_ref().ok_or(t!("A connection to an app on this computer can't be encrypted. startTls is only for sockets."))?;
        let name = tls.name(host)?;
        let mut state = self.opened()?;
        if state.phase == Phase::Tls {
            return Err(t!("The connection is already encrypted.").into());
        }
        if state.reading || state.writes > 0 {
            return Err(t!("Call startTls after read and write have finished.").into());
        }
        if state.ended {
            return Err(t!("Encryption can't be started after end was called.").into());
        }
        state.phase = Phase::Opening;
        drop(state);
        let ((to_reader, reader), (to_writer, writer)) = (oneshot::channel(), oneshot::channel());
        let (reader, writer) = (std::mem::replace(&mut self.reader, reader), std::mem::replace(&mut self.writer, writer));
        Ok(open(self.state.clone(), (to_reader, to_writer), Phase::Tls, async move {
            let (Ok(reader), Ok(writer)) = (reader.await, writer.await) else { return Err(baton_i18n::text(BROKEN_ERROR).into()) };
            Budget::new(START_TLS_TIMEOUT).run(handshake(reader.unsplit(writer), name, tls, picked)).await
        }))
    }
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(|e| e.into_inner())
}

fn read_error(error: &io::Error) -> String {
    if let Some(rustls::Error::AlertReceived(alert)) = error.get_ref().and_then(|e| e.downcast_ref()) {
        return alert_error(*alert).into();
    }
    match error.kind() {
        // Without the end that TLS has of its own, anyone on the way may have cut it off.
        io::ErrorKind::UnexpectedEof => t!("The other side disconnected without properly closing the encrypted connection. The received data may be cut off."),
        io::ErrorKind::InvalidData => t!("Couldn't read because the encrypted data isn't valid."),
        _ => t!("Couldn't read because the connection was lost."),
    }
    .into()
}

/// The first of the checked addresses that answers.
async fn connect_to(addrs: &[SocketAddr]) -> Result<TcpStream, String> {
    let mut refused = false;
    for addr in addrs {
        match TcpStream::connect(addr).await {
            Ok(stream) => {
                let _ = stream.set_nodelay(true);
                return Ok(stream);
            }
            Err(error) => refused |= error.kind() == io::ErrorKind::ConnectionRefused,
        }
    }
    Err(if refused { t!("The server isn't accepting connections on that port.") } else { t!("Couldn't connect to the server.") }.into())
}

/// Never derives `Debug`: may hold private key material.
enum PemInput<T> {
    Inline(T),
    File(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Wrap {
    Tds,
}

/// Never derives `Debug`: may hold private key material.
struct Tls {
    /// The host if there is none.
    name: Option<ServerName<'static>>,
    verify: bool,
    /// Trusted instead of what the system trusts.
    ca: Option<PemInput<Vec<CertificateDer<'static>>>>,
    /// Client certificate chain and its private key (always both or neither).
    client: Option<(PemInput<Vec<CertificateDer<'static>>>, PemInput<PrivateKeyDer<'static>>)>,
    /// ALPN protocols to offer.
    alpn: Vec<Vec<u8>>,
    /// Handshake framing (`startTls` only).
    wrap: Option<Wrap>,
}

impl Tls {
    fn read(options: &Value, allow_wrap: bool) -> Result<Self, String> {
        let options = options.as_object().ok_or(baton_i18n::text(FORMAT_ERROR))?;
        let given = |name: &str| options.get(name).filter(|value| !value.is_null());
        let name = given("servername").map(|name| {
            let name = name.as_str().and_then(|name| ServerName::try_from(name.to_owned()).ok());
            name.ok_or(t!("The servername isn't valid."))
        });
        let verify = given("verify").map(|verify| verify.as_bool().ok_or(t!("verify must be true or false.")));
        let ca = given("ca").map(|value| parse_pem_input(value, read_ca)).transpose()?;
        let cert = given("cert").map(|value| parse_pem_input(value, read_client_certs)).transpose()?;
        let key = given("key").map(|value| parse_pem_input(value, read_private_key)).transpose()?;
        let client = match (cert, key) {
            (Some(cert), Some(key)) => Some((cert, key)),
            (None, None) => None,
            (Some(_), None) => return Err(t!("cert also requires key.").into()),
            (None, Some(_)) => return Err(t!("key also requires cert.").into()),
        };
        let alpn = given("alpn").map(parse_alpn).transpose()?.unwrap_or_default();
        let wrap = match given("wrap") {
            None => None,
            Some(_) if !allow_wrap => return Err(t!("wrap can only be used with startTls.").into()),
            Some(value) if value.as_str() == Some("tds") => Some(Wrap::Tds),
            Some(_) => return Err(t!("wrap must be \"tds\".").into()),
        };
        Ok(Self {
            name: name.transpose()?,
            verify: verify.transpose()?.unwrap_or(true),
            ca,
            client,
            alpn,
            wrap,
        })
    }

    fn name(&self, host: &Host<String>) -> Result<ServerName<'static>, String> {
        match (&self.name, host) {
            (Some(name), _) => Ok(name.clone()),
            (None, Host::Ipv4(ip)) => Ok(IpAddr::V4(*ip).into()),
            (None, Host::Ipv6(ip)) => Ok(IpAddr::V6(*ip).into()),
            (None, Host::Domain(name)) => ServerName::try_from(name.clone()).map_err(|_| t!("This server name can't be used for encryption. Set servername.").into()),
        }
    }

    /// May block: reads picked PEM files and may read the certificates of the system.
    fn config(self, picked: &Picked) -> Result<ClientConfig, String> {
        let ca = match self.ca {
            None => None,
            Some(PemInput::Inline(certs)) => Some(certs),
            Some(PemInput::File(id)) => Some(read_ca(&read_picked_pem(picked, &id)?)?),
        };
        let client = match self.client {
            None => None,
            Some((cert, key)) => {
                let certs = match cert {
                    PemInput::Inline(certs) => certs,
                    PemInput::File(id) => read_client_certs(&read_picked_pem(picked, &id)?)?,
                };
                let key = match key {
                    PemInput::Inline(key) => key,
                    PemInput::File(id) => read_private_key(&read_picked_pem(picked, &id)?)?,
                };
                Some((certs, key))
            }
        };
        // Never the default of the process, which others may set.
        let provider = Arc::new(ring::default_provider());
        let inner: Option<Arc<dyn ServerCertVerifier>> = match (self.verify, ca) {
            (false, _) => None,
            (true, Some(certs)) => {
                let mut roots = RootCertStore::empty();
                for cert in &certs {
                    roots.add(cert.clone()).map_err(|_| t!("Couldn't read the certificate in ca."))?;
                }
                let verifier = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider.clone())
                    .build()
                    .map_err(|_| t!("Couldn't prepare the encryption."))?;
                Some(Arc::new(GivenVerifier { inner: verifier, certs }))
            }
            (true, None) => {
                let verifier = rustls_platform_verifier::Verifier::new(provider.clone())
                    .map_err(|_| t!("Couldn't prepare the encryption."))?;
                Some(Arc::new(verifier))
            }
        };
        let versions: &[&rustls::SupportedProtocolVersion] = match self.wrap {
            Some(Wrap::Tds) => &[&rustls::version::TLS12],
            None => &[&rustls::version::TLS13, &rustls::version::TLS12],
        };
        let builder = ClientConfig::builder_with_provider(provider.clone())
            .with_protocol_versions(versions)
            .map_err(|_| t!("Couldn't prepare the encryption."))?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Verifier { inner, provider }));
        let mut config = match client {
            Some((certs, key)) => builder.with_client_auth_cert(certs, key).map_err(client_auth_error)?,
            None => builder.with_no_client_auth(),
        };
        if !self.alpn.is_empty() {
            config.alpn_protocols = self.alpn;
        }
        Ok(config)
    }
}

fn parse_pem_input<T>(value: &Value, parse: impl FnOnce(&[u8]) -> Result<T, String>) -> Result<PemInput<T>, String> {
    if let Some(text) = value.as_str() {
        return Ok(PemInput::Inline(parse(text.as_bytes())?));
    }
    if let Some(obj) = value.as_object()
        && obj.len() == 1
        && let Some(id) = obj.get("file").and_then(Value::as_str).filter(|id| !id.is_empty())
    {
        return Ok(PemInput::File(id.to_owned()));
    }
    Err(baton_i18n::text(FORMAT_ERROR).into())
}

fn parse_alpn(value: &Value) -> Result<Vec<Vec<u8>>, String> {
    let items = value.as_array().ok_or(t!("alpn must be an array of strings."))?;
    if items.len() > MAX_ALPN {
        return Err(t!("alpn can have up to 8 protocols.").into());
    }
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let Some(proto) = item.as_str().filter(|s| !s.is_empty() && s.len() <= MAX_ALPN_LEN && s.is_ascii()) else {
            return Err(t!("Each alpn protocol must be 1 to 255 ASCII characters.").into());
        };
        out.push(proto.as_bytes().to_vec());
    }
    Ok(out)
}

fn read_ca(pem: &[u8]) -> Result<Vec<CertificateDer<'static>>, String> {
    if pem.len() > MAX_CA {
        return Err(t!("ca can be up to 100 KB.").into());
    }
    let mut certs = Vec::new();
    for cert in CertificateDer::pem_slice_iter(pem) {
        let cert = cert.ok().filter(|cert| RootCertStore::empty().add(cert.clone()).is_ok());
        certs.push(cert.ok_or(t!("Couldn't read the certificate in ca."))?);
    }
    if certs.is_empty() {
        return Err(t!("ca has no certificate in PEM format.").into());
    }
    Ok(certs)
}

fn read_client_certs(pem: &[u8]) -> Result<Vec<CertificateDer<'static>>, String> {
    if pem.len() > MAX_CA {
        return Err(t!("cert can be up to 100 KB.").into());
    }
    let mut certs = Vec::new();
    for cert in CertificateDer::pem_slice_iter(pem) {
        let cert = cert.ok().filter(|cert| ParsedCertificate::try_from(cert).is_ok());
        certs.push(cert.ok_or(t!("Couldn't read the certificate in cert."))?);
    }
    if certs.is_empty() {
        return Err(t!("cert has no certificate in PEM format.").into());
    }
    Ok(certs)
}

fn is_encrypted_key(pem: &[u8]) -> bool {
    let text = String::from_utf8_lossy(pem);
    text.contains("-----BEGIN ENCRYPTED PRIVATE KEY-----")
        || text.lines().any(|line| {
            let trimmed = line.trim();
            // `get`: other text in the file may have wider characters.
            trimmed.get(..10).is_some_and(|start| start.eq_ignore_ascii_case("proc-type:"))
                && trimmed[10..].to_ascii_uppercase().contains("ENCRYPTED")
        })
}

fn encrypted_key_error() -> String {
    t!("Private keys with a passphrase aren't supported. Save an unencrypted copy with: openssl pkey -in key.pem -out new.pem").into()
}

fn read_private_key(pem: &[u8]) -> Result<PrivateKeyDer<'static>, String> {
    if pem.len() > MAX_CA {
        return Err(t!("key can be up to 100 KB.").into());
    }
    if is_encrypted_key(pem) {
        return Err(encrypted_key_error());
    }
    if let Some(key) = PrivateKeyDer::pem_slice_iter(pem).next() {
        return key.map_err(|_| t!("Couldn't read the private key in key.").into());
    }
    Err(t!("key has no private key in PEM format.").into())
}

fn client_auth_error(error: rustls::Error) -> String {
    match error {
        rustls::Error::InconsistentKeys(_) => t!("The private key doesn't match the certificate."),
        rustls::Error::InvalidCertificate(_) => t!("Couldn't read the certificate in cert."),
        _ => t!("Couldn't use the client certificate and private key."),
    }
    .into()
}

/// Validates a newly picked PEM file (regular file, ≤ 100 KB, contains a certificate or private key) before remembering.
fn validate_and_remember_pem(picked: &Picked, path: &Path) -> Result<(String, String), String> {
    if !path.is_absolute() {
        return Err(t!("Couldn't remember the chosen file.").into());
    }
    let real = fs::canonicalize(path).map_err(|_| t!("Couldn't find the chosen file."))?;
    let meta = fs::metadata(&real).map_err(|_| t!("Couldn't find the chosen file."))?;
    if !meta.is_file() {
        return Err(t!("What was chosen isn't a file.").into());
    }
    if meta.len() > MAX_CA as u64 {
        return Err(t!("A certificate or key file can be up to 100 KB.").into());
    }
    let file = fs::File::open(&real).map_err(|_| t!("Couldn't read the chosen file."))?;
    let mut bytes = Vec::new();
    file.take((MAX_CA + 1) as u64).read_to_end(&mut bytes).map_err(|_| t!("Couldn't read the chosen file."))?;
    if bytes.len() > MAX_CA {
        return Err(t!("A certificate or key file can be up to 100 KB.").into());
    }
    let has_cert = CertificateDer::pem_slice_iter(&bytes).any(|res| res.is_ok());
    let has_key = !is_encrypted_key(&bytes) && PrivateKeyDer::pem_slice_iter(&bytes).any(|res| res.is_ok());
    if !has_cert && !has_key {
        if is_encrypted_key(&bytes) {
            return Err(encrypted_key_error());
        }
        return Err(t!("This file doesn't contain a certificate or private key in PEM format.").into());
    }
    picked.remember(&real, false, false)
}

/// Reads a previously picked PEM file without following links, enforcing the 100 KB limit and never leaking its path.
fn read_picked_pem(picked: &Picked, id: &str) -> Result<Vec<u8>, String> {
    let (path, name) = picked.find(id, false)?;
    match fs::symlink_metadata(&path) {
        Ok(meta) if !meta.is_file() => return Err(t!("Not a file: {path}", path = name)),
        Ok(meta) if meta.len() > MAX_CA as u64 => return Err(t!("{name} is too large (limit is 100 KB).", name)),
        Ok(_) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Err(t!("File not found: {path}", path = name)),
        Err(_) => return Err(t!("Couldn't read {name}.", name)),
    }
    let mut opts = fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    let file = opts.open(&path).map_err(|err| {
        if err.kind() == io::ErrorKind::NotFound {
            return t!("File not found: {path}", path = name);
        }
        #[cfg(unix)]
        if err.raw_os_error() == Some(libc::ELOOP) {
            return t!("Not a file: {path}", path = name);
        }
        t!("Couldn't read {name}.", name)
    })?;
    if !file.metadata().is_ok_and(|meta| meta.is_file()) {
        return Err(t!("Not a file: {path}", path = name));
    }
    let mut bytes = Vec::new();
    file.take((MAX_CA + 1) as u64).read_to_end(&mut bytes).map_err(|_| t!("Couldn't read {name}.", name))?;
    if bytes.len() > MAX_CA {
        return Err(t!("{name} is too large (limit is 100 KB).", name));
    }
    Ok(bytes)
}

/// Trusts what the given certificates have issued, and a server that has one of them itself.
#[derive(Debug)]
struct GivenVerifier {
    inner: Arc<WebPkiServerVerifier>,
    certs: Vec<CertificateDer<'static>>,
}

impl ServerCertVerifier for GivenVerifier {
    fn verify_server_cert(
        &self,
        cert: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let result = self.inner.verify_server_cert(cert, intermediates, name, ocsp, now);
        // A self-signed certificate is usually marked as an authority (`openssl req -x509`), and webpki takes no authority
        // for a server's own. It has looked at the dates before that, but not at the name.
        let Err(rustls::Error::InvalidCertificate(CertificateError::Other(other))) = &result else { return result };
        if !matches!(other.0.downcast_ref(), Some(webpki::Error::CaUsedAsEndEntity)) || !self.certs.iter().any(|given| given == cert) {
            return result;
        }
        verify_server_name(&ParsedCertificate::try_from(cert)?, name)?;
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(&self, message: &[u8], cert: &CertificateDer<'_>, signed: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls12_signature(message, cert, signed)
    }

    fn verify_tls13_signature(&self, message: &[u8], cert: &CertificateDer<'_>, signed: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls13_signature(message, cert, signed)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

/// Checks the certificate by `inner`, or takes any; that the server has its key is checked in both cases.
#[derive(Debug)]
struct Verifier {
    inner: Option<Arc<dyn ServerCertVerifier>>,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for Verifier {
    fn verify_server_cert(
        &self,
        cert: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let Some(inner) = &self.inner else { return Ok(ServerCertVerified::assertion()) };
        let verify = || inner.verify_server_cert(cert, intermediates, name, ocsp, now);
        // The system may look things up in the network meanwhile. That mustn't hold up everything else.
        match tokio::runtime::Handle::try_current().map(|handle| handle.runtime_flavor()) {
            Ok(tokio::runtime::RuntimeFlavor::MultiThread) => tokio::task::block_in_place(verify),
            _ => verify(),
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        crypto::verify_tls12_signature(message, cert, signed, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        crypto::verify_tls13_signature(message, cert, signed, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

async fn handshake(stream: Stream, name: ServerName<'static>, tls: Tls, picked: Arc<Picked>) -> Result<Stream, String> {
    let wrap = tls.wrap;
    let config = tokio::task::spawn_blocking(move || tls.config(&picked)).await;
    let config = config.map_err(|_| t!("Couldn't prepare the encryption.").to_owned())??;
    let connector = TlsConnector::from(Arc::new(config));
    match wrap {
        Some(Wrap::Tds) => {
            let mut connected = connector
                .connect(name, TdsStream::new(stream))
                .await
                .map_err(|error| handshake_error(&error))?;
            connected.get_mut().0.finish_handshake();
            Ok(Box::new(connected))
        }
        None => {
            let connected = connector.connect(name, stream).await.map_err(|error| handshake_error(&error))?;
            Ok(Box::new(connected))
        }
    }
}

fn alert_error(alert: AlertDescription) -> &'static str {
    use AlertDescription::{
        AccessDenied, BadCertificate, CertificateExpired, CertificateRequired, CertificateRevoked,
        CertificateUnknown, HandshakeFailure, NoApplicationProtocol, UnknownCA, UnsupportedCertificate,
    };
    match alert {
        CertificateRequired => t!("The server requires a client certificate."),
        UnknownCA => t!("The server doesn't trust the client certificate."),
        BadCertificate | UnsupportedCertificate | CertificateRevoked | CertificateExpired | CertificateUnknown | AccessDenied => {
            t!("The server rejected the client certificate.")
        }
        HandshakeFailure => t!("The server refused the encrypted connection (handshake failed — check the certificate and TLS settings)."),
        NoApplicationProtocol => t!("The server doesn't support any of the requested ALPN protocols."),
        _ => t!("The server refused the encrypted connection."),
    }
}

fn handshake_error(error: &io::Error) -> String {
    use CertificateError::{Expired, ExpiredContext, NotValidForName, NotValidForNameContext, UnknownIssuer};
    match error.get_ref().and_then(|error| error.downcast_ref()) {
        Some(rustls::Error::InvalidCertificate(NotValidForName | NotValidForNameContext { .. })) => t!("The server's certificate isn't for this name."),
        Some(rustls::Error::InvalidCertificate(Expired | ExpiredContext { .. })) => t!("The server's certificate has expired."),
        Some(rustls::Error::InvalidCertificate(UnknownIssuer)) => t!("The issuer of the server's certificate isn't trusted."),
        Some(rustls::Error::InvalidCertificate(_)) => t!("Couldn't verify the server's certificate."),
        Some(rustls::Error::AlertReceived(alert)) => alert_error(*alert),
        Some(_) => t!("Couldn't encrypt because the server's reply isn't TLS or there is no method in common."),
        None if error.kind() == io::ErrorKind::InvalidData => {
            t!("Couldn't encrypt because the server's reply isn't TLS or there is no method in common.")
        }
        None => t!("The connection was lost while starting encryption."),
    }
    .into()
}

#[cfg(test)]
#[path = "ext_socket_tests.rs"]
mod tests;
