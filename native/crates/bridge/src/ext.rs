//! Extensions with code: starts the helper process when it is needed and passes messages on.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use baton_core::extensions::{self, InstalledExtension};
use baton_core::Core;
use baton_ext::decorations::{DecoratedFile, MAX_TEXT};
use baton_ext::host::LANGUAGE_PACK;
use baton_ext::manifest::Contributions;
use baton_ext::permissions::Permissions;
use baton_ext::protocol::{Call, Folder, Level, MAX_LINE, ToApp, ToHost};
use serde_json::{Map, Value};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;

use crate::SHUTDOWN_MESSAGE;
use crate::ext_access::{self, Access};
use crate::ext_ask::{Answer, Ask, Asker, Question};
use crate::ext_dns::{Dns, DnsResolver, SystemDnsResolver};
use crate::ext_http::Http;
use crate::ext_ipc::Apps;
use crate::ext_net::{Net, Origins};
use crate::ext_picked::Picked;
use crate::ext_save::{self, Saves};
use crate::ext_secrets::{self, Owner, Secrets};
use crate::ext_server::Servers;
use crate::ext_settings::{self, Settings};
use crate::ext_socket::Sockets;
use crate::ext_sqlite::Sqlites;
use crate::ext_storage::StorageManager;

const START_TIMEOUT: Duration = Duration::from_secs(10);
/// For a page. A command may wait for a dialog the user hasn't answered yet, so it gets longer.
const CALL_TIMEOUT: Duration = Duration::from_secs(30);
const COMMAND_TIMEOUT: Duration = Duration::from_secs(600);

/// Files, Git and history: requests of one extension that run at the same time. More are refused, not kept.
const MAX_ACCESS: usize = 8;
/// Web requests of one extension at the same time; more are refused.
const MAX_HTTP: usize = 6;
/// An extension hears of changed files at most this often.
const FILES_CHANGED_EVERY: Duration = Duration::from_millis(500);

const START_TIMEOUT_ERROR: &str = mark!("The extension didn't start.");
const CALL_TIMEOUT_ERROR: &str = mark!("The extension isn't responding.");
const PROCESS_DIED_ERROR: &str = mark!("The extension host exited.");
const NOT_RUNNING_ERROR: &str = mark!("The extension isn't running.");
const STOPPED_ERROR: &str = mark!("The extension was stopped.");
const BUSY_ERROR: &str = mark!("Only 8 requests can run at a time. Try again after an earlier one finishes.");
const HTTP_BUSY_ERROR: &str = mark!("Only 6 web requests can run at a time. Try again after an earlier one finishes.");
const ABORTED_ERROR: &str = mark!("The request was canceled.");
const FOLDER_CHANGED_ERROR: &str = mark!("Another folder was opened in the meantime.");

const ALLOWED_WINDOW_METHODS: &[&str] = &[
    "views.refresh",
    "views.open",
    "ui.toast",
    "ui.confirm",
    "ui.input",
    "ui.openUrl",
    "editor.open",
    "editor.decorations.refresh",
];

/// For the window as well, with the permission of the same name.
const EDITOR_ACTIVE: &str = "editor.active";

/// Tells the helper of a request to a web server of its script.
const SERVER_REQUEST: &str = "server.request";

/// A script changes one of its own settings.
const SETTINGS_SET: &str = "settings.set";

/// Tells an extension the value of every setting after a change.
const SETTINGS_CHANGED: &str = "settings.changed";

const STORAGE_METHODS: &[&str] = &[
    "storage.get",
    "storage.set",
    "storage.delete",
    "storage.keys",
];

/// What an extension did, for the window.
#[derive(Clone, Debug, PartialEq)]
pub enum ExtEvent {
    Started { ext: String },
    /// Its script failed, was stopped by a limit, or the helper process ended.
    Stopped { ext: String, error: String },
    /// Something only the window can do; answer with [`ExtBackend::reply`]. `storage.*`, `settings.set` and what [`ext_access`] does
    /// never come here, and `editor.active` only with the permission.
    Request { id: u64, ext: String, method: String, params: Value },
    Log { ext: String, level: Level, text: String },
    /// The ports of all web servers it has open now, in the order they were opened. Told after each change, except when the
    /// extension stops: that closes them all.
    Servers { ext: String, ports: Vec<u16> },
    /// Baton itself, not the extension, needs the user or the key store; answer with [`ExtBackend::answer`].
    Ask { id: u64, ext: String, ask: Ask },
    /// The user or the extension changed one of its settings; `values` has all of them. It knows of it already if it runs.
    Settings { ext: String, values: Map<String, Value> },
}

/// What all managers of a backend share, one for each window: what is on disk, and how they hear of changes to it.
pub(crate) struct Shared {
    launcher: HostLauncher,
    storage: Arc<StorageManager>,
    /// With the key, so that one answer serves them all.
    secrets: Arc<Secrets>,
    /// Shared lazy system DNS resolver for `baton.dns`.
    dns: Arc<dyn DnsResolver>,
    /// The file with the texts of Baton's language, unless that is English.
    language_pack: Mutex<Option<PathBuf>>,
    managers: Mutex<Vec<Peer>>,
}

struct Peer {
    /// Weak: a manager ends when the last [`ExtBackend`] of it is dropped.
    commands: mpsc::WeakUnboundedSender<Cmd>,
    messages: mpsc::UnboundedSender<HostMsg>,
}

impl Shared {
    fn new(core: &Core, launcher: HostLauncher) -> Self {
        Self {
            launcher,
            storage: Arc::default(),
            secrets: Arc::new(Secrets::of_installed(core.clone())),
            dns: Arc::new(SystemDnsResolver::new()),
            language_pack: Mutex::default(),
            managers: Mutex::default(),
        }
    }

    /// Those that still run.
    fn managers(&self) -> MutexGuard<'_, Vec<Peer>> {
        let mut managers = self.managers.lock().unwrap_or_else(|e| e.into_inner());
        managers.retain(|peer| !peer.messages.is_closed());
        managers
    }

    /// No password is saved while this is held.
    pub(crate) async fn lock_secrets(&self) -> tokio::sync::OwnedMutexGuard<()> {
        self.secrets.lock_files().await
    }

    /// Tells every manager that `origin` isn't always allowed any more.
    pub(crate) fn forget_origin(&self, ext: &str, origin: &str) {
        for peer in self.managers().iter() {
            let _ = peer.messages.send(HostMsg::ForgetOrigin { ext: ext.to_owned(), origin: origin.to_owned() });
        }
    }

    /// Tells the managers other than the one of `own` of new values.
    fn tell_others(&self, own: &mpsc::UnboundedSender<HostMsg>, ext: &str, values: &Map<String, Value>) {
        for peer in self.managers().iter().filter(|peer| !peer.messages.same_channel(own)) {
            let _ = peer.messages.send(HostMsg::SettingChanged { ext: ext.to_owned(), values: values.clone() });
        }
    }

    /// Ends all of them, at the same time.
    async fn shutdown(&self) {
        let waiting: Vec<_> = self
            .managers()
            .iter()
            .filter_map(|peer| {
                let (done, ended) = oneshot::channel();
                peer.commands.upgrade()?.send(Cmd::Shutdown { done }).ok()?;
                Some(ended)
            })
            .collect();
        // Each one kills its helper on its own; this only waits for all of them.
        for ended in waiting {
            let _ = ended.await;
        }
    }
}

/// Commands to the helper process of one window; cheap to clone.
#[derive(Clone)]
pub struct ExtBackend {
    core: Core,
    handle: tokio::runtime::Handle,
    cmd_tx: mpsc::UnboundedSender<Cmd>,
    shared: Arc<Shared>,
    /// How often each extension was stopped: one stopped while its script is still being read must not start.
    stops: Arc<Mutex<HashMap<String, u64>>>,
}

/// The events, in order; `None` once the backend has shut down or [`ExtBackend::close`] was called.
#[derive(Clone)]
pub struct ExtReceiver {
    rx: async_channel::Receiver<ExtEvent>,
}

impl ExtReceiver {
    pub async fn recv(&self) -> Option<ExtEvent> {
        self.rx.recv().await.ok()
    }
}

impl ExtBackend {
    pub(crate) fn start_manager(core: Core, handle: &tokio::runtime::Handle) -> (Self, ExtReceiver) {
        Self::start_manager_with_launcher(core, handle, HostLauncher::CurrentExe)
    }

    #[cfg(test)]
    pub(crate) fn start_manager_with_host(
        core: Core,
        handle: &tokio::runtime::Handle,
        program: PathBuf,
        args: Vec<String>,
    ) -> (Self, ExtReceiver) {
        Self::start_manager_with_launcher(core, handle, HostLauncher::Custom { program, args })
    }

    fn start_manager_with_launcher(
        core: Core,
        handle: &tokio::runtime::Handle,
        launcher: HostLauncher,
    ) -> (Self, ExtReceiver) {
        let shared = Arc::new(Shared::new(&core, launcher));
        Self::start_sharing(core, handle, shared)
    }

    fn start_sharing(core: Core, handle: &tokio::runtime::Handle, shared: Arc<Shared>) -> (Self, ExtReceiver) {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (events_tx, events_rx) = async_channel::unbounded();
        let (host_tx, host_rx) = mpsc::unbounded_channel();
        shared.managers().push(Peer { commands: cmd_tx.downgrade(), messages: host_tx.clone() });
        handle.spawn(run_manager(core.clone(), shared.clone(), cmd_rx, (host_tx, host_rx), events_tx));
        (
            Self { core, handle: handle.clone(), cmd_tx, shared, stops: Arc::default() },
            ExtReceiver { rx: events_rx },
        )
    }

    /// Another manager, for another window: with a helper process, folder, events and limits of its own.
    pub(crate) fn another(&self) -> (Self, ExtReceiver) {
        Self::start_sharing(self.core.clone(), &self.handle, self.shared.clone())
    }

    pub(crate) fn shared(&self) -> Arc<Shared> {
        self.shared.clone()
    }

    /// Stops this manager's helper process and ends its events: its window is closed. Others go on.
    pub fn close(&self) {
        let (done, _) = oneshot::channel();
        let _ = self.cmd_tx.send(Cmd::Shutdown { done });
    }

    /// Reads the script `main` of the installed extension and runs it; restarts one that runs.
    /// `folder`: the open folder's path, of which the script only gets the name.
    pub fn start(&self, ext: String, main: String, folder: Option<String>) -> impl Future<Output = Result<(), String>> + Send + 'static {
        let core = self.core.clone();
        let storage = self.shared.storage.clone();
        let cmd_tx = self.cmd_tx.clone();
        let stops = self.stops.clone();
        let stop_count = move |ext: &str| stops.lock().unwrap_or_else(|e| e.into_inner()).get(ext).copied();
        let before = stop_count(&ext);
        let (tx, rx) = async_channel::bounded(1);
        self.handle.spawn(async move {
            let outcome = async {
                let loaded = load_verified_script(&core, &storage, &ext, &main).await?;
                if stop_count(&ext) != before {
                    return Err(baton_i18n::text(STOPPED_ERROR).to_owned());
                }
                let (reply_tx, reply_rx) = oneshot::channel();
                cmd_tx
                    .send(Cmd::Start { ext, loaded: Box::new(loaded), folder, reply: reply_tx })
                    .map_err(|_| baton_i18n::text(SHUTDOWN_MESSAGE).to_owned())?;
                reply_rx.await.unwrap_or_else(|_| Err(baton_i18n::text(SHUTDOWN_MESSAGE).to_owned()))
            }
            .await;
            let _ = tx.try_send(outcome);
        });
        async move { rx.recv().await.unwrap_or_else(|_| Err(baton_i18n::text(SHUTDOWN_MESSAGE).to_owned())) }
    }

    pub fn stop(&self, ext: &str) {
        *self.stops.lock().unwrap_or_else(|e| e.into_inner()).entry(ext.to_owned()).or_default() += 1;
        let _ = self.cmd_tx.send(Cmd::Stop { ext: ext.to_owned() });
    }

    /// Tells every running extension that another folder is open.
    pub fn set_folder(&self, folder: Option<String>) {
        let _ = self.cmd_tx.send(Cmd::SetFolder { folder });
    }

    /// The file with the texts of Baton's language, for helper processes of any window that start later. Without it they are
    /// English.
    pub fn set_language_pack(&self, path: PathBuf) {
        *self.shared.language_pack.lock().unwrap_or_else(|e| e.into_inner()) = Some(path);
    }

    /// Asks a running extension; fails when it takes too long or stops meanwhile.
    pub fn call(&self, ext: &str, call: Call) -> impl Future<Output = Result<Value, String>> + Send + 'static {
        let cmd_tx = self.cmd_tx.clone();
        let ext = ext.to_owned();
        let (tx, rx) = async_channel::bounded(1);
        self.handle.spawn(async move {
            let outcome = async {
                let (reply_tx, reply_rx) = oneshot::channel();
                cmd_tx
                    .send(Cmd::Call { ext, call, reply: reply_tx })
                    .map_err(|_| baton_i18n::text(SHUTDOWN_MESSAGE).to_owned())?;
                reply_rx.await.unwrap_or_else(|_| Err(baton_i18n::text(SHUTDOWN_MESSAGE).to_owned()))
            }
            .await;
            let _ = tx.try_send(outcome);
        });
        async move { rx.recv().await.unwrap_or_else(|_| Err(baton_i18n::text(SHUTDOWN_MESSAGE).to_owned())) }
    }

    /// Tells every running extension with the permission for it; see `ToHost::Event` for the names.
    /// One that is still starting is told afterwards.
    pub fn event(&self, name: &str, data: Value) {
        let _ = self.cmd_tx.send(Cmd::Event { name: name.to_owned(), data });
    }

    /// Tells one extension that its tab was closed, if it runs. `data`: see `view.closed` of `ToHost::Event`.
    pub fn view_closed(&self, ext: &str, data: Value) {
        let _ = self.cmd_tx.send(Cmd::ViewClosed { ext: ext.to_owned(), data });
    }

    /// The value of every setting of an installed extension, whether it runs or not.
    pub fn settings(&self, ext: String) -> impl Future<Output = Result<Map<String, Value>, String>> + Send + 'static {
        let (core, storage) = (self.core.clone(), self.shared.storage.clone());
        let (tx, rx) = async_channel::bounded(1);
        self.handle.spawn(async move {
            let outcome = async {
                let specs = ext_settings::specs(&core, &ext).await?;
                Ok(ext_settings::read(&core, &storage, &ext, specs).await?.values)
            }
            .await;
            let _ = tx.try_send(outcome);
        });
        async move { rx.recv().await.unwrap_or_else(|_| Err(baton_i18n::text(SHUTDOWN_MESSAGE).to_owned())) }
    }

    /// Changes one setting, `None` to its default; [`ExtEvent::Settings`] follows.
    pub fn set_setting(&self, ext: String, id: String, value: Option<Value>) -> impl Future<Output = Result<(), String>> + Send + 'static {
        let (reply_tx, reply_rx) = oneshot::channel();
        let change = SettingChange { ext, id, value, by: ChangedBy::Window(reply_tx) };
        let _ = self.cmd_tx.send(Cmd::SetSetting { change });
        async move { reply_rx.await.unwrap_or_else(|_| Err(baton_i18n::text(SHUTDOWN_MESSAGE).to_owned())) }
    }

    pub fn reply(&self, id: u64, result: Result<Value, String>) {
        let _ = self.cmd_tx.send(Cmd::Reply { id, result });
    }

    /// To [`ExtEvent::Ask`]. One that isn't answered keeps the request waiting.
    pub fn answer(&self, id: u64, answer: Answer) {
        let _ = self.cmd_tx.send(Cmd::Answer { id, answer });
    }

    /// Ends every manager that shares with this one.
    pub(crate) async fn shutdown_all(&self) {
        self.shared.shutdown().await;
    }

    #[cfg(test)]
    pub(crate) async fn shutdown(&self) {
        let (tx, rx) = oneshot::channel();
        if self.cmd_tx.send(Cmd::Shutdown { done: tx }).is_ok() {
            let _ = rx.await;
        }
    }

    #[cfg(test)]
    pub(crate) async fn kill_host_for_test(&self) {
        let (tx, rx) = oneshot::channel();
        if self.cmd_tx.send(Cmd::KillProcess { done: tx }).is_ok() {
            let _ = rx.await;
        }
    }
}

