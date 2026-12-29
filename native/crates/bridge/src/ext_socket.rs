//! TCP and TLS connections of extensions, and those to apps on this computer ([`crate::ext_ipc`]). The helper process
//! names a socket by a number of its own; the connection itself stays here.

use std::collections::{BTreeSet, HashMap};
use std::io;
use std::net::{IpAddr, SocketAddr};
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
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::server::ParsedCertificate;
use rustls::{CertificateError, ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::net::TcpStream;
use tokio::sync::{Semaphore, oneshot};
use tokio::task::JoinSet;
use tokio_rustls::TlsConnector;
use url::{Host, Url};

use crate::ext_ask::Asker;
use crate::ext_ipc::Apps;
use crate::ext_net::{Budget, Net, Origins, parse_timeout};

/// Sockets of one extension at the same time, those connecting too.
const MAX_SOCKETS: usize = 16;
/// Requests of one extension that wait, for all of its sockets.
const MAX_WAITING: usize = 1024;
const MAX_READ: usize = 64 * 1024;
const MAX_WRITE: usize = 5 * 1024 * 1024;
/// What waits to be written to one socket.
const MAX_QUEUED: usize = 8 * 1024 * 1024;
const MAX_CA: usize = 100 * 1024;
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

    pub fn new(net: Arc<Net>, origins: Origins, apps: Apps, asker: Asker) -> Self {
        Self {
            net,
            origins: Arc::new(origins),
            apps,
            asker,
            sockets: HashMap::new(),
            used: UsedIds::default(),
            waiting: Arc::new(Semaphore::new(MAX_WAITING)),
        }
    }

    /// Any request but `socket.close`. `answer` is called once, at once or later.
    pub fn request(&mut self, method: &str, params: &Value, answer: impl FnOnce(Result<Value, String>) + Send + 'static) {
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
        let socket = self.sockets.get_mut(&id).ok_or(baton_i18n::text(NOT_OPEN_ERROR))?;
        let work = match method {
            "socket.read" => socket.read()?,
            "socket.write" => socket.write(params)?,
            "socket.end" => socket.end()?,
            "socket.startTls" => socket.start_tls(Tls::read(params)?)?,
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
        let tls = Some(&params["tls"]).filter(|tls| !tls.is_null()).map(Tls::read).transpose()?;
        let tls = tls.map(|tls| Ok::<_, String>((tls.name(&host)?, tls))).transpose()?;
        let mut budget = Budget::new(parse_timeout(params.get("timeout"))?);

        self.take_place(id)?;

        let (net, origins, asker, at) = (self.net.clone(), self.origins.clone(), self.asker.clone(), host.clone());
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
                    Some((name, tls)) => handshake(stream, name, tls).await,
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

    fn start_tls(&mut self, tls: Tls) -> Result<Work, String> {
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
            Budget::new(START_TLS_TIMEOUT).run(handshake(reader.unsplit(writer), name, tls)).await
        }))
    }
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(|e| e.into_inner())
}