struct Loaded {
    script: String,
    /// What it asks for, as far as the user granted it.
    allowed: Permissions,
    source: String,
    /// See `InstalledExtension::origins`.
    origins: BTreeMap<String, bool>,
    /// Can't change until the manager has them; from then on it tells of changes.
    settings: Settings,
}

/// A change of a setting that is to be made.
pub(crate) struct SettingChange {
    ext: String,
    id: String,
    /// `None` for the default.
    value: Option<Value>,
    by: ChangedBy,
}

/// Who gets the answer.
enum ChangedBy {
    Window(oneshot::Sender<Result<(), String>>),
    Script { proc_epoch: u64, run_id: u64, host_id: u64 },
}

pub(crate) async fn find_installed(core: &Core, ext: &str) -> Result<InstalledExtension, String> {
    let installed = extensions::ext_list_installed(core).await.map_err(|e| e.message)?;
    installed.into_iter().find(|item| item.manifest.id == ext).ok_or_else(|| t!("Couldn't find the installed extension.").into())
}

async fn load_verified_script(core: &Core, storage: &StorageManager, ext: &str, main: &str) -> Result<Loaded, String> {
    let entry = find_installed(core, ext).await?;
    if !entry.enabled {
        return Err(t!("A disabled extension can't run.").into());
    }
    let Some(contrib) = Contributions::read(&entry.manifest.contributes)? else {
        return Err(t!("This extension has no code to run.").into());
    };
    if contrib.code.main != main {
        return Err(t!("The extension's start file doesn't match its manifest.").into());
    }
    let allowed = contrib.code.permissions.allowed_by(&Permissions::read_granted(&entry.granted));
    let script = extensions::ext_read_file(core, ext.to_owned(), main.to_owned()).await.map_err(|e| e.message)?;
    let settings = ext_settings::read(core, storage, ext, contrib.settings).await?;
    Ok(Loaded { script, allowed, source: entry.source, origins: entry.origins, settings })
}

enum HostLauncher {
    CurrentExe,
    #[cfg(test)]
    Custom { program: PathBuf, args: Vec<String> },
}

impl HostLauncher {
    fn resolve(&self) -> io::Result<(PathBuf, Vec<String>)> {
        match self {
            HostLauncher::CurrentExe => {
                let exe = std::env::current_exe()?;
                Ok((exe, vec!["--extension-host".into()]))
            }
            #[cfg(test)]
            HostLauncher::Custom { program, args } => Ok((program.clone(), args.clone())),
        }
    }
}

enum Cmd {
    Start {
        ext: String,
        loaded: Box<Loaded>,
        folder: Option<String>,
        reply: oneshot::Sender<Result<(), String>>,
    },
    Stop {
        ext: String,
    },
    SetFolder {
        folder: Option<String>,
    },
    Call {
        ext: String,
        call: Call,
        reply: oneshot::Sender<Result<Value, String>>,
    },
    Event {
        name: String,
        data: Value,
    },
    ViewClosed {
        ext: String,
        data: Value,
    },
    SetSetting {
        change: SettingChange,
    },
    Reply {
        id: u64,
        result: Result<Value, String>,
    },
    Answer {
        id: u64,
        answer: Answer,
    },
    Shutdown {
        done: oneshot::Sender<()>,
    },
    #[cfg(test)]
    KillProcess {
        done: oneshot::Sender<()>,
    },
}

pub(crate) enum HostMsg {
    Line { proc_epoch: u64, msg: ToApp },
    Closed { proc_epoch: u64 },
    /// Of [`StorageManager`], [`Secrets`] and [`Sockets`].
    StorageDone { proc_epoch: u64, ext: String, run_id: u64, host_id: u64, result: Result<Value, String> },
    /// Like `StorageDone`, for [`ext_access`]; `folder` is where it was done.
    AccessDone { proc_epoch: u64, ext: String, run_id: u64, host_id: u64, folder: Option<String>, result: Result<Value, String> },
    /// Like `StorageDone`, for a web request.
    HttpDone { proc_epoch: u64, ext: String, run_id: u64, host_id: u64, result: Result<Value, String> },
    /// The end of `server.start`, for the server `id`: its port. Comes before any request to that server.
    ServerStarted { proc_epoch: u64, ext: String, run_id: u64, host_id: u64, id: u64, result: Result<u16, String> },
    /// [`SERVER_REQUEST`] and its data.
    ServerRequest { proc_epoch: u64, ext: String, run_id: u64, data: Value },
    /// Whether the extension may have the file of the pending call `call_id`; `folder` is where it was looked for.
    DecorateChecked { call_id: u64, decorator: String, file: DecoratedFile, folder: String, readable: bool },
    /// All settings, if the change made a difference.
    SettingDone { change: SettingChange, result: Result<Option<Settings>, String> },
    Ask(Question),
    /// Another manager changed a setting.
    SettingChanged { ext: String, values: Map<String, Value> },
    /// The user took back that `origin` is always allowed.
    ForgetOrigin { ext: String, origin: String },
}

struct HostProcess {
    epoch: u64,
    writer_tx: mpsc::UnboundedSender<Vec<u8>>,
    child: Arc<tokio::sync::Mutex<Child>>,
}

impl HostProcess {
    fn spawn(
        launcher: &HostLauncher,
        language_pack: Option<&Path>,
        epoch: u64,
        host_tx: mpsc::UnboundedSender<HostMsg>,
    ) -> Result<Self, String> {
        let (program, args) = launcher
            .resolve()
            .map_err(|e| t!("Couldn't find the path of the extension host: {e}", e))?;

        let mut cmd = Command::new(program);
        cmd.args(args)
            .current_dir(std::env::temp_dir())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .env_clear();
        if let Some(path) = language_pack {
            cmd.env(LANGUAGE_PACK, path);
        }

        // An AppImage finds its own libraries through this.
        #[cfg(target_os = "linux")]
        if let Some(path) = std::env::var_os("LD_LIBRARY_PATH") {
            cmd.env("LD_LIBRARY_PATH", path);
        }

        #[cfg(windows)]
        {
            for key in ["SystemRoot", "SYSTEMROOT", "WINDIR", "SYSTEMDRIVE"] {
                if let Some(val) = std::env::var_os(key) {
                    cmd.env(key, val);
                }
            }
            cmd.creation_flags(baton_core::acp::CREATE_NO_WINDOW);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| t!("Couldn't start the extension host: {e}", e))?;
        let stdin = child.stdin.take().expect("stdin is piped");
        let stdout = child.stdout.take().expect("stdout is piped");
        let stderr = child.stderr.take().expect("stderr is piped");
        let child = Arc::new(tokio::sync::Mutex::new(child));

        // Drain stderr so the helper never blocks on a full pipe.
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if !line.is_empty() {
                    eprintln!("[baton-ext-host] {line}");
                }
            }
        });

        let (writer_tx, mut writer_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        tokio::spawn(async move {
            let mut stdin = stdin;
            while let Some(bytes) = writer_rx.recv().await {
                if stdin.write_all(&bytes).await.is_err() || stdin.flush().await.is_err() {
                    break;
                }
            }
            let _ = stdin.shutdown().await;
        });

        let reader_child = child.clone();
        tokio::spawn(async move {
            let mut reader = BufReader::new(stdout);
            let mut line = Vec::new();
            loop {
                line.clear();
                match read_line_bounded(&mut reader, &mut line, MAX_LINE).await {
                    Ok(true) => {
                        if line.iter().all(|b| b.is_ascii_whitespace()) {
                            continue;
                        }
                        if let Ok(msg) = serde_json::from_slice::<ToApp>(&line) {
                            let _ = host_tx.send(HostMsg::Line { proc_epoch: epoch, msg });
                        }
                    }
                    Ok(false) | Err(_) => break,
                }
            }
            let _ = tokio::time::timeout(Duration::from_millis(200), async {
                let mut guard = reader_child.lock().await;
                let _ = guard.wait().await;
            })
            .await;
            let _ = host_tx.send(HostMsg::Closed { proc_epoch: epoch });
        });

        Ok(Self { epoch, writer_tx, child })
    }

    fn send(&self, msg: &ToHost) -> Result<(), String> {
        let mut bytes = serde_json::to_vec(msg).map_err(|e| t!("Couldn't serialize the message: {e}", e))?;
        if bytes.len() + 1 > MAX_LINE {
            return Err(t!("The message is too large.").into());
        }
        bytes.push(b'\n');
        self.writer_tx
            .send(bytes)
            .map_err(|_| baton_i18n::text(PROCESS_DIED_ERROR).to_owned())
    }

    async fn kill(&self) {
        let mut child = self.child.lock().await;
        let _ = child.start_kill();
        let _ = tokio::time::timeout(Duration::from_millis(500), child.wait()).await;
    }
}

/// Reads one newline-terminated line of at most `max_len` bytes (excluding `\n`).
/// Returns `Ok(false)` on clean EOF, `Err` on oversized line or I/O failure.
async fn read_line_bounded<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    max_len: usize,
) -> io::Result<bool> {
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return Ok(!buf.is_empty());
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            if buf.len() + pos > max_len {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "line exceeds MAX_LINE"));
            }
            buf.extend_from_slice(&available[..pos]);
            reader.consume(pos + 1);
            if buf.last() == Some(&b'\r') {
                buf.pop();
            }
            return Ok(true);
        }
        let take = available.len();
        if buf.len() + take > max_len {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "line exceeds MAX_LINE"));
        }
        buf.extend_from_slice(available);
        reader.consume(take);
    }
}

enum ExtPhase {
    Starting { reply: oneshot::Sender<Result<(), String>>, deadline: Instant },
    Running,
}

struct ExtEntry {
    proc_epoch: u64,
    run_id: u64,
    folder: Option<String>,
    phase: ExtPhase,
    access: Arc<Access>,
    owner: Arc<Owner>,
    origins: Arc<Origins>,
    /// Web requests that run.
    fetches: Vec<Fetch>,
    /// Closed with the entry.
    sockets: Sockets,
    /// Canceled with the entry.
    dns: Dns,
    /// Temporary files removed with the entry.
    saves: Saves,
    /// Closed with the entry too.
    sqlites: Sqlites,
    /// Closed with the entry too.
    servers: Servers,
    /// Requests to them that came while it was starting.
    requests_waiting: Vec<Value>,
    /// When it was last told of changed files, and when it is to be told next.
    files_told: Option<Instant>,
    files_due: Option<Instant>,
    /// `editor.changed` that came while it was starting.
    editor_waiting: Option<Value>,
}

impl ExtEntry {
    fn is_running(&self) -> bool {
        matches!(self.phase, ExtPhase::Running)
    }
}

struct Fetch {
    /// The script's own number for it, to cancel it by.
    id: u64,
    host_id: u64,
    task: tokio::task::AbortHandle,
}

struct PendingCall {
    ext: String,
    proc_epoch: u64,
    run_id: u64,
    reply: oneshot::Sender<Result<Value, String>>,
    deadline: Instant,
}

struct PendingAppRequest {
    host_id: u64,
    ext: String,
    proc_epoch: u64,
    run_id: u64,
}

struct Manager {
    core: Core,
    shared: Arc<Shared>,
    events_tx: async_channel::Sender<ExtEvent>,
    host_tx: mpsc::UnboundedSender<HostMsg>,
    storage: Arc<StorageManager>,
    secrets: Arc<Secrets>,
    net: Arc<Net>,
    http: Arc<Http>,
    /// By the id of the event.
    questions: HashMap<u64, Question>,
    process: Option<HostProcess>,
    /// The last folder told by `set_folder`; newer than the one a start carries.
    folder: Option<Option<String>>,
    next_proc_epoch: u64,
    next_run_id: u64,
    next_call_id: u64,
    next_app_req_id: u64,
    extensions: HashMap<String, ExtEntry>,
    pending_calls: HashMap<u64, PendingCall>,
    pending_app_requests: HashMap<u64, PendingAppRequest>,
    /// Requests to [`ext_access`] that run, by extension; those of earlier runs too, until they end.
    access_running: HashMap<String, usize>,
    /// Changes of settings that wait, by extension: one after another, so that the last one counts. An extension is in here
    /// as long as one is being made.
    setting_changes: HashMap<String, VecDeque<SettingChange>>,
}

impl Manager {
    fn next_deadline(&self) -> Option<Instant> {
        let start_min = self.extensions.values().filter_map(|e| match &e.phase {
            ExtPhase::Starting { deadline, .. } => Some(*deadline),
            ExtPhase::Running => None,
        });
        let call_min = self.pending_calls.values().map(|c| c.deadline);
        let files_min = self.extensions.values().filter(|e| e.is_running()).filter_map(|e| e.files_due);
        start_min.chain(call_min).chain(files_min).min()
    }

    fn ensure_process(&mut self) -> Result<&HostProcess, String> {
        if self.process.is_none() {
            let epoch = self.next_proc_epoch;
            self.next_proc_epoch += 1;
            let language_pack = self.shared.language_pack.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let proc = HostProcess::spawn(&self.shared.launcher, language_pack.as_deref(), epoch, self.host_tx.clone())?;
            self.process = Some(proc);
        }
        Ok(self.process.as_ref().expect("process initialized"))
    }