fn read_error(error: &io::Error) -> String {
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

struct Tls {
    /// The host if there is none.
    name: Option<ServerName<'static>>,
    verify: bool,
    /// Trusted instead of what the system trusts.
    ca: Option<Vec<CertificateDer<'static>>>,
}

impl Tls {
    fn read(options: &Value) -> Result<Self, String> {
        let options = options.as_object().ok_or(baton_i18n::text(FORMAT_ERROR))?;
        let given = |name: &str| options.get(name).filter(|value| !value.is_null());
        let name = given("servername").map(|name| {
            let name = name.as_str().and_then(|name| ServerName::try_from(name.to_owned()).ok());
            name.ok_or(t!("The servername isn't valid."))
        });
        let verify = given("verify").map(|verify| verify.as_bool().ok_or(t!("verify must be true or false.")));
        let ca = given("ca").map(|ca| read_ca(ca.as_str().ok_or(baton_i18n::text(FORMAT_ERROR))?));
        Ok(Self { name: name.transpose()?, verify: verify.transpose()?.unwrap_or(true), ca: ca.transpose()? })
    }

    fn name(&self, host: &Host<String>) -> Result<ServerName<'static>, String> {
        match (&self.name, host) {
            (Some(name), _) => Ok(name.clone()),
            (None, Host::Ipv4(ip)) => Ok(IpAddr::V4(*ip).into()),
            (None, Host::Ipv6(ip)) => Ok(IpAddr::V6(*ip).into()),
            (None, Host::Domain(name)) => ServerName::try_from(name.clone()).map_err(|_| t!("This server name can't be used for encryption. Set servername.").into()),
        }
    }

    /// May block, as it can read the certificates of the system.
    fn config(self) -> Result<ClientConfig, rustls::Error> {
        // Never the default of the process, which others may set.
        let provider = Arc::new(ring::default_provider());
        let inner: Option<Arc<dyn ServerCertVerifier>> = match (self.verify, self.ca) {
            (false, _) => None,
            (true, Some(certs)) => {
                let mut roots = RootCertStore::empty();
                certs.iter().try_for_each(|cert| roots.add(cert.clone()))?;
                let verifier = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider.clone()).build();
                let inner = verifier.map_err(|error| rustls::Error::General(error.to_string()))?;
                Some(Arc::new(GivenVerifier { inner, certs }))
            }
            (true, None) => Some(Arc::new(rustls_platform_verifier::Verifier::new(provider.clone())?)),
        };
        let config = ClientConfig::builder_with_provider(provider.clone())
            .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Verifier { inner, provider }))
            .with_no_client_auth();
        Ok(config)
    }
}

fn read_ca(pem: &str) -> Result<Vec<CertificateDer<'static>>, String> {
    if pem.len() > MAX_CA {
        return Err(t!("ca can be up to 100 KB.").into());
    }
    let mut certs = Vec::new();
    for cert in CertificateDer::pem_slice_iter(pem.as_bytes()) {
        let cert = cert.ok().filter(|cert| RootCertStore::empty().add(cert.clone()).is_ok());
        certs.push(cert.ok_or(t!("Couldn't read the certificate in ca."))?);
    }
    if certs.is_empty() {
        return Err(t!("ca has no certificate in PEM format.").into());
    }
    Ok(certs)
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

async fn handshake(stream: Stream, name: ServerName<'static>, tls: Tls) -> Result<Stream, String> {
    let config = tokio::task::spawn_blocking(move || tls.config()).await;
    let config = config.ok().and_then(Result::ok).ok_or(t!("Couldn't prepare the encryption."))?;
    let connected = TlsConnector::from(Arc::new(config)).connect(name, stream).await;
    Ok(Box::new(connected.map_err(|error| handshake_error(&error))?))
}

fn handshake_error(error: &io::Error) -> String {
    use CertificateError::{Expired, ExpiredContext, NotValidForName, NotValidForNameContext, UnknownIssuer};
    match error.get_ref().and_then(|error| error.downcast_ref()) {
        Some(rustls::Error::InvalidCertificate(NotValidForName | NotValidForNameContext { .. })) => t!("The server's certificate isn't for this name."),
        Some(rustls::Error::InvalidCertificate(Expired | ExpiredContext { .. })) => t!("The server's certificate has expired."),
        Some(rustls::Error::InvalidCertificate(UnknownIssuer)) => t!("The issuer of the server's certificate isn't trusted."),
        Some(rustls::Error::InvalidCertificate(_)) => t!("Couldn't verify the server's certificate."),
        Some(rustls::Error::AlertReceived(_)) => t!("The server refused the encrypted connection."),
        Some(_) => t!("Couldn't encrypt because the server's reply isn't TLS or there is no method in common."),
        None => t!("The connection was lost while starting encryption."),
    }
    .into()
}

#[cfg(test)]
#[path = "ext_socket_tests.rs"]
mod tests;