    fn handle_start(
        &mut self,
        ext: String,
        loaded: Loaded,
        folder: Option<String>,
        reply: oneshot::Sender<Result<(), String>>,
    ) {
        let Loaded { script, allowed, source, origins, settings } = loaded;
        let folder = self.folder.clone().unwrap_or(folder);
        // Fail any previous instance of this extension cleanly before restarting.
        self.clear_ext_waiters(&ext, baton_i18n::text(STOPPED_ERROR));

        let proc_epoch = match self.ensure_process() {
            Ok(proc) => proc.epoch,
            Err(err) => {
                let _ = reply.send(Err(err));
                return;
            }
        };

        let wire_folder = folder.as_deref().map(folder_name);
        let msg = ToHost::Start { ext: ext.clone(), script, folder: wire_folder, settings: settings.values };
        if let Err(err) = self.process.as_ref().unwrap().send(&msg) {
            self.handle_process_closed(proc_epoch);
            let _ = reply.send(Err(err));
            return;
        }

        let run_id = self.next_run_id;
        self.next_run_id += 1;
        let owner = Arc::new(Owner { ext: ext.clone(), source });
        let picked_db = Picked::databases(self.core.data_dir(), &ext, &owner.source);
        let picked_cert = Picked::certificates(self.core.data_dir(), &ext, &owner.source);
        let asker = Asker { ext: ext.clone(), run_id, host_tx: self.host_tx.clone() };
        let saves = Saves::new(asker.clone());
        let socket_origins = Arc::new(Origins::of_sockets(&allowed.socket, origins.clone()).saved_for(&owner.source));
        let sockets = Sockets::new(self.net.clone(), socket_origins.clone(), Apps::new(allowed.ipc.clone()), picked_cert, asker.clone());
        let dns = Dns::new(self.core.clone(), self.shared.dns.clone(), socket_origins, asker.clone());
        let origins = Arc::new(Origins::new(allowed.http.clone(), origins).saved_for(&owner.source));
        let access = Arc::new(Access::new(allowed));
        let sqlites = Sqlites::new(access.clone(), picked_db, asker);
        let (host_tx, to) = (self.host_tx.clone(), ext.clone());
        let servers = Servers::new(access.clone(), move |data| {
            let _ = host_tx.send(HostMsg::ServerRequest { proc_epoch, ext: to.clone(), run_id, data });
        });
        self.extensions.insert(
            ext,
            ExtEntry {
                proc_epoch,
                run_id,
                folder,
                phase: ExtPhase::Starting { reply, deadline: Instant::now() + START_TIMEOUT },
                access,
                owner,
                origins,
                fetches: Vec::new(),
                sockets,
                dns,
                saves,
                sqlites,
                servers,
                requests_waiting: Vec::new(),
                files_told: None,
                files_due: None,
                editor_waiting: None,
            },
        );
    }

    fn handle_stop(&mut self, ext: &str) {
        let had = self.clear_ext_waiters(ext, baton_i18n::text(STOPPED_ERROR));
        if had && let Some(proc) = &self.process {
            let _ = proc.send(&ToHost::Stop { ext: ext.to_owned() });
        }
    }

    fn handle_set_folder(&mut self, folder: Option<String>) {
        self.folder = Some(folder.clone());
        let wire_folder = folder.as_deref().map(folder_name);
        let Some(proc) = &self.process else { return };
        let proc_epoch = proc.epoch;
        for (ext, entry) in &mut self.extensions {
            entry.folder = folder.clone();
            if entry.proc_epoch == proc_epoch {
                let _ = proc.send(&ToHost::Folder { ext: ext.clone(), folder: wire_folder.clone() });
            }
        }
    }

    fn handle_call(&mut self, ext: String, call: Call, reply: oneshot::Sender<Result<Value, String>>) {
        let Some(entry) = self.extensions.get(&ext) else {
            let _ = reply.send(Err(baton_i18n::text(NOT_RUNNING_ERROR).into()));
            return;
        };
        if !entry.is_running() {
            let _ = reply.send(Err(baton_i18n::text(NOT_RUNNING_ERROR).into()));
            return;
        }
        let proc_epoch = entry.proc_epoch;
        let run_id = entry.run_id;
        let Some(proc) = &self.process else {
            let _ = reply.send(Err(baton_i18n::text(PROCESS_DIED_ERROR).into()));
            return;
        };
        if proc.epoch != proc_epoch {
            let _ = reply.send(Err(baton_i18n::text(NOT_RUNNING_ERROR).into()));
            return;
        }
        let id = self.next_call_id;
        self.next_call_id += 1;
        let limit = match &call {
            Call::View { .. } | Call::Decorate { .. } | Call::Complete { .. } => CALL_TIMEOUT,
            Call::Command { .. } => COMMAND_TIMEOUT,
        };
        let sent = match call {
            // Sent once its file is checked; the call is pending already, so that a stop or too long a check ends it.
            Call::Decorate { decorator, file } => self.check_decorate(id, entry, decorator, file),
            call => proc.send(&ToHost::Call { id, ext: ext.clone(), call }),
        };
        if let Err(err) = sent {
            let _ = reply.send(Err(err));
            return;
        }
        self.pending_calls.insert(
            id,
            PendingCall { ext, proc_epoch, run_id, reply, deadline: Instant::now() + limit },
        );
    }

    /// The extension gets the text of the file, so it needs the permissions to read it. Whether they open this one is
    /// checked on a blocking thread.
    fn check_decorate(&self, call_id: u64, entry: &ExtEntry, decorator: String, file: DecoratedFile) -> Result<(), String> {
        entry.access.require(EDITOR_ACTIVE)?;
        entry.access.require("files.read")?;
        let folder = entry.folder.clone().filter(|path| !path.is_empty()).ok_or(baton_i18n::text(ext_access::NO_FOLDER))?;
        if file.text.len() > MAX_TEXT {
            return Err(t!("Files larger than 1 MB can't be read: {path}", path = file.path));
        }
        let (access, root, path) = (entry.access.clone(), folder.clone(), file.path.clone());
        let work = tokio::task::spawn_blocking(move || {
            std::fs::canonicalize(root).is_ok_and(|root| access.readable(&root, &path).is_some())
        });
        let host_tx = self.host_tx.clone();
        tokio::spawn(async move {
            let readable = work.await.unwrap_or(false);
            let _ = host_tx.send(HostMsg::DecorateChecked { call_id, decorator, file, folder, readable });
        });
        Ok(())
    }

    fn handle_decorate_checked(&mut self, call_id: u64, decorator: String, file: DecoratedFile, folder: &str, readable: bool) {
        // Not there anymore if it took too long or that run of the extension is over; then it was answered.
        let Some(pending) = self.pending_calls.get(&call_id) else { return };
        let (ext, proc_epoch, run_id) = (pending.ext.clone(), pending.proc_epoch, pending.run_id);
        let same_folder = self.run_of(proc_epoch, &ext, run_id).map(|entry| entry.folder.as_deref() == Some(folder));
        let sent = match (same_folder, &self.process) {
            (Some(true), Some(_)) if !readable => Err(t!("Couldn't show this file to the extension: {path}", path = file.path)),
            (Some(true), Some(proc)) => proc.send(&ToHost::Call { id: call_id, ext, call: Call::Decorate { decorator, file } }),
            (Some(false), _) => Err(baton_i18n::text(FOLDER_CHANGED_ERROR).into()),
            _ => Err(baton_i18n::text(NOT_RUNNING_ERROR).into()),
        };
        if let Err(error) = sent
            && let Some(pending) = self.pending_calls.remove(&call_id)
        {
            let _ = pending.reply.send(Err(error));
        }
    }

    fn handle_event(&mut self, name: &str, data: Value) {
        let Some(proc) = &self.process else { return };
        for (ext, entry) in self.extensions.iter_mut().filter(|(_, entry)| entry.proc_epoch == proc.epoch) {
            match name {
                // Sent when it is due, see `tell_files_changed`.
                "files.changed" if entry.access.require("files.read").is_ok() => {
                    let next = entry.files_told.map_or_else(Instant::now, |told| told + FILES_CHANGED_EVERY);
                    entry.files_due.get_or_insert(next);
                }
                "editor.changed" if entry.access.require(EDITOR_ACTIVE).is_ok() => {
                    if entry.is_running() {
                        let _ = proc.send(&ToHost::Event { ext: ext.clone(), name: name.to_owned(), data: data.clone() });
                    } else {
                        entry.editor_waiting = Some(data.clone());
                    }
                }
                _ => {}
            }
        }
        self.tell_files_changed(Instant::now());
    }

    fn handle_view_closed(&self, ext: String, mut data: Value) {
        let Some(proc) = &self.process else { return };
        // One that is starting has nothing to clean up yet.
        if !self.extensions.get(&ext).is_some_and(|entry| entry.is_running() && entry.proc_epoch == proc.epoch) {
            return;
        }
        let event = |data: &Value| ToHost::Event { ext: ext.clone(), name: "view.closed".into(), data: data.clone() };
        if proc.send(&event(&data)).is_err() {
            // More was typed than one message holds; that it closed matters more.
            data["values"] = serde_json::json!({});
            let _ = proc.send(&event(&data));
        }
    }

    fn set_setting(&mut self, change: SettingChange) {
        if let Some(waiting) = self.setting_changes.get_mut(&change.ext) {
            waiting.push_back(change);
        } else {
            self.setting_changes.insert(change.ext.clone(), VecDeque::new());
            self.make_change(change);
        }
    }

    fn make_change(&self, change: SettingChange) {
        let (core, storage, host_tx) = (self.core.clone(), self.storage.clone(), self.host_tx.clone());
        let shared = self.shared.clone();
        tokio::spawn(async move {
            let result = ext_settings::set(&core, &storage, &change.ext, &change.id, change.value.clone()).await;
            // While the values are still locked, so that every manager hears of changes in the order they were made.
            if let Ok(Some(settings)) = &result {
                shared.tell_others(&host_tx, &change.ext, &settings.values);
            }
            let _ = host_tx.send(HostMsg::SettingDone { change, result });
        });
    }

    fn handle_setting_done(&mut self, change: SettingChange, result: Result<Option<Settings>, String>) {
        let SettingChange { ext, by, .. } = change;
        let result = result.map(|changed| {
            if let Some(settings) = changed {
                self.tell_settings(&ext, settings.values);
            }
        });
        match by {
            ChangedBy::Window(reply) => {
                let _ = reply.send(result);
            }
            ChangedBy::Script { proc_epoch, run_id, host_id } => {
                self.handle_storage_done(proc_epoch, ext.clone(), run_id, host_id, result.map(|()| Value::Null));
            }
        }
        match self.setting_changes.get_mut(&ext).and_then(VecDeque::pop_front) {
            Some(next) => self.make_change(next),
            None => {
                self.setting_changes.remove(&ext);
            }
        }
    }

    /// One that is starting is told at once too: the helper keeps it until the script has run, and an answer to
    /// [`SETTINGS_SET`] must not come before it.
    fn tell_settings(&self, ext: &str, values: Map<String, Value>) {
        if let Some(proc) = &self.process
            && self.extensions.get(ext).is_some_and(|entry| entry.proc_epoch == proc.epoch)
        {
            let _ = proc.send(&ToHost::Event { ext: ext.to_owned(), name: SETTINGS_CHANGED.into(), data: values.clone().into() });
        }
        let _ = self.events_tx.try_send(ExtEvent::Settings { ext: ext.to_owned(), values });
    }

    /// What runs asks again from now on.
    fn forget_origin(&self, ext: &str, origin: &str) {
        if let Some(entry) = self.extensions.get(ext) {
            entry.origins.forget(origin);
            entry.sockets.forget_origin(origin);
        }
    }

    fn tell_files_changed(&mut self, now: Instant) {
        let Some(proc) = &self.process else { return };
        for (ext, entry) in &mut self.extensions {
            if entry.is_running() && entry.files_due.is_some_and(|due| due <= now) {
                (entry.files_told, entry.files_due) = (Some(now), None);
                let _ = proc.send(&ToHost::Event { ext: ext.clone(), name: "files.changed".into(), data: Value::Null });
            }
        }
    }

    fn handle_app_reply(&mut self, app_req_id: u64, result: Result<Value, String>) {
        let Some(pending) = self.pending_app_requests.remove(&app_req_id) else {
            return;
        };
        let Some(proc) = &self.process else { return };
        if proc.epoch != pending.proc_epoch {
            return;
        }
        let alive = self
            .extensions
            .get(&pending.ext)
            .is_some_and(|e| e.proc_epoch == pending.proc_epoch && e.run_id == pending.run_id);
        if !alive {
            return;
        }
        let _ = proc.send(&ToHost::Reply { id: pending.host_id, result });
    }

    fn handle_question(&mut self, question: Question) {
        let runs = self.extensions.get(&question.ext).is_some_and(|entry| entry.run_id == question.run_id);
        if !runs {
            return;
        }
        let id = self.next_app_req_id;
        self.next_app_req_id += 1;
        let _ = self.events_tx.try_send(ExtEvent::Ask { id, ext: question.ext.clone(), ask: question.ask.clone() });
        self.questions.insert(id, question);
    }

    fn handle_answer(&mut self, id: u64, answer: Answer) {
        if let Some(question) = self.questions.remove(&id) {
            let _ = question.reply.send(answer);
        }
    }

    fn handle_host_line(&mut self, proc_epoch: u64, msg: ToApp) {
        if self.process.as_ref().map(|p| p.epoch) != Some(proc_epoch) {
            return;
        }
        match msg {
            ToApp::Started { ext } => {
                let Some(entry) = self.extensions.get_mut(&ext) else { return };
                if entry.proc_epoch != proc_epoch {
                    return;
                }
                let prev = std::mem::replace(&mut entry.phase, ExtPhase::Running);
                if let ExtPhase::Starting { reply, .. } = prev {
                    let _ = reply.send(Ok(()));
                }
                if let Some(data) = entry.editor_waiting.take()
                    && let Some(proc) = &self.process
                {
                    let _ = proc.send(&ToHost::Event { ext: ext.clone(), name: "editor.changed".into(), data });
                }
                for data in std::mem::take(&mut entry.requests_waiting) {
                    if let Some(proc) = &self.process {
                        let _ = proc.send(&ToHost::Event { ext: ext.clone(), name: SERVER_REQUEST.into(), data });
                    }
                }
                let _ = self.events_tx.try_send(ExtEvent::Started { ext });
            }
            ToApp::Stopped { ext, error } => {
                let matches_epoch = self.extensions.get(&ext).is_some_and(|e| e.proc_epoch == proc_epoch);
                if !matches_epoch {
                    return;
                }
                self.clear_ext_waiters(&ext, &error);
                let _ = self.events_tx.try_send(ExtEvent::Stopped { ext, error });
            }
            ToApp::Reply { id, result } => {
                let Some(pending) = self.pending_calls.remove(&id) else {
                    return;
                };
                if pending.proc_epoch != proc_epoch {
                    return;
                }
                let alive = self
                    .extensions
                    .get(&pending.ext)
                    .is_some_and(|e| e.proc_epoch == proc_epoch && e.run_id == pending.run_id);
                if !alive {
                    return;
                }
                let _ = pending.reply.send(result);
            }
            ToApp::Log { ext, level, text } => {
                if !self.extensions.get(&ext).is_some_and(|e| e.proc_epoch == proc_epoch) {
                    return;
                }
                let _ = self.events_tx.try_send(ExtEvent::Log { ext, level, text });
            }
            ToApp::Request { id: host_id, ext, method, params } => {
                let Some(entry) = self.extensions.get(&ext) else { return };
                if entry.proc_epoch != proc_epoch {
                    return;
                }
                let run_id = entry.run_id;
                let folder = entry.folder.clone();

                if STORAGE_METHODS.contains(&method.as_str()) {
                    let storage = self.storage.clone();
                    let data_dir = self.core.data_dir().to_path_buf();
                    let host_tx = self.host_tx.clone();
                    tokio::spawn(async move {
                        let result = storage.handle(data_dir, ext.clone(), folder, method, params).await;
                        let _ = host_tx.send(HostMsg::StorageDone { proc_epoch, ext, run_id, host_id, result });
                    });
                    return;
                }

                if method == SETTINGS_SET {
                    let Some(id) = params["id"].as_str().map(str::to_owned) else {
                        self.answer(host_id, Err(t!("The request isn't valid.").into()));
                        return;
                    };
                    let value = params.get("value").filter(|value| !value.is_null()).cloned();
                    self.set_setting(SettingChange { ext, id, value, by: ChangedBy::Script { proc_epoch, run_id, host_id } });
                    return;
                }

                if ext_save::is_save_method(&method) {
                    self.start_save(host_id, ext, &method, &params);
                    return;
                }

                if ext_access::permission_of(&method).is_some() {
                    if let Err(error) = self.start_access(host_id, &ext, method, params) {
                        self.answer(host_id, Err(error));
                    }
                    return;
                }

                if let Some(permission) = ext_secrets::permission_of(&method) {
                    if let Err(error) = entry.access.require(permission) {
                        self.answer(host_id, Err(error));
                        return;
                    }
                    let (secrets, owner, host_tx) = (self.secrets.clone(), entry.owner.clone(), self.host_tx.clone());
                    let asker = Asker { ext: ext.clone(), run_id, host_tx: host_tx.clone() };
                    tokio::spawn(async move {
                        let result = secrets.handle(&owner, &asker, &method, &params).await;
                        let _ = host_tx.send(HostMsg::StorageDone { proc_epoch, ext, run_id, host_id, result });
                    });
                    return;
                }

                if method == "http.fetch" {
                    if let Err(error) = self.start_fetch(host_id, &ext, params) {
                        self.answer(host_id, Err(error));
                    }
                    return;
                }
                if method == "http.abort" {
                    self.abort_fetch(&ext, params["id"].as_u64());
                    self.answer(host_id, Ok(Value::Null));
                    return;
                }

                if method.starts_with("socket.") || method == "ipc.connect" {
                    self.start_socket(host_id, ext, &method, &params);
                    return;
                }

                if method == "dns.resolve" || method == "dns.abort" {
                    self.start_dns(host_id, ext, &method, &params);
                    return;
                }

                if method.starts_with("sqlite.") {
                    self.start_sqlite(host_id, ext, &method, &params);
                    return;
                }

                if method.starts_with("server.") {
                    self.start_server(host_id, ext, &method, &params);
                    return;
                }

                if method == EDITOR_ACTIVE && let Err(error) = entry.access.require(EDITOR_ACTIVE) {
                    self.answer(host_id, Err(error));
                    return;
                }
                if method == EDITOR_ACTIVE || ALLOWED_WINDOW_METHODS.contains(&method.as_str()) {
                    let app_req_id = self.next_app_req_id;
                    self.next_app_req_id += 1;
                    self.pending_app_requests.insert(
                        app_req_id,
                        PendingAppRequest { host_id, ext: ext.clone(), proc_epoch, run_id },
                    );
                    let _ = self.events_tx.try_send(ExtEvent::Request { id: app_req_id, ext, method, params });
                    return;
                }

                self.answer(host_id, Err(t!("This request isn't allowed: {method}", method)));
            }
        }
    }

    /// Answers a [`ToApp::Request`] of the running helper. An answer that is too long becomes an error.
    fn answer(&self, host_id: u64, result: Result<Value, String>) {
        let Some(proc) = &self.process else { return };
        if let Err(error) = proc.send(&ToHost::Reply { id: host_id, result }) {
            let _ = proc.send(&ToHost::Reply { id: host_id, result: Err(error) });
        }
    }

    /// Runs a request to [`ext_access`] on a blocking thread, unless it isn't permitted or there are too many.
    fn start_access(&mut self, host_id: u64, ext: &str, method: String, params: Value) -> Result<(), String> {
        let Some(entry) = self.extensions.get(ext) else { return Ok(()) };
        entry.access.require(ext_access::permission_of(&method).unwrap_or_default())?;
        let running = self.access_running.entry(ext.to_owned()).or_default();
        if *running >= MAX_ACCESS {
            return Err(baton_i18n::text(BUSY_ERROR).into());
        }
        *running += 1;
        let (proc_epoch, run_id, folder) = (entry.proc_epoch, entry.run_id, entry.folder.clone());
        let (access, ext, host_tx) = (entry.access.clone(), ext.to_owned(), self.host_tx.clone());
        let at = folder.clone();
        let work = tokio::task::spawn_blocking(move || access.run(at.as_deref(), &method, &params));
        tokio::spawn(async move {
            let result = work.await.unwrap_or_else(|_| Err(t!("Couldn't handle the request.").into()));
            let _ = host_tx.send(HostMsg::AccessDone { proc_epoch, ext, run_id, host_id, folder, result });
        });
        Ok(())
    }

    /// Sends a web request, unless it isn't permitted at all or there are too many. Where it goes is checked by [`Http`].
    fn start_fetch(&mut self, host_id: u64, ext: &str, params: Value) -> Result<(), String> {
        let Some(entry) = self.extensions.get_mut(ext) else { return Ok(()) };
        entry.access.require("http")?;
        if entry.fetches.len() >= MAX_HTTP {
            return Err(baton_i18n::text(HTTP_BUSY_ERROR).into());
        }
        let id = params["id"].as_u64().ok_or(t!("The request isn't valid."))?;
        let (proc_epoch, run_id) = (entry.proc_epoch, entry.run_id);
        let (http, owner, origins) = (self.http.clone(), entry.owner.clone(), entry.origins.clone());
        let asker = Asker { ext: ext.to_owned(), run_id, host_tx: self.host_tx.clone() };
        let work = tokio::spawn(async move { http.fetch(&owner, &origins, &asker, &params).await });
        entry.fetches.push(Fetch { id, host_id, task: work.abort_handle() });
        let (ext, host_tx) = (ext.to_owned(), self.host_tx.clone());
        tokio::spawn(async move {
            let result = work.await.unwrap_or_else(|_| Err(baton_i18n::text(ABORTED_ERROR).into()));
            let _ = host_tx.send(HostMsg::HttpDone { proc_epoch, ext, run_id, host_id, result });
        });
        Ok(())
    }

    /// Its answer is an error, as soon as it has stopped.
    fn abort_fetch(&mut self, ext: &str, id: Option<u64>) {
        let fetches = self.extensions.get(ext).into_iter().flat_map(|entry| &entry.fetches);
        fetches.filter(|fetch| Some(fetch.id) == id).for_each(|fetch| fetch.task.abort());
    }

    /// Passes a request on to the sockets of the extension, which connections to apps on this computer are too. Where one connects
    /// to is checked by [`Net`] and [`Apps`].
    fn start_socket(&mut self, host_id: u64, ext: String, method: &str, params: &Value) {
        let Some(entry) = self.extensions.get_mut(&ext) else { return };
        let permitted = match method {
            "ipc.connect" => entry.access.require("ipc"),
            "socket.connect" | "socket.startTls" | "socket.pickPem" => entry.access.require("socket"),
            // Either opened what this is about.
            _ => entry.access.require("socket").or_else(|error| entry.access.require("ipc").map_err(|_| error)),
        };
        if let Err(error) = permitted {
            return self.answer(host_id, Err(error));
        }
        if method == "socket.close" {
            entry.sockets.close(params["id"].as_u64());
            return self.answer(host_id, Ok(Value::Null));
        }
        let (proc_epoch, run_id, host_tx) = (entry.proc_epoch, entry.run_id, self.host_tx.clone());
        entry.sockets.request(method, params, move |result| {
            let _ = host_tx.send(HostMsg::StorageDone { proc_epoch, ext, run_id, host_id, result });
        });
    }

    /// Passes a DNS lookup or cancel request on to the extension's [`Dns`]; uses the `socket` permission.
    fn start_dns(&mut self, host_id: u64, ext: String, method: &str, params: &Value) {
        let Some(entry) = self.extensions.get_mut(&ext) else { return };
        if let Err(error) = entry.access.require("socket") {
            return self.answer(host_id, Err(error));
        }
        if method == "dns.abort" {
            entry.dns.abort(params["id"].as_u64());
            return self.answer(host_id, Ok(Value::Null));
        }
        let (proc_epoch, run_id, host_tx) = (entry.proc_epoch, entry.run_id, self.host_tx.clone());
        entry.dns.resolve(params, move |result| {
            let _ = host_tx.send(HostMsg::StorageDone { proc_epoch, ext, run_id, host_id, result });
        });
    }

    /// Passes a save-as request on to the extension's open saves; needs no permission.
    fn start_save(&mut self, host_id: u64, ext: String, method: &str, params: &Value) {
        let Some(entry) = self.extensions.get_mut(&ext) else { return };
        let (proc_epoch, run_id, host_tx) = (entry.proc_epoch, entry.run_id, self.host_tx.clone());
        entry.saves.request(method, params, move |result| {
            let _ = host_tx.send(HostMsg::StorageDone { proc_epoch, ext, run_id, host_id, result });
        });
    }

    /// Passes a request on to the SQLite databases of the extension, which check what may be opened.
    fn start_sqlite(&mut self, host_id: u64, ext: String, method: &str, params: &Value) {
        let Some(entry) = self.extensions.get_mut(&ext) else { return };
        let (proc_epoch, run_id, folder, host_tx) =
            (entry.proc_epoch, entry.run_id, entry.folder.clone(), self.host_tx.clone());
        entry.sqlites.request(folder.as_deref(), method, params, move |result| {
            let _ = host_tx.send(HostMsg::StorageDone { proc_epoch, ext, run_id, host_id, result });
        });
    }

    /// Passes a request on to the web servers of the extension.
    fn start_server(&mut self, host_id: u64, ext: String, method: &str, params: &Value) {
        let Some(entry) = self.extensions.get_mut(&ext) else { return };
        if let Err(error) = entry.access.require("server") {
            return self.answer(host_id, Err(error));
        }
        let result = match method {
            "server.start" => {
                let (proc_epoch, run_id, host_tx, to) = (entry.proc_epoch, entry.run_id, self.host_tx.clone(), ext);
                let started = entry.servers.start(params, entry.folder.clone(), move |id, result| {
                    let _ = host_tx.send(HostMsg::ServerStarted { proc_epoch, ext: to, run_id, host_id, id, result });
                });
                match started {
                    Ok(()) => return,
                    Err(error) => Err(error),
                }
            }
            "server.respond" => entry.servers.respond(params).map(|()| Value::Null),
            "server.close" => {
                if entry.servers.close(params["id"].as_u64()) {
                    self.tell_servers(&ext);
                }
                Ok(Value::Null)
            }
            _ => Err(t!("This request isn't allowed: {method}", method)),
        };
        self.answer(host_id, result);
    }

    fn tell_servers(&self, ext: &str) {
        if let Some(entry) = self.extensions.get(ext) {
            let _ = self.events_tx.try_send(ExtEvent::Servers { ext: ext.to_owned(), ports: entry.servers.ports() });
        }
    }

    /// The extension, if it is still this run of it.
    fn run_of(&mut self, proc_epoch: u64, ext: &str, run_id: u64) -> Option<&mut ExtEntry> {
        self.process.as_ref().filter(|proc| proc.epoch == proc_epoch)?;
        self.extensions.get_mut(ext).filter(|entry| entry.proc_epoch == proc_epoch && entry.run_id == run_id)
    }

    fn handle_server_started(&mut self, proc_epoch: u64, ext: &str, run_id: u64, host_id: u64, id: u64, result: Result<u16, String>) {
        let Some(entry) = self.run_of(proc_epoch, ext, run_id) else { return };
        let result = entry.servers.started(id, result);
        if result.is_ok() {
            self.tell_servers(ext);
        }
        self.answer(host_id, result.map(|port| serde_json::json!({ "port": port })));
    }

    /// While the script is still being run, the request waits.
    fn handle_server_request(&mut self, proc_epoch: u64, ext: String, run_id: u64, data: Value) {
        let Some(entry) = self.run_of(proc_epoch, &ext, run_id).filter(|entry| entry.servers.is_waiting(&data)) else { return };
        if !entry.is_running() {
            entry.requests_waiting.retain(|request| entry.servers.is_waiting(request));
            entry.requests_waiting.push(data);
        } else if let Some(proc) = &self.process {
            let _ = proc.send(&ToHost::Event { ext, name: SERVER_REQUEST.into(), data });
        }
    }

    fn handle_access_done(
        &mut self,
        proc_epoch: u64,
        ext: String,
        run_id: u64,
        host_id: u64,
        folder: Option<String>,
        result: Result<Value, String>,
    ) {
        if let Some(running) = self.access_running.get_mut(&ext) {
            *running -= 1;
            if *running == 0 {
                self.access_running.remove(&ext);
            }
        }
        // Nothing of the folder before is told, but the script isn't left waiting.
        let same_folder = self.extensions.get(&ext).is_some_and(|entry| entry.folder == folder);
        let result = if same_folder { result } else { Err(baton_i18n::text(FOLDER_CHANGED_ERROR).into()) };
        self.handle_storage_done(proc_epoch, ext, run_id, host_id, result);
    }

    fn handle_storage_done(
        &mut self,
        proc_epoch: u64,
        ext: String,
        run_id: u64,
        host_id: u64,
        result: Result<Value, String>,
    ) {
        let Some(proc) = &self.process else { return };
        if proc.epoch != proc_epoch {
            return;
        }
        let alive = self
            .extensions
            .get(&ext)
            .is_some_and(|e| e.proc_epoch == proc_epoch && e.run_id == run_id);
        if !alive {
            return;
        }
        self.answer(host_id, result);
    }

    fn handle_process_closed(&mut self, proc_epoch: u64) {
        if self.process.as_ref().map(|p| p.epoch) != Some(proc_epoch) {
            return;
        }
        self.process = None;
        let affected: Vec<String> = self
            .extensions
            .iter()
            .filter_map(|(ext, entry)| (entry.proc_epoch == proc_epoch).then_some(ext.clone()))
            .collect();
        for ext in affected {
            self.clear_ext_waiters(&ext, baton_i18n::text(PROCESS_DIED_ERROR));
            let _ = self
                .events_tx
                .try_send(ExtEvent::Stopped { ext, error: baton_i18n::text(PROCESS_DIED_ERROR).into() });
        }
        self.pending_app_requests.retain(|_, req| req.proc_epoch != proc_epoch);
    }

    fn handle_timeouts(&mut self, now: Instant) {
        self.tell_files_changed(now);
        let timed_out_starts: Vec<String> = self
            .extensions
            .iter()
            .filter_map(|(ext, entry)| match &entry.phase {
                ExtPhase::Starting { deadline, .. } if *deadline <= now => Some(ext.clone()),
                _ => None,
            })
            .collect();
        for ext in timed_out_starts {
            self.clear_ext_waiters(&ext, baton_i18n::text(START_TIMEOUT_ERROR));
            if let Some(proc) = &self.process {
                let _ = proc.send(&ToHost::Stop { ext });
            }
        }

        let timed_out_calls: Vec<u64> = self
            .pending_calls
            .iter()
            .filter_map(|(&id, pending)| (pending.deadline <= now).then_some(id))
            .collect();
        for id in timed_out_calls {
            if let Some(pending) = self.pending_calls.remove(&id) {
                let _ = pending.reply.send(Err(baton_i18n::text(CALL_TIMEOUT_ERROR).into()));
            }
        }
    }

    fn clear_ext_waiters(&mut self, ext: &str, error: &str) -> bool {
        let removed = self.extensions.remove(ext);
        if let Some(entry) = removed {
            entry.fetches.iter().for_each(|fetch| fetch.task.abort());
            self.questions.retain(|_, question| question.ext != ext);
            if let ExtPhase::Starting { reply, .. } = entry.phase {
                let _ = reply.send(Err(error.to_owned()));
            }
            let call_ids: Vec<u64> = self
                .pending_calls
                .iter()
                .filter_map(|(&id, pending)| (pending.ext == ext).then_some(id))
                .collect();
            for id in call_ids {
                if let Some(pending) = self.pending_calls.remove(&id) {
                    let _ = pending.reply.send(Err(error.to_owned()));
                }
            }
            self.pending_app_requests.retain(|_, req| req.ext != ext);
            true
        } else {
            false
        }
    }

    async fn shutdown(&mut self) {
        let proc = self.process.take();
        let all_exts: Vec<String> = self.extensions.keys().cloned().collect();
        for ext in all_exts {
            self.clear_ext_waiters(&ext, baton_i18n::text(SHUTDOWN_MESSAGE));
        }
        self.pending_app_requests.clear();
        if let Some(proc) = proc {
            proc.kill().await;
        }
        self.events_tx.close();
    }
}

async fn run_manager(
    core: Core,
    shared: Arc<Shared>,
    mut cmd_rx: mpsc::UnboundedReceiver<Cmd>,
    (host_tx, mut host_rx): (mpsc::UnboundedSender<HostMsg>, mpsc::UnboundedReceiver<HostMsg>),
    events_tx: async_channel::Sender<ExtEvent>,
) {
    let secrets = shared.secrets.clone();
    let storage = shared.storage.clone();
    let net = Arc::new(Net::new(core.clone()));
    let mut mgr = Manager {
        http: Arc::new(Http::new(net.clone(), secrets.clone())),
        net,
        secrets,
        questions: HashMap::new(),
        core,
        shared,
        events_tx,
        host_tx,
        storage,
        process: None,
        folder: None,
        next_proc_epoch: 1,
        next_run_id: 1,
        next_call_id: 1,
        next_app_req_id: 1,
        extensions: HashMap::new(),
        pending_calls: HashMap::new(),
        pending_app_requests: HashMap::new(),
        access_running: HashMap::new(),
        setting_changes: HashMap::new(),
    };

    loop {
        let next_due = mgr.next_deadline();
        let sleep = async {
            match next_due {
                Some(deadline) => tokio::time::sleep_until(deadline).await,
                None => std::future::pending::<()>().await,
            }
        };

        tokio::select! {
            cmd = cmd_rx.recv() => {
                let Some(cmd) = cmd else {
                    mgr.shutdown().await;
                    break;
                };
                match cmd {
                    Cmd::Start { ext, loaded, folder, reply } => mgr.handle_start(ext, *loaded, folder, reply),
                    Cmd::Stop { ext } => mgr.handle_stop(&ext),
                    Cmd::SetFolder { folder } => mgr.handle_set_folder(folder),
                    Cmd::Call { ext, call, reply } => mgr.handle_call(ext, call, reply),
                    Cmd::Event { name, data } => mgr.handle_event(&name, data),
                    Cmd::ViewClosed { ext, data } => mgr.handle_view_closed(ext, data),
                    Cmd::SetSetting { change } => mgr.set_setting(change),
                    Cmd::Reply { id, result } => mgr.handle_app_reply(id, result),
                    Cmd::Answer { id, answer } => mgr.handle_answer(id, answer),
                    Cmd::Shutdown { done } => {
                        mgr.shutdown().await;
                        let _ = done.send(());
                        break;
                    }
                    #[cfg(test)]
                    Cmd::KillProcess { done } => {
                        if let Some(proc) = &mgr.process {
                            proc.kill().await;
                        }
                        let _ = done.send(());
                    }
                }
            }
            host = host_rx.recv() => {
                let Some(host) = host else { continue };
                match host {
                    HostMsg::Line { proc_epoch, msg } => mgr.handle_host_line(proc_epoch, msg),
                    HostMsg::Closed { proc_epoch } => mgr.handle_process_closed(proc_epoch),
                    HostMsg::StorageDone { proc_epoch, ext, run_id, host_id, result } => {
                        mgr.handle_storage_done(proc_epoch, ext, run_id, host_id, result);
                    }
                    HostMsg::HttpDone { proc_epoch, ext, run_id, host_id, result } => {
                        if let Some(entry) = mgr.extensions.get_mut(&ext) {
                            entry.fetches.retain(|fetch| fetch.host_id != host_id);
                        }
                        mgr.handle_storage_done(proc_epoch, ext, run_id, host_id, result);
                    }
                    HostMsg::ServerStarted { proc_epoch, ext, run_id, host_id, id, result } => {
                        mgr.handle_server_started(proc_epoch, &ext, run_id, host_id, id, result);
                    }
                    HostMsg::ServerRequest { proc_epoch, ext, run_id, data } => {
                        mgr.handle_server_request(proc_epoch, ext, run_id, data);
                    }
                    HostMsg::DecorateChecked { call_id, decorator, file, folder, readable } => {
                        mgr.handle_decorate_checked(call_id, decorator, file, &folder, readable);
                    }
                    HostMsg::SettingDone { change, result } => mgr.handle_setting_done(change, result),
                    HostMsg::Ask(question) => mgr.handle_question(question),
                    HostMsg::SettingChanged { ext, values } => mgr.tell_settings(&ext, values),
                    HostMsg::ForgetOrigin { ext, origin } => mgr.forget_origin(&ext, &origin),
                    HostMsg::AccessDone { proc_epoch, ext, run_id, host_id, folder, result } => {
                        mgr.handle_access_done(proc_epoch, ext, run_id, host_id, folder, result);
                    }
                }
            }
            () = sleep => {
                mgr.handle_timeouts(Instant::now());
            }
        }
    }
}

fn folder_name(path: &str) -> Folder {
    let name = path.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or(path);
    Folder { name: name.to_owned() }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use baton_core::{Dirs, EventSink, Options};
    use serde_json::json;

    use super::*;

    struct NoopSink;
    impl EventSink for NoopSink {
        fn emit(&self, _event: &str, _payload: Value) {}
    }

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let id = SEQ.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("baton-bridge-ext-{name}-{}-{id}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn dirs(&self) -> Dirs {
            Dirs { config: self.0.join("config"), data: self.0.join("data") }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn test_core(tmp: &TempDir) -> Core {
        baton_core::start(
            tmp.dirs(),
            "0.3.4",
            Arc::new(NoopSink),
            tokio::runtime::Handle::current(),
            Options { migrate_legacy: false, sessions_dir: "native-sessions", managed_agents: false },
        )
        .unwrap()
    }

    fn make_fake_process(epoch: u64) -> (HostProcess, mpsc::UnboundedReceiver<Vec<u8>>) {
        let (writer_tx, writer_rx) = mpsc::unbounded_channel();
        // Dummy child never waited on in unit tests that drive Manager directly.
        let child = {
            #[cfg(windows)]
            let mut cmd = {
                let mut c = Command::new("cmd");
                c.args(["/C", "exit", "0"]);
                c
            };
            #[cfg(not(windows))]
            let mut cmd = Command::new("true");
            cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
            Arc::new(tokio::sync::Mutex::new(cmd.spawn().unwrap()))
        };
        (HostProcess { epoch, writer_tx, child }, writer_rx)
    }

    fn read_sent(rx: &mut mpsc::UnboundedReceiver<Vec<u8>>) -> ToHost {
        let bytes = rx.try_recv().expect("expected outgoing ToHost line");
        serde_json::from_slice(&bytes).unwrap()
    }

    fn loaded(allowed: Value) -> Loaded {
        let allowed = Permissions::read(allowed.as_object().unwrap()).unwrap();
        let settings = Settings { values: Map::new(), _lock: Arc::new(tokio::sync::Mutex::new(())).try_lock_owned().unwrap() };
        Loaded { script: String::new(), allowed, source: "https://list".into(), origins: BTreeMap::new(), settings }
    }

    fn manager(tmp: &TempDir) -> (Manager, async_channel::Receiver<ExtEvent>, mpsc::UnboundedReceiver<HostMsg>) {
        let (events_tx, events_rx) = async_channel::unbounded();
        let (host_tx, host_rx) = mpsc::unbounded_channel();
        let core = test_core(tmp);
        let secrets = Arc::new(Secrets::new(core.data_dir().to_path_buf()));
        let net = Arc::new(Net::new(core.clone()));
        let launcher = HostLauncher::Custom { program: PathBuf::from("unused"), args: vec![] };
        let mgr = Manager {
            shared: Arc::new(Shared::new(&core, launcher)),
            http: Arc::new(Http::new(net.clone(), secrets.clone())),
            net,
            secrets,
            questions: HashMap::new(),
            core,
            events_tx,
            host_tx,
            storage: Arc::new(StorageManager::default()),
            process: None,
            folder: None,
            next_proc_epoch: 2,
            next_run_id: 1,
            next_call_id: 1,
            next_app_req_id: 1,
            extensions: HashMap::new(),
            pending_calls: HashMap::new(),
            pending_app_requests: HashMap::new(),
            access_running: HashMap::new(),
            setting_changes: HashMap::new(),
        };
        (mgr, events_rx, host_rx)
    }

    fn request(id: u64, ext: &str, method: &str, params: Value) -> ToApp {
        ToApp::Request { id, ext: ext.into(), method: method.into(), params }
    }

    fn event(ext: &str, name: &str, data: Value) -> ToHost {
        ToHost::Event { ext: ext.into(), name: name.into(), data }
    }

    async fn access_done(mgr: &mut Manager, host_rx: &mut mpsc::UnboundedReceiver<HostMsg>) {
        let Some(HostMsg::AccessDone { proc_epoch, ext, run_id, host_id, folder, result }) = host_rx.recv().await else {
            panic!("expected AccessDone");
        };
        mgr.handle_access_done(proc_epoch, ext, run_id, host_id, folder, result);
    }

    #[test]
    fn folder_name_extracts_last_component() {
        assert_eq!(folder_name("/Users/a/proj").name, "proj");
        assert_eq!(folder_name("/Users/a/proj/").name, "proj");
        assert_eq!(folder_name(r"C:\work\proj\").name, "proj");
    }

    #[tokio::test]
    async fn read_line_bounded_enforces_max_line() {
        let input = b"hello\r\nworld\n";
        let mut reader = BufReader::new(&input[..]);
        let mut buf = Vec::new();
        assert!(read_line_bounded(&mut reader, &mut buf, 16).await.unwrap());
        assert_eq!(buf, b"hello");
        buf.clear();
        assert!(read_line_bounded(&mut reader, &mut buf, 16).await.unwrap());
        assert_eq!(buf, b"world");
        buf.clear();
        assert!(!read_line_bounded(&mut reader, &mut buf, 16).await.unwrap());

        let too_long = b"0123456789abcdef\n";
        let mut reader = BufReader::new(&too_long[..]);
        buf.clear();
        assert!(read_line_bounded(&mut reader, &mut buf, 8).await.is_err());
    }

    #[tokio::test]
    async fn refuses_unknown_method_ignores_stopped_ext_and_matches_origin() {
        let tmp = TempDir::new("manager");
        let (mut mgr, events_rx, _host_rx) = manager(&tmp);
        let (proc, mut out_rx) = make_fake_process(1);
        mgr.process = Some(proc);

        // Start "demo" on proc epoch 1.
        let (start_tx, start_rx) = oneshot::channel();
        mgr.handle_start("demo".into(), loaded(json!({})), Some("/tmp/p".into()), start_tx);
        assert!(matches!(read_sent(&mut out_rx), ToHost::Start { ext, .. } if ext == "demo"));

        // Messages for an extension that is NOT running are ignored completely.
        mgr.handle_host_line(1, ToApp::Log { ext: "ghost".into(), level: Level::Info, text: "hi".into() });
        mgr.handle_host_line(
            1,
            ToApp::Request { id: 99, ext: "ghost".into(), method: "ui.toast".into(), params: json!({}) },
        );
        assert!(events_rx.try_recv().is_err());
        assert!(out_rx.try_recv().is_err());

        // Mark demo Started.
        mgr.handle_host_line(1, ToApp::Started { ext: "demo".into() });
        start_rx.await.unwrap().unwrap();
        assert_eq!(events_rx.try_recv().unwrap(), ExtEvent::Started { ext: "demo".into() });

        // Unknown / disallowed method is refused immediately and never reaches ExtReceiver.
        mgr.handle_host_line(
            1,
            ToApp::Request { id: 5, ext: "demo".into(), method: "exec.shell".into(), params: json!({}) },
        );
        assert!(events_rx.try_recv().is_err());
        let reply = read_sent(&mut out_rx);
        assert!(matches!(reply, ToHost::Reply { id: 5, result: Err(ref e) } if e.contains("exec.shell")));

        // Allowed method reaches ExtReceiver, and reply is matched by id AND origin.
        mgr.handle_host_line(
            1,
            ToApp::Request { id: 6, ext: "demo".into(), method: "ui.toast".into(), params: json!({ "text": "ok" }) },
        );
        let ExtEvent::Request { id: app_req_id, ext, method, .. } = events_rx.try_recv().unwrap() else {
            panic!("expected ExtEvent::Request");
        };
        assert_eq!((ext.as_str(), method.as_str()), ("demo", "ui.toast"));

        let refresh = "editor.decorations.refresh";
        mgr.handle_host_line(1, request(7, "demo", refresh, json!({ "id": null })));
        assert!(matches!(events_rx.try_recv(), Ok(ExtEvent::Request { method, .. }) if method == refresh));

        // Wrong id is ignored.
        mgr.handle_app_reply(app_req_id + 100, Ok(json!(null)));
        assert!(out_rx.try_recv().is_err());

        // Matching id forwards to host_id 6.
        mgr.handle_app_reply(app_req_id, Ok(json!("done")));
        assert_eq!(read_sent(&mut out_rx), ToHost::Reply { id: 6, result: Ok(json!("done")) });

        // Call reply from a wrong process epoch is ignored; right epoch delivers.
        let (call_tx, mut call_rx) = oneshot::channel();
        mgr.handle_call("demo".into(), Call::Command { command: "c".into(), args: json!(null), values: Default::default(), selections: Default::default(), edit: None }, call_tx);
        let ToHost::Call { id: call_id, .. } = read_sent(&mut out_rx) else { panic!("expected Call") };
        mgr.handle_host_line(999, ToApp::Reply { id: call_id, result: Ok(json!("spoofed")) });
        assert!(call_rx.try_recv().is_err());
        mgr.handle_host_line(1, ToApp::Reply { id: call_id, result: Ok(json!("real")) });
        assert_eq!(call_rx.await.unwrap(), Ok(json!("real")));

        mgr.shutdown().await;
    }

    #[tokio::test]
    async fn start_refuses_missing_disabled_and_bad_manifest_without_spawning() {
        let tmp = TempDir::new("refuse");
        let core = test_core(&tmp);
        let (ext, _rx) = ExtBackend::start_manager_with_host(
            core.clone(),
            &tokio::runtime::Handle::current(),
            PathBuf::from("/nonexistent-helper-must-not-spawn"),
            vec![],
        );

        // 1. Not installed.
        let err = ext.start("missing".into(), "main.js".into(), None).await.unwrap_err();
        assert!(err.contains("Couldn't find"), "err: {err}");

        // 2. Installed but disabled.
        let ext_dir = tmp.dirs().data.join("extensions/demo");
        std::fs::create_dir_all(&ext_dir).unwrap();
        std::fs::write(
            ext_dir.join("extension.json"),
            json!({
                "id": "demo",
                "name": "Demo",
                "version": "1.0.0",
                "contributes": { "code": { "api": 1, "main": "main.js" } }
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(ext_dir.join("main.js"), "console.log('hi');").unwrap();
        extensions::ext_set_enabled(&core, "demo".into(), false).await.unwrap();

        let err = ext.start("demo".into(), "main.js".into(), None).await.unwrap_err();
        assert!(err.contains("disabled"), "err: {err}");

        // 3. Enabled but unsupported api version in manifest -> refused by Contributions::read.
        extensions::ext_set_enabled(&core, "demo".into(), true).await.unwrap();
        std::fs::write(
            ext_dir.join("extension.json"),
            json!({
                "id": "demo",
                "name": "Demo",
                "version": "1.0.0",
                "contributes": { "code": { "api": 99, "main": "main.js" } }
            })
            .to_string(),
        )
        .unwrap();
        let err = ext.start("demo".into(), "main.js".into(), None).await.unwrap_err();
        assert!(err.contains("newer version of Baton"), "err: {err}");

        // Exercise kill_host_for_test cleanly when no host is spawned.
        ext.kill_host_for_test().await;
        ext.shutdown().await;
    }

    #[tokio::test(start_paused = true)]
    async fn start_and_call_timeouts_fire_cleanly() {
        let tmp = TempDir::new("timeouts");
        let (mut mgr, _events_rx, _host_rx) = manager(&tmp);
        let (proc, mut out_rx) = make_fake_process(1);
        mgr.process = Some(proc);

        // Start timeout (10 s) sends Stop and fails start.
        let (start_tx, start_rx) = oneshot::channel();
        mgr.handle_start("slow".into(), loaded(json!({})), None, start_tx);
        let _ = read_sent(&mut out_rx);
        tokio::time::advance(START_TIMEOUT + Duration::from_millis(1)).await;
        mgr.handle_timeouts(Instant::now());
        assert_eq!(start_rx.await.unwrap(), Err(START_TIMEOUT_ERROR.into()));
        assert!(matches!(read_sent(&mut out_rx), ToHost::Stop { ext } if ext == "slow"));

        // Call timeout (30 s) fails with CALL_TIMEOUT_ERROR.
        let (start_tx, start_rx) = oneshot::channel();
        mgr.handle_start("ok".into(), loaded(json!({})), None, start_tx);
        let _ = read_sent(&mut out_rx);
        mgr.handle_host_line(1, ToApp::Started { ext: "ok".into() });
        start_rx.await.unwrap().unwrap();

        let (call_tx, call_rx) = oneshot::channel();
        mgr.handle_call("ok".into(), Call::Command { command: "hang".into(), args: json!(null), values: Default::default(), selections: Default::default(), edit: None }, call_tx);
        let _ = read_sent(&mut out_rx);
        let (view_tx, view_rx) = oneshot::channel();
        mgr.handle_call("ok".into(), Call::View { view: "v".into(), key: String::new(), params: json!(null) }, view_tx);
        let _ = read_sent(&mut out_rx);
        tokio::time::advance(CALL_TIMEOUT + Duration::from_millis(1)).await;
        mgr.handle_timeouts(Instant::now());
        assert_eq!(view_rx.await.unwrap(), Err(CALL_TIMEOUT_ERROR.into()));
        // A command may be waiting for the user's answer to a dialog.
        assert_eq!(mgr.pending_calls.len(), 1);
        tokio::time::advance(COMMAND_TIMEOUT).await;
        mgr.handle_timeouts(Instant::now());
        assert_eq!(call_rx.await.unwrap(), Err(CALL_TIMEOUT_ERROR.into()));

        mgr.shutdown().await;
    }

    #[tokio::test]
    async fn requests_need_their_permission_and_answers_stay_in_their_folder() {
        let tmp = TempDir::new("access");
        let (one, two) = (tmp.0.join("one"), tmp.0.join("two"));
        for dir in [&one, &two] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join("a.txt"), "x").unwrap();
        }
        let path = |dir: &PathBuf| Some(dir.to_string_lossy().into_owned());
        let (mut mgr, events_rx, mut host_rx) = manager(&tmp);
        let (proc, mut out_rx) = make_fake_process(1);
        mgr.process = Some(proc);

        let (tx, _start) = oneshot::channel();
        mgr.handle_start("none".into(), loaded(json!({})), path(&one), tx);
        let (tx, _start) = oneshot::channel();
        let some = json!({ "files.read": ["*.txt"], "editor.active": true });
        mgr.handle_start("some".into(), loaded(some), path(&one), tx);
        read_sent(&mut out_rx);
        read_sent(&mut out_rx);

        let refused = |sent: ToHost, permission: &str| {
            let text = format!("The {permission} permission is required. Add it to extension.json, and the user has to allow it.");
            assert!(matches!(&sent, ToHost::Reply { result: Err(e), .. } if *e == text), "{sent:?}");
        };
        let methods = [
            ("files.read", "files.read"), ("files.list", "files.read"), ("files.search", "files.read"), ("files.stat", "files.read"),
            ("files.write", "files.write"), ("files.rename", "files.write"), ("files.trash", "files.write"),
            ("git.status", "git.read"), ("git.log", "git.read"), ("git.commitFiles", "git.read"), ("git.diff", "git.read"),
            ("history.list", "history.read"), ("editor.active", "editor.active"),
        ];
        for (method, permission) in methods {
            mgr.handle_host_line(1, request(1, "none", method, json!({ "path": "a.txt" })));
            refused(read_sent(&mut out_rx), permission);
        }
        mgr.handle_host_line(1, request(1, "some", "files.write", json!({ "path": "a.txt", "text": "" })));
        refused(read_sent(&mut out_rx), "files.write");
        assert!(events_rx.try_recv().is_err() && mgr.access_running.is_empty());

        mgr.handle_host_line(1, request(2, "some", "editor.active", json!({})));
        assert!(matches!(events_rx.try_recv(), Ok(ExtEvent::Request { method, .. }) if method == "editor.active"));

        // At most eight run at once, and each is answered.
        let read = |id| request(id, "some", "files.read", json!({ "path": "a.txt" }));
        for id in 10..19 {
            mgr.handle_host_line(1, read(id));
        }
        assert_eq!(read_sent(&mut out_rx), ToHost::Reply { id: 18, result: Err(BUSY_ERROR.into()) });
        for _ in 0..8 {
            access_done(&mut mgr, &mut host_rx).await;
            assert!(matches!(read_sent(&mut out_rx), ToHost::Reply { result: Ok(text), .. } if text == "x"));
        }
        assert!(mgr.access_running.is_empty());

        // An answer about the folder before isn't told.
        mgr.handle_host_line(1, read(20));
        mgr.handle_set_folder(path(&two));
        read_sent(&mut out_rx);
        read_sent(&mut out_rx);
        access_done(&mut mgr, &mut host_rx).await;
        assert_eq!(read_sent(&mut out_rx), ToHost::Reply { id: 20, result: Err(FOLDER_CHANGED_ERROR.into()) });

        // Nor is one of an earlier run.
        mgr.handle_host_line(1, read(21));
        mgr.handle_stop("some");
        read_sent(&mut out_rx);
        access_done(&mut mgr, &mut host_rx).await;
        assert!(out_rx.try_recv().is_err() && mgr.access_running.is_empty());

        // One that is too long for a line is an error instead.
        mgr.answer(22, Ok("\u{1}".repeat(MAX_LINE / 4).into()));
        assert!(matches!(read_sent(&mut out_rx), ToHost::Reply { id: 22, result: Err(_) }));
        mgr.shutdown().await;
    }

    fn decorate(mgr: &mut Manager, ext: &str, path: &str, text: String) -> oneshot::Receiver<Result<Value, String>> {
        let file = DecoratedFile { path: path.into(), language: None, text, tab_size: 4, insert_spaces: true };
        let (tx, rx) = oneshot::channel();
        mgr.handle_call(ext.into(), Call::Decorate { decorator: "d".into(), file }, tx);
        rx
    }

    async fn decorate_checked(mgr: &mut Manager, host_rx: &mut mpsc::UnboundedReceiver<HostMsg>) {
        let Some(HostMsg::DecorateChecked { call_id, decorator, file, folder, readable }) = host_rx.recv().await else {
            panic!("expected DecorateChecked");
        };
        mgr.handle_decorate_checked(call_id, decorator, file, &folder, readable);
    }

    #[tokio::test]
    async fn only_files_an_extension_may_read_are_given_to_its_decorators() {
        let tmp = TempDir::new("decorate");
        let folder = tmp.0.join("one");
        std::fs::create_dir_all(&folder).unwrap();
        for path in [folder.join("a.txt"), folder.join("a.rs"), folder.join(".env"), tmp.0.join("x.txt")] {
            std::fs::write(path, "saved").unwrap();
        }
        let folder = folder.to_string_lossy().into_owned();
        let (mut mgr, events_rx, mut host_rx) = manager(&tmp);
        let (proc, mut out_rx) = make_fake_process(1);
        mgr.process = Some(proc);
        for (ext, allowed) in [
            ("some", json!({ "files.read": ["*.txt", "**/*.txt", ".env"], "editor.active": true })),
            ("no-editor", json!({ "files.read": ["**"] })),
            ("no-files", json!({ "editor.active": true })),
        ] {
            mgr.handle_start(ext.into(), loaded(allowed), Some(folder.clone()), oneshot::channel().0);
            read_sent(&mut out_rx);
            if ext == "some" {
                let error = decorate(&mut mgr, ext, "a.txt", String::new()).await.unwrap();
                assert_eq!(error, Err(NOT_RUNNING_ERROR.into()));
            }
            mgr.handle_host_line(1, ToApp::Started { ext: ext.into() });
            events_rx.try_recv().unwrap();
        }

        // It gets the text of the editor, of any length up to the limit, and its answer comes back.
        let text = "x".repeat(MAX_TEXT);
        let answer = decorate(&mut mgr, "some", "a.txt", text.clone());
        assert!(out_rx.try_recv().is_err());
        decorate_checked(&mut mgr, &mut host_rx).await;
        let ToHost::Call { id, ext, call: Call::Decorate { decorator, file } } = read_sent(&mut out_rx) else { panic!() };
        assert_eq!((ext.as_str(), decorator.as_str(), file.path.as_str()), ("some", "d", "a.txt"));
        assert!(file.text == text);
        mgr.handle_host_line(1, ToApp::Reply { id, result: Ok(json!([])) });
        assert_eq!(answer.await.unwrap(), Ok(json!([])));

        // Refused without looking for the file.
        for (ext, permission) in [("no-editor", "editor.active"), ("no-files", "files.read")] {
            let error = decorate(&mut mgr, ext, "a.txt", String::new()).await.unwrap().unwrap_err();
            assert!(error.starts_with(&format!("The {permission} permission is required.")), "{error}");
        }
        let error = decorate(&mut mgr, "some", "a.txt", text + "x").await.unwrap().unwrap_err();
        assert!(error.contains("larger than 1 MB"), "{error}");
        assert!(host_rx.try_recv().is_err());

        for path in ["a.rs", ".env", "../x.txt", "missing.txt"] {
            let answer = decorate(&mut mgr, "some", path, String::new());
            decorate_checked(&mut mgr, &mut host_rx).await;
            assert_eq!(answer.await.unwrap(), Err(format!("Couldn't show this file to the extension: {path}")));
        }

        mgr.handle_set_folder(None);
        for _ in 0..3 {
            read_sent(&mut out_rx);
        }
        assert_eq!(decorate(&mut mgr, "some", "a.txt", String::new()).await.unwrap(), Err(ext_access::NO_FOLDER.into()));
        assert!(out_rx.try_recv().is_err() && host_rx.try_recv().is_err() && mgr.pending_calls.is_empty());
        mgr.shutdown().await;
    }

    /// Whatever happens during the check, the window gets one answer and the helper nothing.
    #[tokio::test]
    async fn a_file_isnt_given_to_a_decorator_when_things_changed_during_the_check() {
        let tmp = TempDir::new("decorate-end");
        std::fs::write(tmp.0.join("a.txt"), "x").unwrap();
        let folder = tmp.0.to_string_lossy().into_owned();
        let (mut mgr, _events_rx, mut host_rx) = manager(&tmp);
        for (change, expected) in [
            ("stop", STOPPED_ERROR), ("restart", STOPPED_ERROR), ("stopped", "x"), ("died", PROCESS_DIED_ERROR),
            ("folder", FOLDER_CHANGED_ERROR), ("too long", CALL_TIMEOUT_ERROR),
        ] {
            let (process, mut sent) = make_fake_process(2);
            mgr.process = Some(process);
            mgr.folder = None;
            let start = |mgr: &mut Manager| {
                let allowed = json!({ "files.read": ["**"], "editor.active": true });
                mgr.handle_start("demo".into(), loaded(allowed), Some(folder.clone()), oneshot::channel().0);
                mgr.handle_host_line(2, ToApp::Started { ext: "demo".into() });
            };
            start(&mut mgr);
            let answer = decorate(&mut mgr, "demo", "a.txt", String::new());
            match change {
                "stop" => mgr.handle_stop("demo"),
                "restart" => start(&mut mgr),
                "stopped" => mgr.handle_host_line(2, ToApp::Stopped { ext: "demo".into(), error: "x".into() }),
                "died" => mgr.handle_process_closed(2),
                "folder" => mgr.handle_set_folder(Some("/other".into())),
                _ => mgr.handle_timeouts(Instant::now() + CALL_TIMEOUT),
            }
            decorate_checked(&mut mgr, &mut host_rx).await;
            assert_eq!(answer.await.unwrap(), Err(expected.into()), "{change}");
            assert!(mgr.pending_calls.is_empty(), "{change}");
            while let Ok(bytes) = sent.try_recv() {
                let message = serde_json::from_slice(&bytes).unwrap();
                assert!(!matches!(message, ToHost::Call { .. }), "{change}");
            }
        }
        mgr.shutdown().await;
    }

    #[tokio::test(start_paused = true)]
    async fn events_go_to_those_with_the_permission_and_not_too_often() {
        let tmp = TempDir::new("events");
        let (mut mgr, _events_rx, _host_rx) = manager(&tmp);
        let (proc, mut out_rx) = make_fake_process(1);
        mgr.process = Some(proc);
        for (ext, allowed) in [
            ("files", json!({ "files.read": ["**"] })),
            ("editor", json!({ "editor.active": true })),
            ("none", json!({ "files.write": ["**"], "git.read": true })),
        ] {
            let (tx, _start) = oneshot::channel();
            mgr.handle_start(ext.into(), loaded(allowed), None, tx);
            read_sent(&mut out_rx);
        }

        // While they start it waits.
        mgr.handle_event("files.changed", json!("ignored"));
        mgr.handle_event("editor.changed", json!(1));
        mgr.handle_event("editor.changed", json!(2));
        mgr.handle_event("other", json!(1));
        mgr.handle_timeouts(Instant::now());
        assert!(out_rx.try_recv().is_err());
        for ext in ["files", "editor", "none"] {
            mgr.handle_host_line(1, ToApp::Started { ext: ext.into() });
        }
        assert_eq!(read_sent(&mut out_rx), event("editor", "editor.changed", json!(2)));
        assert!(mgr.next_deadline().unwrap() <= Instant::now());
        mgr.handle_timeouts(Instant::now());
        assert_eq!(read_sent(&mut out_rx), event("files", "files.changed", Value::Null));

        // More within half a second become one at its end.
        for _ in 0..3 {
            tokio::time::advance(Duration::from_millis(100)).await;
            mgr.handle_event("files.changed", Value::Null);
        }
        assert!(out_rx.try_recv().is_err());
        assert_eq!(mgr.next_deadline(), Some(Instant::now() + Duration::from_millis(200)));
        tokio::time::advance(Duration::from_millis(200)).await;
        mgr.handle_timeouts(Instant::now());
        assert_eq!(read_sent(&mut out_rx), event("files", "files.changed", Value::Null));
        assert!(out_rx.try_recv().is_err() && mgr.next_deadline().is_none());

        // After a pause it is told at once.
        tokio::time::advance(Duration::from_secs(1)).await;
        mgr.handle_event("files.changed", Value::Null);
        assert_eq!(read_sent(&mut out_rx), event("files", "files.changed", Value::Null));
        mgr.handle_event("editor.changed", Value::Null);
        assert_eq!(read_sent(&mut out_rx), event("editor", "editor.changed", Value::Null));
        assert!(out_rx.try_recv().is_err());
        mgr.shutdown().await;
    }

    #[tokio::test]
    async fn only_what_is_requested_and_granted_is_allowed_at_the_start() {
        let tmp = TempDir::new("granted");
        let core = test_core(&tmp);
        let dir = tmp.dirs().data.join("extensions/demo");
        std::fs::create_dir_all(&dir).unwrap();
        let permissions = json!({ "files.read": ["a", "b"], "git.read": true });
        let code = json!({ "api": 1, "main": "main.js", "permissions": permissions });
        let manifest = json!({ "id": "demo", "name": "Demo", "version": "1.0.0", "contributes": { "code": code } });
        std::fs::write(dir.join("extension.json"), manifest.to_string()).unwrap();
        std::fs::write(dir.join("main.js"), "1").unwrap();
        extensions::ext_set_enabled(&core, "demo".into(), true).await.unwrap();
        let storage = StorageManager::default();
        assert!(load_verified_script(&core, &storage, "demo", "main.js").await.unwrap().allowed.is_empty());

        let granted = json!({ "files.read": ["b", "**"], "history.read": true });
        extensions::ext_set_granted(&core, "demo".into(), granted.as_object().unwrap().clone()).await.unwrap();
        let Loaded { script, allowed, .. } = load_verified_script(&core, &storage, "demo", "main.js").await.unwrap();
        assert_eq!((script.as_str(), Value::Object(allowed.to_map())), ("1", json!({ "files.read": ["b"] })));
    }

    fn install_with_settings(tmp: &TempDir, ext: &str) -> PathBuf {
        let dir = tmp.dirs().data.join("extensions").join(ext);
        std::fs::create_dir_all(&dir).unwrap();
        let settings = json!([
            { "id": "on", "title": "On", "type": "boolean", "default": true },
            { "id": "size", "title": "Size", "type": "number", "default": 4, "max": 8 },
            { "id": "color", "title": "Color", "type": "color", "default": "#FF0000" },
        ]);
        let contributes = json!({ "code": { "api": 1, "main": "main.js" }, "settings": settings });
        let manifest = json!({ "id": ext, "name": ext, "version": "1.0.0", "contributes": contributes });
        std::fs::write(dir.join("extension.json"), manifest.to_string()).unwrap();
        std::fs::write(dir.join("main.js"), "1").unwrap();
        tmp.dirs().data.join("extension-storage").join(ext).join("settings.json")
    }

    #[tokio::test]
    async fn settings_are_kept_and_checked_whether_the_extension_runs_or_not() {
        let tmp = TempDir::new("settings");
        let file = install_with_settings(&tmp, "demo");
        let core = test_core(&tmp);
        extensions::ext_set_enabled(&core, "demo".into(), false).await.unwrap();
        // The script isn't needed.
        std::fs::remove_file(tmp.dirs().data.join("extensions/demo/main.js")).unwrap();
        let backend = || {
            let program = PathBuf::from("/nonexistent-helper-must-not-spawn");
            ExtBackend::start_manager_with_host(core.clone(), &tokio::runtime::Handle::current(), program, vec![])
        };
        let (ext, events) = backend();
        let values = |on: bool, size: Value, color: &str| json!({ "on": on, "size": size, "color": color }).as_object().unwrap().clone();
        let set = |id: &str, value: Option<Value>| ext.set_setting("demo".into(), id.into(), value);
        assert_eq!(ext.settings("demo".into()).await, Ok(values(true, json!(4), "#FF0000")));

        // Refused, or already so: nothing is written.
        for (id, value) in [("on", json!("no")), ("on", Value::Null), ("size", json!(9)), ("color", json!("red")), ("other", json!(1)), ("__proto__", json!(1))] {
            assert!(set(id, Some(value)).await.is_err(), "{id}");
        }
        assert!(ext.set_setting("missing".into(), "on".into(), None).await.is_err());
        for (id, value) in [("on", None), ("on", Some(json!(true))), ("size", Some(json!(4.0))), ("color", Some(json!("#ff0000")))] {
            assert_eq!(set(id, value).await, Ok(()), "{id}");
        }
        assert!(events.rx.is_empty() && !file.exists());

        // At once, without losing one, and of the same setting the last one counts.
        let (a, b, c) = (set("on", Some(json!(false))), set("size", Some(json!(5))), set("size", Some(json!(2.5))));
        assert_eq!((a.await, b.await, c.await), (Ok(()), Ok(()), Ok(())));
        for (on, size) in [(false, json!(4)), (false, json!(5)), (false, json!(2.5))] {
            assert_eq!(events.rx.try_recv(), Ok(ExtEvent::Settings { ext: "demo".into(), values: values(on, size, "#FF0000") }));
        }
        let kept = || serde_json::from_slice::<Value>(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(kept(), json!({ "on": false, "size": 2.5 }));
        assert_eq!(set("size", Some(json!(2.5))).await, Ok(()));
        assert!(events.rx.is_empty());
        ext.shutdown().await;
        assert!(set("on", None).await.is_err());

        // Another manager finds them; the default isn't kept.
        let (ext, events) = backend();
        assert_eq!(ext.settings("demo".into()).await, Ok(values(false, json!(2.5), "#FF0000")));
        ext.set_setting("demo".into(), "size".into(), None).await.unwrap();
        ext.set_setting("demo".into(), "on".into(), Some(json!(true))).await.unwrap();
        assert_eq!((events.rx.len(), kept()), (2, json!({})));

        // What doesn't fit any more is the default, and a broken file is set aside.
        std::fs::write(&file, json!({ "size": 9, "gone": 1 }).to_string()).unwrap();
        assert_eq!(ext.settings("demo".into()).await, Ok(values(true, json!(4), "#FF0000")));
        std::fs::write(&file, "{broken").unwrap();
        assert_eq!(ext.settings("demo".into()).await, Ok(values(true, json!(4), "#FF0000")));
        assert_eq!(std::fs::read_to_string(file.with_file_name("settings.json.broken")).unwrap(), "{broken");
        ext.set_setting("demo".into(), "size".into(), Some(json!(5))).await.unwrap();
        assert_eq!(kept(), json!({ "size": 5 }));

        let theme = tmp.dirs().data.join("extensions/theme");
        std::fs::create_dir_all(&theme).unwrap();
        std::fs::write(theme.join("extension.json"), json!({ "id": "theme", "name": "T", "version": "1.0.0" }).to_string()).unwrap();
        assert_eq!(ext.settings("theme".into()).await, Ok(Map::new()));
        assert!(ext.settings("missing".into()).await.is_err());
        ext.shutdown().await;
    }

    async fn setting_done(mgr: &mut Manager, host_rx: &mut mpsc::UnboundedReceiver<HostMsg>) {
        let Some(HostMsg::SettingDone { change, result }) = host_rx.recv().await else { panic!("expected SettingDone") };
        mgr.handle_setting_done(change, result);
    }

    #[tokio::test]
    async fn a_changed_setting_is_told_to_its_extension_then_the_window_then_who_changed_it() {
        let tmp = TempDir::new("settings-told");
        install_with_settings(&tmp, "demo");
        let (mut mgr, events_rx, mut host_rx) = manager(&tmp);
        let (process, mut sent) = make_fake_process(2);
        mgr.process = Some(process);
        mgr.handle_start("other".into(), loaded(json!({ "editor.active": true, "files.read": ["**"] })), None, oneshot::channel().0);
        read_sent(&mut sent);
        let values = |on: bool, size: i64| json!({ "on": on, "size": size, "color": "#FF0000" });
        let by_window = |id: &str, value: Value| {
            let (tx, rx) = oneshot::channel();
            (SettingChange { ext: "demo".into(), id: id.into(), value: Some(value), by: ChangedBy::Window(tx) }, rx)
        };

        // Changed after the start has read the values and before the manager has it: the change comes after the start.
        let (core, storage) = (mgr.core.clone(), mgr.storage.clone());
        let start = load_verified_script(&core, &storage, "demo", "main.js").await.unwrap();
        let (change, mut answer) = by_window("size", json!(5));
        mgr.set_setting(change);
        assert!(tokio::time::timeout(Duration::from_millis(100), host_rx.recv()).await.is_err());
        mgr.handle_start("demo".into(), start, None, oneshot::channel().0);
        let ToHost::Start { settings, .. } = read_sent(&mut sent) else { panic!("expected a start") };
        assert_eq!(Value::Object(settings), values(true, 4));
        let Some(HostMsg::SettingDone { change, result }) = host_rx.recv().await else { panic!("expected SettingDone") };
        assert!(sent.try_recv().is_err() && events_rx.is_empty() && answer.try_recv().is_err());
        mgr.handle_setting_done(change, result);
        assert_eq!(read_sent(&mut sent), event("demo", SETTINGS_CHANGED, values(true, 5)));
        let told = |on, size| ExtEvent::Settings { ext: "demo".into(), values: values(on, size).as_object().unwrap().clone() };
        assert_eq!(events_rx.try_recv(), Ok(told(true, 5)));
        assert_eq!(answer.await.unwrap(), Ok(()));

        // By the script, before it has run to its end too: the new value is there when the answer comes, and only one answer does.
        mgr.handle_host_line(2, request(7, "demo", SETTINGS_SET, json!({ "id": "on", "value": false })));
        setting_done(&mut mgr, &mut host_rx).await;
        assert_eq!(read_sent(&mut sent), event("demo", SETTINGS_CHANGED, values(false, 5)));
        assert_eq!(read_sent(&mut sent), ToHost::Reply { id: 7, result: Ok(Value::Null) });
        assert_eq!(events_rx.try_recv(), Ok(told(false, 5)));
        mgr.handle_host_line(2, ToApp::Started { ext: "demo".into() });
        events_rx.try_recv().unwrap();

        // The same again, and what is refused: only the answer.
        for (params, ok) in [
            (json!({ "id": "on", "value": false }), true), (json!({ "id": "size", "value": 9 }), false),
            (json!({ "id": "other", "value": 1 }), false), (json!({ "id": 1, "value": 1 }), false),
        ] {
            mgr.handle_host_line(2, request(8, "demo", SETTINGS_SET, params.clone()));
            if params["id"].is_string() {
                setting_done(&mut mgr, &mut host_rx).await;
            }
            let ToHost::Reply { id: 8, result } = read_sent(&mut sent) else { panic!("expected an answer") };
            assert_eq!(result.is_ok(), ok, "{params}");
        }
        assert!(sent.try_recv().is_err() && events_rx.is_empty() && mgr.setting_changes.is_empty());

        // Null is the default. The next start has what is kept, and no answer comes to a run that is over.
        mgr.handle_host_line(2, request(9, "demo", SETTINGS_SET, json!({ "id": "on", "value": null })));
        mgr.handle_stop("demo");
        assert_eq!(read_sent(&mut sent), ToHost::Stop { ext: "demo".into() });
        setting_done(&mut mgr, &mut host_rx).await;
        assert_eq!(events_rx.try_recv(), Ok(told(true, 5)));
        assert!(sent.try_recv().is_err());
        assert_eq!(Value::Object(load_verified_script(&core, &storage, "demo", "main.js").await.unwrap().settings.values), values(true, 5));

        // Not something the window can send to all.
        mgr.handle_event(SETTINGS_CHANGED, json!({}));
        assert!(sent.try_recv().is_err());
        mgr.shutdown().await;
    }

    #[tokio::test]
    async fn connections_need_a_permission_and_end_with_the_extension() {
        let tmp = TempDir::new("connections");
        let (mut mgr, events_rx, mut host_rx) = manager(&tmp);
        let (process, mut sent) = make_fake_process(2);
        mgr.process = Some(process);
        for (ext, allowed) in [("none", json!({})), ("some", json!({ "http": ["ask"], "secrets": true }))] {
            mgr.handle_start(ext.into(), loaded(allowed), None, oneshot::channel().0);
            read_sent(&mut sent);
            mgr.handle_host_line(2, ToApp::Started { ext: ext.into() });
            events_rx.try_recv().unwrap();
        }
        for (ext, method) in [("none", "http.fetch"), ("none", "secrets.has"), ("some", "secrets.get"), ("some", "socket.connect"), ("some", "socket.close"), ("some", "ipc.connect")] {
            mgr.handle_host_line(2, request(1, ext, method, json!({ "id": 1, "name": "a" })));
            assert!(matches!(read_sent(&mut sent), ToHost::Reply { result: Err(error), .. } if error.contains("permission")), "{method}");
        }

        // Sockets and apps have a permission each to connect, and share the rest. (No app is looked for: this one isn't known.)
        for (ext, allowed) in [("sockets", json!({ "socket": ["a.b:1"] })), ("apps", json!({ "ipc": ["discord"] }))] {
            mgr.handle_start(ext.into(), loaded(allowed), None, oneshot::channel().0);
            read_sent(&mut sent);
            mgr.handle_host_line(2, ToApp::Started { ext: ext.into() });
            events_rx.try_recv().unwrap();
            for method in ["socket.connect", "socket.startTls", "ipc.connect", "socket.read", "socket.write", "socket.end", "socket.close"] {
                mgr.handle_host_line(2, request(1, ext, method, json!({ "id": 1, "app": "docker" })));
                if let Ok(HostMsg::StorageDone { proc_epoch, ext, run_id, host_id, result }) = host_rx.try_recv() {
                    mgr.handle_storage_done(proc_epoch, ext, run_id, host_id, result);
                }
                let ToHost::Reply { result, .. } = read_sent(&mut sent) else { panic!("{ext} {method}") };
                let refused = result.is_err_and(|error| error.contains("permission is required"));
                let expected = match method {
                    "socket.connect" | "socket.startTls" => ext == "apps",
                    "ipc.connect" => ext == "sockets",
                    _ => false,
                };
                assert_eq!(refused, expected, "{ext} {method}");
            }
            mgr.handle_host_line(2, request(1, ext, "socket.pickPem", json!({})));
            if ext == "apps" {
                let ToHost::Reply { result, .. } = read_sent(&mut sent) else { panic!("{ext} socket.pickPem") };
                assert!(result.is_err_and(|error| error.contains("permission is required")));
            } else {
                let Some(HostMsg::Ask(question)) = host_rx.recv().await else { panic!("expected PemFile question") };
                assert_eq!(question.ask, Ask::PemFile);
                let _ = question.reply.send(Answer::Deny);
                let Some(HostMsg::StorageDone { proc_epoch, ext, run_id, host_id, result }) = host_rx.recv().await else {
                    panic!("expected StorageDone")
                };
                mgr.handle_storage_done(proc_epoch, ext, run_id, host_id, result);
                assert_eq!(read_sent(&mut sent), ToHost::Reply { id: 1, result: Ok(Value::Null) });
            }
        }

        // A question reaches the window, and its answer whoever asked.
        let run_id = mgr.extensions["some"].run_id;
        let asker = Asker { ext: "some".into(), run_id, host_tx: mgr.host_tx.clone() };
        let ask = Ask::Origin { origin: "https://a.b".into(), private: false };
        for (stop, expected) in [(false, "Always"), (true, "Deny")] {
            let (asker, ask) = (asker.clone(), ask.clone());
            let asked = tokio::spawn(async move { asker.ask(ask).await });
            let Some(HostMsg::Ask(question)) = host_rx.recv().await else { panic!("expected a question") };
            mgr.handle_question(question);
            let Ok(ExtEvent::Ask { id, ext, ask: Ask::Origin { .. } }) = events_rx.try_recv() else { panic!("expected an event") };
            assert_eq!(ext, "some");
            if stop {
                mgr.handle_stop("some");
            } else {
                mgr.handle_answer(id, Answer::Always);
            }
            assert_eq!(format!("{:?}", asked.await.unwrap()), expected);
        }
        assert!(mgr.questions.is_empty());
    }

    /// However the run ends, the server sees the end of its connection.
    #[tokio::test]
    async fn sockets_end_with_the_run() {
        use tokio::io::AsyncReadExt;
        let tmp = TempDir::new("sockets");
        let (mut mgr, _events_rx, mut host_rx) = manager(&tmp);
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = server.local_addr().unwrap().port();
        for end in ["stop", "restart", "stopped", "died", "shutdown"] {
            let (process, mut sent) = make_fake_process(2);
            mgr.process = Some(process);
            let allowed = json!({ "socket": ["127.0.0.1:*"] });
            mgr.handle_start("demo".into(), loaded(allowed.clone()), None, oneshot::channel().0);
            read_sent(&mut sent);
            mgr.handle_host_line(2, request(1, "demo", "socket.connect", json!({ "id": 1, "host": "127.0.0.1", "port": port })));
            let Some(HostMsg::StorageDone { proc_epoch, ext, run_id, host_id, result }) = host_rx.recv().await else { panic!("{end}") };
            mgr.handle_storage_done(proc_epoch, ext, run_id, host_id, result);
            assert!(matches!(read_sent(&mut sent), ToHost::Reply { id: 1, result: Ok(Value::Null) }), "{end}");
            mgr.handle_host_line(2, request(2, "demo", "socket.read", json!({ "id": 1 })));
            let mut peer = server.accept().await.unwrap().0;
            match end {
                "stop" => mgr.handle_stop("demo"),
                "restart" => mgr.handle_start("demo".into(), loaded(allowed), None, oneshot::channel().0),
                "stopped" => mgr.handle_host_line(2, ToApp::Stopped { ext: "demo".into(), error: "x".into() }),
                "died" => mgr.handle_process_closed(2),
                _ => mgr.shutdown().await,
            }
            let ended = tokio::time::timeout(Duration::from_secs(5), peer.read(&mut [0; 8])).await;
            assert_eq!(ended.expect(end).unwrap(), 0, "{end}");
            // The read's error, which is of a run that is over.
            let Some(HostMsg::StorageDone { run_id: of, result: Err(_), .. }) = host_rx.recv().await else { panic!("{end}") };
            assert_eq!(of, run_id);
        }
    }

    /// Takes in what comes of the servers until the helper is sent something.
    async fn sent_next(mgr: &mut Manager, host_rx: &mut mpsc::UnboundedReceiver<HostMsg>, sent: &mut mpsc::UnboundedReceiver<Vec<u8>>) -> ToHost {
        loop {
            if let Ok(bytes) = sent.try_recv() {
                return serde_json::from_slice(&bytes).unwrap();
            }
            server_msg(mgr, host_rx).await;
        }
    }

    async fn server_msg(mgr: &mut Manager, host_rx: &mut mpsc::UnboundedReceiver<HostMsg>) {
        match tokio::time::timeout(Duration::from_secs(10), host_rx.recv()).await.expect("nothing came") {
            Some(HostMsg::ServerStarted { proc_epoch, ext, run_id, host_id, id, result }) => {
                mgr.handle_server_started(proc_epoch, &ext, run_id, host_id, id, result);
            }
            Some(HostMsg::ServerRequest { proc_epoch, ext, run_id, data }) => mgr.handle_server_request(proc_epoch, ext, run_id, data),
            _ => panic!("expected something of a server"),
        }
    }

    fn port_of(sent: ToHost) -> u16 {
        let ToHost::Reply { result: Ok(result), .. } = sent else { panic!("{sent:?}") };
        result["port"].as_u64().unwrap() as u16
    }

    async fn send_get(port: u16) -> tokio::net::TcpStream {
        let mut client = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let head = format!("GET /a HTTP/1.1\r\nHost: localhost:{port}\r\nConnection: close\r\n\r\n");
        client.write_all(head.as_bytes()).await.unwrap();
        client
    }

    async fn read_all(mut client: tokio::net::TcpStream) -> String {
        use tokio::io::AsyncReadExt;
        let mut text = String::new();
        let read = tokio::time::timeout(Duration::from_secs(10), client.read_to_string(&mut text)).await.expect("still open");
        read.map(|_| text).unwrap_or_default()
    }

    #[tokio::test]
    async fn web_servers_need_a_permission_and_tell_the_window_their_ports() {
        let tmp = TempDir::new("servers");
        let (mut mgr, events_rx, mut host_rx) = manager(&tmp);
        let (process, mut sent) = make_fake_process(2);
        mgr.process = Some(process);
        for (ext, allowed) in [("none", json!({ "files.read": ["**"] })), ("some", json!({ "server": true }))] {
            mgr.handle_start(ext.into(), loaded(allowed), Some(tmp.0.to_string_lossy().into_owned()), oneshot::channel().0);
            read_sent(&mut sent);
        }
        for method in ["server.start", "server.respond", "server.close"] {
            mgr.handle_host_line(2, request(1, "none", method, json!({ "id": 1, "port": null, "files": null, "fetch": true, "request": 1 })));
            assert!(matches!(read_sent(&mut sent), ToHost::Reply { result: Err(error), .. } if error.starts_with("The server permission")), "{method}");
        }
        let start = |id: u64, files: Value| request(id, "some", "server.start", json!({ "id": id, "port": null, "files": files, "fetch": true }));
        mgr.handle_host_line(2, start(1, json!({ "dir": "", "fallback": null })));
        assert!(matches!(read_sent(&mut sent), ToHost::Reply { result: Err(error), .. } if error.starts_with("The files.read permission")));
        mgr.handle_host_line(2, request(1, "some", "server.other", json!({})));
        assert!(matches!(read_sent(&mut sent), ToHost::Reply { result: Err(error), .. } if error.contains("server.other")));

        // Opened while the script is still being run: a request to it waits for the script.
        mgr.handle_host_line(2, start(2, Value::Null));
        let one = port_of(sent_next(&mut mgr, &mut host_rx, &mut sent).await);
        assert_eq!(events_rx.try_recv().unwrap(), ExtEvent::Servers { ext: "some".into(), ports: vec![one] });
        let client = send_get(one).await;
        server_msg(&mut mgr, &mut host_rx).await;
        assert!(sent.try_recv().is_err());
        mgr.handle_host_line(2, ToApp::Started { ext: "some".into() });
        assert_eq!(events_rx.try_recv().unwrap(), ExtEvent::Started { ext: "some".into() });
        let ToHost::Event { ext, name, data } = read_sent(&mut sent) else { panic!("expected an event") };
        assert_eq!((ext.as_str(), name.as_str(), &data["server"]), ("some", "server.request", &json!(2)));
        assert!(sent.try_recv().is_err());
        let answer = json!({ "request": data["request"], "response": { "status": 200, "statusText": "", "headers": [], "body": { "text": "hi" } } });
        mgr.handle_host_line(2, request(3, "some", "server.respond", answer));
        assert_eq!(read_sent(&mut sent), ToHost::Reply { id: 3, result: Ok(Value::Null) });
        assert!(read_all(client).await.ends_with("\r\n\r\nhi"));

        // Now they come at once.
        let _client = send_get(one).await;
        assert!(matches!(sent_next(&mut mgr, &mut host_rx, &mut sent).await, ToHost::Event { .. }));

        mgr.handle_host_line(2, start(3, Value::Null));
        let two = port_of(sent_next(&mut mgr, &mut host_rx, &mut sent).await);
        assert_eq!(events_rx.try_recv().unwrap(), ExtEvent::Servers { ext: "some".into(), ports: vec![one, two] });
        for (id, ports) in [(2, Some(vec![two])), (2, None), (99, None), (3, Some(vec![]))] {
            mgr.handle_host_line(2, request(4, "some", "server.close", json!({ "id": id })));
            assert_eq!(read_sent(&mut sent), ToHost::Reply { id: 4, result: Ok(Value::Null) });
            assert_eq!(events_rx.try_recv().ok(), ports.map(|ports| ExtEvent::Servers { ext: "some".into(), ports }));
        }

        // Closed before it was open: only an error.
        mgr.handle_host_line(2, start(5, Value::Null));
        mgr.handle_host_line(2, request(6, "some", "server.close", json!({ "id": 5 })));
        assert_eq!(read_sent(&mut sent), ToHost::Reply { id: 6, result: Ok(Value::Null) });
        assert!(matches!(sent_next(&mut mgr, &mut host_rx, &mut sent).await, ToHost::Reply { id: 5, result: Err(_) }));
        assert!(events_rx.try_recv().is_err());
        mgr.shutdown().await;
    }

    /// However the run ends. The next one gets the same port, and nothing of the last.
    #[tokio::test]
    async fn web_servers_end_with_the_run() {
        let tmp = TempDir::new("servers-end");
        let (mut mgr, events_rx, mut host_rx) = manager(&tmp);
        let mut port = None;
        for end in ["stop", "restart", "stopped", "died", "shutdown"] {
            let (process, mut sent) = make_fake_process(2);
            mgr.process = Some(process);
            let allowed = json!({ "server": true });
            mgr.handle_start("demo".into(), loaded(allowed.clone()), None, oneshot::channel().0);
            read_sent(&mut sent);
            mgr.handle_host_line(2, ToApp::Started { ext: "demo".into() });
            mgr.handle_host_line(2, request(1, "demo", "server.start", json!({ "id": 1, "port": port, "files": null, "fetch": true })));
            let opened = port_of(sent_next(&mut mgr, &mut host_rx, &mut sent).await);
            assert!(port.is_none_or(|port| port == opened), "{end}");
            port = Some(opened);
            let (waits, late) = (send_get(opened).await, send_get(opened).await);
            assert!(matches!(sent_next(&mut mgr, &mut host_rx, &mut sent).await, ToHost::Event { .. }), "{end}");
            while events_rx.try_recv().is_ok() {}
            match end {
                "stop" => mgr.handle_stop("demo"),
                "restart" => mgr.handle_start("demo".into(), loaded(allowed), None, oneshot::channel().0),
                "stopped" => mgr.handle_host_line(2, ToApp::Stopped { ext: "demo".into(), error: "x".into() }),
                "died" => mgr.handle_process_closed(2),
                _ => mgr.shutdown().await,
            }
            assert_eq!((read_all(waits).await, read_all(late).await), (String::new(), String::new()), "{end}");
            while sent.try_recv().is_ok() {}
            // The second request may have come before the end; it is of a run that is over.
            while let Ok(HostMsg::ServerRequest { proc_epoch, ext, run_id, data }) = host_rx.try_recv() {
                mgr.handle_server_request(proc_epoch, ext, run_id, data);
            }
            assert!(sent.try_recv().is_err(), "{end}");
            while let Ok(event) = events_rx.try_recv() {
                assert!(!matches!(event, ExtEvent::Servers { .. }), "{end}");
            }
        }
    }

    #[tokio::test]
    async fn sqlites_need_permission_and_end_with_the_run() {
        let tmp = TempDir::new("sqlites");
        let (mut mgr, _events_rx, mut host_rx) = manager(&tmp);
        let folder = tmp.0.to_string_lossy().into_owned();
        let (process, mut sent) = make_fake_process(2);
        mgr.process = Some(process);

        // Without files.read, no file of the folder can be opened.
        mgr.handle_start("none".into(), loaded(json!({})), Some(folder.clone()), oneshot::channel().0);
        read_sent(&mut sent);
        mgr.handle_host_line(2, request(1, "none", "sqlite.open", json!({ "id": 1, "path": "a.db" })));
        let Some(HostMsg::StorageDone { result: Err(error), .. }) = host_rx.recv().await else { panic!() };
        assert!(error.contains("files.read"), "{error}");

        // However the run ends, any running query is interrupted immediately and closed.
        let allowed = json!({ "files.read": ["**"], "files.write": ["**"] });
        let endless = "WITH RECURSIVE r(x) AS (VALUES(1) UNION ALL SELECT x + 1 FROM r) SELECT max(x) FROM r";
        for end in ["stop", "restart", "stopped", "died", "shutdown"] {
            let (process, mut sent) = make_fake_process(2);
            mgr.process = Some(process);
            mgr.handle_start("demo".into(), loaded(allowed.clone()), Some(folder.clone()), oneshot::channel().0);
            read_sent(&mut sent);
            mgr.handle_host_line(2, request(1, "demo", "sqlite.open", json!({ "id": 1, "path": "a.db", "write": true, "create": true })));
            let Some(HostMsg::StorageDone { proc_epoch, ext, run_id, host_id, result }) = host_rx.recv().await else { panic!("{end}") };
            mgr.handle_storage_done(proc_epoch, ext, run_id, host_id, result);
            assert!(matches!(read_sent(&mut sent), ToHost::Reply { id: 1, result: Ok(Value::Null) }), "{end}");

            mgr.handle_host_line(2, request(2, "demo", "sqlite.query", json!({ "id": 1, "req": 1, "sql": endless })));
            tokio::time::sleep(Duration::from_millis(25)).await;
            match end {
                "stop" => mgr.handle_stop("demo"),
                "restart" => mgr.handle_start("demo".into(), loaded(allowed.clone()), Some(folder.clone()), oneshot::channel().0),
                "stopped" => mgr.handle_host_line(2, ToApp::Stopped { ext: "demo".into(), error: "x".into() }),
                "died" => mgr.handle_process_closed(2),
                _ => mgr.shutdown().await,
            }
            let msg = tokio::time::timeout(Duration::from_secs(5), host_rx.recv()).await.expect(end);
            let Some(HostMsg::StorageDone { run_id: of, result: Err(_), .. }) = msg else { panic!("{end}") };
            assert_eq!(of, run_id);
        }
    }
}
