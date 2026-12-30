//! Host entity for code extensions (`Frame::ext_host`): lifecycle, lazy start, page caching,
//! throttling, command execution, and handling requests from the helper process.

use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    future::Future,
    pin::Pin,
    rc::Rc,
    task::{Context as TaskContext, Poll, Waker},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use baton_bridge::{Answer, Ask, ExtBackend, ExtEvent, ExtReceiver, Key, Work};
use baton_core::extensions::InstalledExtension;
use baton_ext::{
    completions::{self, CompletedCode, Completion, MAX_COMPLETIONS},
    decorations::{self, DecoratedFile, Decoration, MAX_DECORATIONS},
    manifest::{CommandSpec, Contributions, Place, ViewSpec},
    page::{Invoke, MAX_TEXT, OpenView, Page, Tone},
    permissions::Permissions,
    protocol::{Call, CellEdit, Level, Selection},
    settings::{SettingSpec, resolve},
};
use gpui::{App, AppContext as _, Context, Entity, EventEmitter, SharedString, Subscription, Task, WeakEntity};
use gpui_component::input::{EditorState, Rope};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use url::Url;

use crate::{code_indent::Indent, code_text, ext_code, ext_keys::{self, KeyStore}, extensions_store::ExtensionsStore, store_api::Reply, themes};

/// Single-value async signal without an extra crate dependency.
#[derive(Clone)]
struct OneShot<T>(Rc<RefCell<(Option<T>, Option<Waker>)>>);

impl<T> OneShot<T> {
    fn new() -> Self {
        Self(Rc::new(RefCell::new((None, None))))
    }

    fn send(&self, value: T) {
        let mut inner = self.0.borrow_mut();
        if inner.0.is_none() {
            inner.0 = Some(value);
            if let Some(waker) = inner.1.take() {
                waker.wake();
            }
        }
    }
}

impl<T> Future for OneShot<T> {
    type Output = T;
    fn poll(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<T> {
        let mut inner = self.0.borrow_mut();
        if let Some(value) = inner.0.take() {
            Poll::Ready(value)
        } else {
            inner.1 = Some(cx.waker().clone());
            Poll::Pending
        }
    }
}

/// Minimum gap between two refresh requests for the same page.
pub const REFRESH_MIN_GAP: Duration = Duration::from_millis(100);
/// Window during which repeated unexpected stops block automatic restarts.
pub const CRASH_WINDOW: Duration = Duration::from_secs(300);
/// Number of unexpected stops within [`CRASH_WINDOW`] before blocking automatic starts.
pub const MAX_CRASHES: usize = 3;
/// How long extensions with the permission `background` wait after the start of Baton, which they shall not slow down.
pub const BACKGROUND_DELAY: Duration = Duration::from_secs(3);
/// How long one of them that stopped by itself waits before it starts again.
pub const BACKGROUND_RETRY: Duration = Duration::from_secs(5);
/// Window for toast rate limiting per extension.
pub const TOAST_WINDOW: Duration = Duration::from_secs(10);
/// How far apart changes of one setting are saved at least, as while a colour is dragged.
pub const SETTING_GAP: Duration = Duration::from_millis(100);
/// Maximum toasts allowed per extension in [`TOAST_WINDOW`].
pub const MAX_TOASTS: usize = 3;
/// Window for counting the tabs and files an extension opens and the dialogs it shows by itself.
pub const OPEN_WINDOW: Duration = Duration::from_secs(30);
/// Maximum of those in [`OPEN_WINDOW`], so that a loop can't lock the window up.
pub const MAX_OPENS: usize = 15;
/// Maximum queued dialogs waiting behind the active one.
pub const MAX_WAITING_DIALOGS: usize = 5;
/// Maximum letters shown of an extension's name and of what it calls a password, in Baton's own questions.
const MAX_QUESTION_NAME: usize = 60;
const MAX_QUESTION_TITLE: usize = 200;
/// Maximum letters of an address that an extension wants opened.
pub const MAX_URL: usize = 2_000;
/// Maximum log entries retained per extension.
pub const MAX_LOGS: usize = 200;
/// Maximum characters kept per log entry (preserving line breaks for stack traces).
pub const MAX_LOG_CHARS: usize = 4_000;
/// Marker text inserted into a dev extension's logs on each live reload.
pub const RELOAD_LOG_MARKER: &str = mark!("— Reloaded —");
/// Maximum serialized byte size of tab params persisted in `shell.json`.
pub const MAX_SAVED_PARAMS_BYTES: usize = 64 * 1024;
const MAX_KEY_LEN: usize = 256;
/// More fields that a page no longer has are forgotten.
const MAX_LEFT_OUT: usize = 200;

/// What the UI needs from the extension helper backend; faked in tests.
pub trait ExtHostApi {
    fn start(&self, ext: String, main: String, folder: Option<String>) -> Reply<Result<(), String>>;
    fn stop(&self, ext: &str);
    fn set_folder(&self, folder: Option<String>);
    fn call(&self, ext: &str, call: Call) -> Reply<Result<Value, String>>;
    fn reply(&self, id: u64, result: Result<Value, String>);
    /// To [`ExtEvent::Ask`].
    fn answer(&self, id: u64, answer: Answer);
    /// Tells the running extensions that may know of it; the backend checks that.
    fn event(&self, name: &str, data: Value);
    /// Tells one that its tab was closed, see [`ExtHost::close_tab`].
    fn view_closed(&self, ext: &str, data: Value);
    /// The value of every setting.
    fn settings(&self, ext: &str) -> Reply<Result<Map<String, Value>, String>>;
    /// `None`: back to the default. [`ExtEvent::Settings`] follows.
    fn set_setting(&self, ext: &str, id: &str, value: Option<Value>) -> Reply<Result<(), String>>;
    /// Stops this window's helper process and ends its event stream.
    fn close(&self) {}
}

impl ExtHostApi for ExtBackend {
    fn start(&self, ext: String, main: String, folder: Option<String>) -> Reply<Result<(), String>> {
        Box::pin(ExtBackend::start(self, ext, main, folder))
    }

    fn stop(&self, ext: &str) {
        ExtBackend::stop(self, ext);
    }

    fn set_folder(&self, folder: Option<String>) {
        ExtBackend::set_folder(self, folder);
    }

    fn call(&self, ext: &str, call: Call) -> Reply<Result<Value, String>> {
        Box::pin(ExtBackend::call(self, ext, call))
    }

    fn reply(&self, id: u64, result: Result<Value, String>) {
        ExtBackend::reply(self, id, result);
    }

    fn answer(&self, id: u64, answer: Answer) {
        ExtBackend::answer(self, id, answer);
    }

    fn event(&self, name: &str, data: Value) {
        ExtBackend::event(self, name, data);
    }

    fn view_closed(&self, ext: &str, data: Value) {
        ExtBackend::view_closed(self, ext, data);
    }

    fn settings(&self, ext: &str) -> Reply<Result<Map<String, Value>, String>> {
        Box::pin(ExtBackend::settings(self, ext.to_owned()))
    }

    fn set_setting(&self, ext: &str, id: &str, value: Option<Value>) -> Reply<Result<(), String>> {
        Box::pin(ExtBackend::set_setting(self, ext.to_owned(), id.to_owned(), value))
    }

    fn close(&self) {
        ExtBackend::close(self);
    }
}

/// Lifecycle state of a single code extension.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ExtState {
    #[default]
    Idle,
    Starting,
    Running,
    Failed(String),
}

/// One view contributed by an enabled code extension.
#[derive(Clone, Debug, PartialEq)]
pub struct ExtViewEntry {
    pub ext_id: String,
    pub ext_name: String,
    pub spec: ViewSpec,
}

/// One command contributed by an enabled code extension.
#[derive(Clone, Debug, PartialEq)]
pub struct ExtCommandEntry {
    pub ext_id: String,
    pub ext_name: String,
    pub spec: CommandSpec,
}

/// Something of a starting or running extension that paints in files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decorator {
    pub ext: String,
    pub id: String,
    /// It can be asked. One that only starts is about to be, so what it painted before may stay.
    pub runs: bool,
    pub run: u64,
    /// The folder the extension knows; another number is another one.
    pub folder: u64,
    /// Grows when the extension wants the files painted again.
    pub refreshes: u64,
}

/// One log entry emitted by an extension (or a live-reload divider).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogEntry {
    /// Grows with every entry of any extension, so that a page notices new ones also when the buffer is full.
    pub seq: u64,
    /// Local wall-clock time formatted as `"HH:MM:SS"`.
    pub time: String,
    pub level: Level,
    pub text: SharedString,
    /// True for the separator line added on each live reload.
    pub divider: bool,
}

/// Identifies one rendered page (side views use `key = ""`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PageKey {
    pub ext: String,
    pub view: String,
    pub key: String,
}

impl PageKey {
    pub fn side(ext: impl Into<String>, view: impl Into<String>) -> Self {
        Self { ext: ext.into(), view: view.into(), key: String::new() }
    }

    pub fn tab(ext: impl Into<String>, view: impl Into<String>, key: impl Into<String>) -> Self {
        Self { ext: ext.into(), view: view.into(), key: key.into() }
    }
}

/// Snapshot of a page's cached data and status for views.
#[derive(Clone, Debug)]
pub struct PageSnapshot {
    pub page: Option<Rc<Page>>,
    pub loading: bool,
    pub error: Option<String>,
}

/// Dialog requested by an extension via `ui.confirm` or `ui.input`, or a question of Baton's own ([`Ask`]).
#[derive(Clone, Debug, PartialEq)]
pub enum ExtDialogKind {
    Confirm {
        title: String,
        text: Option<String>,
        ok: Option<String>,
        danger: bool,
    },
    Input {
        title: String,
        value: Option<String>,
        placeholder: Option<String>,
    },
    /// [`Ask::Origin`].
    Origin { origin: String, private: bool },
    /// [`Ask::Secret`]; `readable`: the extension may read the passwords it has saved.
    Secret { title: String, origin: Option<String>, readable: bool },
    /// [`Ask::SaveFile`].
    SaveFile { name: String },
    /// [`Ask::OpenFile`].
    OpenFile { write: bool, create: bool },
    /// [`Ask::PemFile`].
    PemFile,
    /// `ui.openUrl` for anything but a server of its own. The address is opened as it stands here.
    OpenUrl { url: String },
}

impl ExtDialogKind {
    /// Answered by [`ExtHost::answer_question`] instead of [`ExtHost::answer_dialog`].
    fn is_question(&self) -> bool {
        matches!(self, Self::Origin { .. } | Self::Secret { .. } | Self::SaveFile { .. } | Self::OpenFile { .. } | Self::PemFile)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExtDialogRequest {
    pub request_id: u64,
    pub ext_id: String,
    pub ext_name: String,
    pub kind: ExtDialogKind,
}

/// Events emitted by [`ExtHost`] for `Frame` and `Shell`.
#[derive(Clone, Debug, PartialEq)]
pub enum ExtHostEvent {
    /// Installed/enabled code extensions or their views/commands changed.
    ContributionsChanged,
    /// An extension was uninstalled, disabled, or its manifest became invalid.
    Removed { ext: String },
    /// An extension asked to open or focus one of its own tab views.
    OpenView { ext: String, view: String, key: String },
    /// An extension asked to open a validated workspace file.
    OpenFile { folder: String, path: String, line: Option<u32> },
    /// An extension asked to show a toast notification (already prefixed with extension name).
    Toast { ext: String, text: String, tone: Tone },
    /// Show the next extension dialog in the window.
    ShowDialog(ExtDialogRequest),
    /// Close the active dialog with this request id (e.g. extension stopped).
    CloseDialog { request_id: u64 },
    /// The user always allows an address; the backend saves that now.
    OriginAllowed { ext: String, origin: String, private: bool },
    /// [`ExtHost::decorators`] may give something else now.
    DecorationsChanged,
}

#[derive(Clone, PartialEq, Eq)]
struct ExtSig {
    version: String,
    main: String,
    installed_at: u64,
    /// What it requests and was granted. The backend goes by what it was when the extension started.
    allowed: Permissions,
    /// The addresses that are always allowed, likewise.
    origins: BTreeMap<String, bool>,
}

impl ExtSig {
    /// Whether it is the same copy, so that only what it is allowed can differ.
    fn same_copy(&self, other: &Self) -> bool {
        (&self.version, &self.main, self.installed_at) == (&other.version, &other.main, other.installed_at)
    }

    /// Whether one that runs as `self` has to start again to go by `next`. Not for an address that was added: the
    /// one that runs was told.
    fn is_outdated_by(&self, next: &Self) -> bool {
        let lost = |(origin, private): (&String, &bool)| next.origins.get(origin).is_none_or(|now| *private && !*now);
        !self.same_copy(next) || self.allowed != next.allowed || self.origins.iter().any(lost)
    }
}

struct PendingCommand {
    command: String,
    args: Value,
    values: Map<String, Value>,
    selections: BTreeMap<String, Selection>,
    edit: Option<CellEdit>,
    done: OneShot<Result<Value, String>>,
}

struct ExtEntry {
    name: String,
    sig: ExtSig,
    contrib: Contributions,
    state: ExtState,
    run_gen: u64,
    stops: VecDeque<Instant>,
    auto_start_blocked: bool,
    /// Starts one with the permission `background` again after it stopped. Dropped with any other start or stop.
    retry: Option<Task<()>>,
    /// The last log entry before this run.
    start_seq: u64,
    toast_times: VecDeque<Instant>,
    open_times: VecDeque<Instant>,
    question_times: VecDeque<Instant>,
    pending_commands: Vec<PendingCommand>,
    /// The ports of the web servers this run has open.
    servers: Vec<u16>,
    /// How often it asked for its files to be painted again, by decorator.
    refreshes: HashMap<String, u64>,
    /// What this run was told about its decorations and completions in the log, with the decorator or completer.
    notes: HashSet<(String, String)>,
}

impl ExtEntry {
    /// Whether it paints in files and may know them. Which ones exactly is checked by the backend.
    fn may_decorate(&self) -> bool {
        let allowed = &self.sig.allowed;
        !self.contrib.decorations.is_empty() && allowed.editor_active && !allowed.files_read.is_empty()
    }
}

/// A value the user gave a setting.
struct NewValue {
    /// `None` for the default.
    send: Option<Value>,
    value: Value,
}

/// One setting that is being saved.
#[derive(Default)]
struct Save {
    sent: Option<NewValue>,
    /// An event had what was sent already, so that it can only be older than what is known.
    told: bool,
    /// The newest one, for when the one before is saved.
    next: Option<NewValue>,
}

/// The settings of one extension.
#[derive(Default)]
struct Settings {
    values: Option<Map<String, Value>>,
    error: Option<String>,
    loading: bool,
    /// Grows whenever the values are asked for or told, so that a late answer is noticed.
    read: u64,
    saves: HashMap<String, Save>,
}

struct PageEntry {
    page: Option<Rc<Page>>,
    loading: bool,
    error: Option<String>,
    stale: bool,
    params: Value,
    open_title: Option<String>,
    in_flight: bool,
    waiting: bool,
    last_requested: Option<Instant>,
    throttle_task: Option<Task<()>>,
    generation: u64,
    /// What is in the fields now, by id. Kept here so that it outlives the drawing of the page. Never saved or logged.
    values: Map<String, Value>,
    /// Those of fields that the page doesn't have now.
    left_out: Map<String, Value>,
    /// What the extension sent last for each of both.
    sent: HashMap<String, Value>,
    /// [`Page::version`] of the last page with fields.
    version: Value,
}

impl Default for PageEntry {
    fn default() -> Self {
        Self {
            page: None,
            loading: false,
            error: None,
            stale: false,
            params: Value::Null,
            open_title: None,
            in_flight: false,
            waiting: false,
            last_requested: None,
            throttle_task: None,
            generation: 0,
            values: Map::new(),
            left_out: Map::new(),
            sent: HashMap::new(),
            version: Value::Null,
        }
    }
}

impl PageEntry {
    /// Shows `page`. What the user typed stays, except where the extension sent another value for the field than
    /// before, where it doesn't fit any more, or everywhere when the page's `version` is another one. A field that is
    /// left out for a while, e.g. behind a loading page, comes back as it was.
    fn set_page(&mut self, page: Page) {
        let inputs = page.inputs();
        if !inputs.is_empty() {
            if self.version != page.version {
                self.version = page.version.clone();
                self.sent.clear();
            }
            for (id, value) in std::mem::take(&mut self.values) {
                self.left_out.insert(id, value);
            }
            for input in inputs {
                let kept = self.left_out.remove(input.id);
                let same = self.sent.get(input.id) == Some(&input.value);
                let value = kept.filter(|value| same && input.accepts(value)).unwrap_or_else(|| input.value.clone());
                self.values.insert(input.id.to_owned(), value);
                self.sent.insert(input.id.to_owned(), input.value);
            }
            if self.left_out.len() > MAX_LEFT_OUT {
                self.left_out.clear();
            }
            let (values, left_out) = (&self.values, &self.left_out);
            self.sent.retain(|id, _| values.contains_key(id) || left_out.contains_key(id));
        } else {
            // Not given to commands meanwhile.
            self.left_out.extend(std::mem::take(&mut self.values));
        }
        self.page = Some(Rc::new(page));
    }

    fn forget_values(&mut self) {
        self.values.clear();
        self.left_out.clear();
        self.sent.clear();
    }
}

type Clock = Rc<dyn Fn() -> Instant>;

pub struct ExtHost {
    api: Option<Rc<dyn ExtHostApi>>,
    work: Work,
    folder: Option<String>,
    folder_gen: u64,
    /// The file in front with its folder, as `editor.active` tells it.
    active_file: Option<(String, String)>,
    /// Whether `ExtensionsStore` has completed at least one read of installed extensions.
    loaded: bool,
    /// Enabled code extensions with valid manifests.
    exts: HashMap<String, ExtEntry>,
    /// Preserves manifest order of enabled extensions for deterministic listing.
    ext_order: Vec<String>,
    /// Manifest errors for installed extensions whose `Contributions::read` failed.
    manifest_errors: HashMap<String, String>,
    /// Cached pages by `(ext, view, key)`.
    pages: HashMap<PageKey, PageEntry>,
    /// The editors of codes with an id, by page and id.
    codes: Vec<(PageKey, String, WeakEntity<EditorState>)>,
    /// Pages currently on screen (side bar or visible split panes).
    visible: HashSet<PageKey>,
    /// By extension, once its page was shown.
    settings: HashMap<String, Settings>,
    /// Per-extension ring buffer of recent logs.
    logs: HashMap<String, VecDeque<LogEntry>>,
    log_seq: u64,
    /// Currently open dialog request, if any.
    active_dialog: Option<ExtDialogRequest>,
    /// Queued dialogs waiting for the active one to close (max [`MAX_WAITING_DIALOGS`]).
    dialog_queue: VecDeque<ExtDialogRequest>,
    /// Request ids already answered, guarding against double replies.
    pending_requests: HashSet<u64>,
    /// The same for Baton's own questions.
    pending_asks: HashSet<u64>,
    keys: Rc<dyn KeyStore>,
    /// Who waits for the key of the passwords, by request id with the extension. All get what one lookup finds.
    key_waiting: Vec<(u64, String)>,
    key_lookup: bool,
    /// UI buttons currently executing a command (prevents concurrent double-runs of the same button).
    running_buttons: HashSet<String>,
    clock: Clock,
    /// Whether this window owns automatic starting of `background` extensions (only the lowest open window).
    background_allowed: bool,
    /// Whether extensions with the permission `background` may start by themselves.
    background: bool,
    background_timer: Option<Task<()>>,
    _events: Option<Task<()>>,
    _store_sub: Option<Subscription>,
}

impl EventEmitter<ExtHostEvent> for ExtHost {}

impl Default for ExtHost {
    fn default() -> Self {
        Self {
            api: None,
            work: Work::default(),
            folder: None,
            folder_gen: 0,
            active_file: None,
            loaded: false,
            exts: HashMap::new(),
            ext_order: Vec::new(),
            manifest_errors: HashMap::new(),
            pages: HashMap::new(),
            codes: Vec::new(),
            visible: HashSet::new(),
            settings: HashMap::new(),
            logs: HashMap::new(),
            log_seq: 0,
            active_dialog: None,
            dialog_queue: VecDeque::new(),
            pending_requests: HashSet::new(),
            pending_asks: HashSet::new(),
            keys: Rc::new(ext_keys::system()),
            key_waiting: Vec::new(),
            key_lookup: false,
            running_buttons: HashSet::new(),
            clock: Rc::new(Instant::now),
            background_allowed: true,
            background: false,
            background_timer: None,
            _events: None,
            _store_sub: None,
        }
    }
}

impl ExtHost {
    pub fn new(extensions: &Entity<ExtensionsStore>, cx: &mut Context<Self>) -> Self {
        let store_sub = cx.observe(extensions, |this, store, cx| {
            let loaded = store.read(cx).has_loaded();
            let list = themes::installed(cx).to_vec();
            this.sync_installed(&list, loaded, cx);
        });
        let mut this = Self { _store_sub: Some(store_sub), ..Self::default() };
        let loaded = extensions.read(cx).has_loaded();
        let list = themes::installed(cx).to_vec();
        this.sync_installed(&list, loaded, cx);
        this
    }

    pub fn connect(&mut self, api: Rc<dyn ExtHostApi>, work: Work, events: Option<ExtReceiver>, cx: &mut Context<Self>) {
        self.api = Some(api);
        self.work = work;
        if self.folder.is_some()
            && let Some(api) = &self.api
        {
            api.set_folder(self.folder.clone());
        }
        self._events = events.map(|events| {
            cx.spawn(async move |this, cx| {
                while let Some(event) = events.recv().await {
                    if this.update(cx, |this, cx| this.on_event(event, cx)).is_err() {
                        break;
                    }
                }
            })
        });
        if self.background_allowed {
            self.start_background_later(cx);
        }
    }

    /// Sets whether this window owns auto-starting extensions with the `background` permission.
    /// When `immediate` is true (e.g. taking over after the lowest window closes), starts them right away.
    pub fn set_background_owner(&mut self, allowed: bool, immediate: bool, cx: &mut Context<Self>) {
        if allowed == self.background_allowed {
            if allowed && immediate && !self.background && self.api.is_some() {
                self.background_timer = None;
                self.background = true;
                self.start_background(cx);
            }
            return;
        }
        self.background_allowed = allowed;
        if !allowed {
            self.background = false;
            self.background_timer = None;
            for entry in self.exts.values_mut() {
                entry.retry = None;
            }
            return;
        }
        if self.api.is_some() {
            if immediate {
                self.background_timer = None;
                self.background = true;
                self.start_background(cx);
            } else if !self.background && self.background_timer.is_none() {
                self.start_background_later(cx);
            }
        }
    }

    fn start_background_later(&mut self, cx: &mut Context<Self>) {
        self.background_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(BACKGROUND_DELAY).await;
            let _ = this.update(cx, |this, cx| {
                if this.background_allowed {
                    this.background = true;
                    this.start_background(cx);
                }
            });
        }));
    }

    /// Starts the idle ones with the permission `background`. One that failed isn't idle: it has its own timer, or waits
    /// for the user.
    fn start_background(&mut self, cx: &mut Context<Self>) {
        if !self.background {
            return;
        }
        let idle = |id: &&String| self.exts.get(*id).is_some_and(|entry| entry.sig.allowed.background && entry.state == ExtState::Idle);
        let ids: Vec<String> = self.ext_order.iter().filter(idle).cloned().collect();
        for id in ids {
            self.start_ext(&id, cx);
        }
    }

    pub fn set_work(&mut self, work: Work) {
        self.work = work;
    }

    #[cfg(test)]
    pub fn connect_fake(&mut self, api: Rc<dyn ExtHostApi>, work: Work) {
        self.api = Some(api);
        self.work = work;
    }

    #[cfg(test)]
    pub fn set_keys(&mut self, keys: Rc<dyn KeyStore>) {
        self.keys = keys;
    }

    #[cfg(test)]
    pub fn set_clock(&mut self, clock: Clock) {
        self.clock = clock;
    }

    fn now(&self) -> Instant {
        (self.clock)()
    }

    pub fn has_loaded(&self) -> bool {
        self.loaded
    }

    pub fn folder(&self) -> Option<&str> {
        self.folder.as_deref()
    }

    /// Reconciles enabled code extensions from the installed list.
    pub fn sync_installed(&mut self, installed: &[InstalledExtension], loaded: bool, cx: &mut Context<Self>) {
        self.loaded = loaded;
        let decorated = self.has_decorators();
        let mut next_errors = HashMap::new();
        let mut next_enabled: HashMap<String, (String, ExtSig, Contributions, bool)> = HashMap::new();
        let mut next_order = Vec::new();

        for one in installed {
            let id = one.manifest.id.clone();
            let is_dev = one.dev_folder().is_some();
            match Contributions::read(&one.manifest.contributes) {
                Ok(None) => {}
                Err(error) => {
                    // Its author saved a mistake: what runs goes on, with its tabs, until the next save.
                    if let Some(cur) = self.exts.get(&id).filter(|_| is_dev && one.enabled) {
                        next_order.push(id.clone());
                        let sig = ExtSig { origins: one.origins.clone(), ..cur.sig.clone() };
                        next_enabled.insert(id.clone(), (cur.name.clone(), sig, cur.contrib.clone(), true));
                    }
                    next_errors.insert(id, error);
                }
                Ok(Some(contrib)) => {
                    if one.enabled {
                        let sig = ExtSig {
                            version: one.manifest.version.clone(),
                            main: contrib.code.main.clone(),
                            installed_at: one.installed_at,
                            allowed: contrib.code.permissions.allowed_by(&Permissions::read_granted(&one.granted)),
                            origins: one.origins.clone(),
                        };
                        next_order.push(id.clone());
                        next_enabled.insert(id, (one.manifest.name.clone(), sig, contrib, is_dev));
                    }
                }
            }
        }

        let mut removed = Vec::new();
        let mut updated = Vec::new();
        let old_ids: Vec<String> = self.exts.keys().cloned().collect();
        for id in old_ids {
            match next_enabled.get(&id) {
                None => removed.push(id),
                Some((_, sig, _, _)) if self.exts.get(&id).is_some_and(|cur| cur.sig.is_outdated_by(sig)) => {
                    updated.push(id);
                }
                Some(_) => {}
            }
        }

        let mut changed = self.manifest_errors != next_errors || self.ext_order != next_order;
        self.manifest_errors = next_errors;

        for id in &removed {
            self.stop_and_drop(id, t!("The extension was disabled or removed."), cx);
            self.exts.remove(id);
            // What is being saved goes on.
            if let Some(settings) = self.settings.get_mut(id) {
                *settings = Settings { read: settings.read + 1, saves: std::mem::take(&mut settings.saves), ..Settings::default() };
            }
            changed = true;
            cx.emit(ExtHostEvent::Removed { ext: id.clone() });
        }

        let mut restarts = Vec::new();
        let mut run_gens = HashMap::new();
        for id in &updated {
            let (Some(cur), Some((_, sig, _, is_dev))) = (self.exts.get(id), next_enabled.get(id)) else { continue };
            let regranted = cur.sig.same_copy(sig);
            let reloaded = *is_dev && !regranted;
            // Without its views on screen, nothing but this permission kept it running.
            let retired = cur.sig.allowed.background && !sig.allowed.background && !self.visible.iter().any(|key| key.ext == *id);
            let restart = match regranted {
                true => matches!(cur.state, ExtState::Starting | ExtState::Running) && !retired,
                false => reloaded && !matches!(cur.state, ExtState::Idle),
            };
            // Its side view and tabs stay, keeping the previous page visible until the new one arrives
            // so a live reload never flashes empty or shows an error state in between.
            let kept: Vec<(PageKey, PageEntry)> = self
                .pages
                .iter()
                .filter(|(key, _)| key.ext == *id)
                .map(|(key, page)| {
                    (
                        key.clone(),
                        PageEntry {
                            page: page.page.clone(),
                            params: page.params.clone(),
                            open_title: page.open_title.clone(),
                            stale: true,
                            ..PageEntry::default()
                        },
                    )
                })
                .collect();
            let reason = if regranted { t!("The extension stopped because its permissions changed.") } else { t!("The extension stopped because it was updated.") };
            self.stop_and_drop(id, reason, cx);
            self.pages.extend(kept);
            // Goes on counting, so that late answers to the old run aren't taken for the new one's.
            if let Some(old) = self.exts.remove(id) {
                run_gens.insert(id.clone(), old.run_gen);
            }
            if reloaded {
                self.push_entry(id, Level::Info, baton_i18n::text(RELOAD_LOG_MARKER).into(), true);
            }
            if restart {
                restarts.push(id.clone());
            }
            changed = true;
        }

        for id in &next_order {
            if let Some((name, sig, contrib, _)) = next_enabled.remove(id) {
                match self.exts.get_mut(id) {
                    Some(entry) => {
                        entry.sig = sig;
                        if entry.name != name || entry.contrib != contrib {
                            entry.name = name;
                            entry.contrib = contrib;
                            changed = true;
                        }
                    }
                    None => {
                        self.exts.insert(
                            id.clone(),
                            ExtEntry {
                                name,
                                sig,
                                contrib,
                                state: ExtState::Idle,
                                run_gen: run_gens.get(id).copied().unwrap_or_default(),
                                stops: VecDeque::new(),
                                auto_start_blocked: false,
                                retry: None,
                                start_seq: 0,
                                toast_times: VecDeque::new(),
                                open_times: VecDeque::new(),
                                question_times: VecDeque::new(),
                                pending_commands: Vec::new(),
                                servers: Vec::new(),
                                refreshes: HashMap::new(),
                                notes: HashSet::new(),
                            },
                        );
                        changed = true;
                    }
                }
            }
        }
        self.ext_order = next_order;
        for id in &updated {
            self.settings_updated(id, cx);
        }

        if changed {
            cx.emit(ExtHostEvent::ContributionsChanged);
            // One that its author saved runs again, also if it had failed or was blocked for failing. One that is
            // allowed something else only if it ran.
            for id in restarts {
                if self.exts.contains_key(&id) {
                    self.start_ext(&id, cx);
                }
            }
            // Any already-visible page of a newly loaded extension can now lazily start.
            let visible: Vec<PageKey> = self.visible.iter().cloned().collect();
            for key in visible {
                if self.exts.contains_key(&key.ext) {
                    self.request_page(key, true, cx);
                }
            }
            if decorated || self.has_decorators() {
                cx.emit(ExtHostEvent::DecorationsChanged);
            }
            cx.notify();
        }
        self.start_background(cx);
    }

    fn stop_and_drop(&mut self, ext: &str, reason: &str, cx: &mut Context<Self>) {
        if let Some(entry) = self.exts.get_mut(ext) {
            if matches!(entry.state, ExtState::Starting | ExtState::Running)
                && let Some(api) = &self.api
            {
                api.stop(ext);
            }
            entry.run_gen += 1;
            entry.state = ExtState::Idle;
            entry.servers.clear();
            entry.stops.clear();
            entry.auto_start_blocked = false;
            entry.retry = None;
            for pending in entry.pending_commands.drain(..) {
                pending.done.send(Err(reason.to_owned()));
            }
        }
        self.pages.retain(|key, _| key.ext != ext);
        self.cancel_dialogs_for(Some(ext), reason, cx);
    }

    /// Every view contributed by enabled code extensions.
    pub fn views(&self) -> Vec<ExtViewEntry> {
        let mut out = Vec::new();
        for id in &self.ext_order {
            let Some(entry) = self.exts.get(id) else { continue };
            for spec in &entry.contrib.views {
                out.push(ExtViewEntry { ext_id: id.clone(), ext_name: entry.name.clone(), spec: spec.clone() });
            }
        }
        out
    }

    /// Side-bar views contributed by enabled code extensions.
    pub fn side_views(&self) -> Vec<ExtViewEntry> {
        self.views().into_iter().filter(|view| view.spec.place == Place::Side).collect()
    }

    /// Every command contributed by enabled code extensions.
    pub fn commands(&self) -> Vec<ExtCommandEntry> {
        let mut out = Vec::new();
        for id in &self.ext_order {
            let Some(entry) = self.exts.get(id) else { continue };
            for spec in &entry.contrib.commands {
                out.push(ExtCommandEntry { ext_id: id.clone(), ext_name: entry.name.clone(), spec: spec.clone() });
            }
        }
        out
    }

    pub fn view_spec(&self, ext: &str, view: &str) -> Option<&ViewSpec> {
        self.exts.get(ext)?.contrib.views.iter().find(|spec| spec.id == view)
    }

    pub fn ext_name(&self, ext: &str) -> Option<&str> {
        self.exts.get(ext).map(|entry| entry.name.as_str())
    }

    pub fn contributions(&self, ext: &str) -> Option<&Contributions> {
        self.exts.get(ext).map(|entry| &entry.contrib)
    }

    pub fn state(&self, ext: &str) -> ExtState {
        self.exts.get(ext).map_or(ExtState::Idle, |entry| entry.state.clone())
    }

    /// The ports of the web servers it has open, on `127.0.0.1`.
    pub fn servers(&self, ext: &str) -> &[u16] {
        self.exts.get(ext).map_or(&[], |entry| &entry.servers)
    }

    pub fn auto_start_blocked(&self, ext: &str) -> bool {
        self.exts.get(ext).is_some_and(|entry| entry.auto_start_blocked)
    }

    pub fn manifest_error(&self, ext: &str) -> Option<&str> {
        self.manifest_errors.get(ext).map(String::as_str)
    }

    pub fn logs(&self, ext: &str) -> Vec<LogEntry> {
        self.logs.get(ext).map(|buf| buf.iter().cloned().collect()).unwrap_or_default()
    }

    /// The number of the last entry, to notice new ones.
    pub fn last_log(&self, ext: &str) -> Option<u64> {
        self.logs.get(ext)?.back().map(|entry| entry.seq)
    }

    pub fn clear_logs(&mut self, ext: &str, cx: &mut Context<Self>) {
        if self.logs.remove(ext).is_some() {
            cx.notify();
        }
    }

    /// Cached state of one page for drawing.
    pub fn page(&self, ext: &str, view: &str, key: &str) -> PageSnapshot {
        let k = PageKey { ext: ext.to_owned(), view: view.to_owned(), key: key.to_owned() };
        match self.pages.get(&k) {
            Some(entry) => PageSnapshot {
                page: entry.page.clone(),
                loading: entry.loading,
                error: entry.error.clone(),
            },
            None => PageSnapshot { page: None, loading: false, error: None },
        }
    }

    /// Effective tab title: `Page.title`, else `views.open` title, else `ViewSpec.title`, else view id.
    pub fn tab_title(&self, ext: &str, view: &str, key: &str) -> String {
        let k = PageKey { ext: ext.to_owned(), view: view.to_owned(), key: key.to_owned() };
        if let Some(entry) = self.pages.get(&k) {
            if let Some(title) = entry.page.as_ref().and_then(|page| page.title.as_deref()).filter(|t| !t.is_empty()) {
                return title.to_owned();
            }
            if let Some(title) = entry.open_title.as_deref().filter(|t| !t.is_empty()) {
                return title.to_owned();
            }
        }
        self.view_spec(ext, view).map_or_else(|| view.to_owned(), |spec| spec.title.clone())
    }

    /// Metadata of an open tab view for saving to `shell.json` (`None` when params exceed 64 KB).
    pub fn tab_saved_meta(&self, ext: &str, view: &str, key: &str) -> Option<(Option<String>, Value)> {
        let k = PageKey { ext: ext.to_owned(), view: view.to_owned(), key: key.to_owned() };
        let Some(entry) = self.pages.get(&k) else {
            return Some((None, Value::Null));
        };
        let params = if entry.params.is_null()
            || serde_json::to_vec(&entry.params).is_ok_and(|bytes| bytes.len() <= MAX_SAVED_PARAMS_BYTES)
        {
            entry.params.clone()
        } else {
            return None;
        };
        Some((entry.open_title.clone(), params))
    }

    /// Registers a restored tab's saved title and params before it becomes visible.
    pub fn restore_tab_meta(&mut self, ext: &str, view: &str, key: &str, title: Option<String>, params: Value) {
        let k = PageKey::tab(ext, view, key);
        let entry = self.pages.entry(k).or_default();
        if entry.open_title.is_none() {
            entry.open_title = title;
        }
        if entry.params.is_null() && !params.is_null() {
            entry.params = params;
        }
    }

    /// Drops the cached page of a tab that the user closed, and tells the extension if it runs.
    pub fn close_tab(&mut self, ext: &str, view: &str, key: &str) {
        let k = PageKey::tab(ext, view, key);
        self.visible.remove(&k);
        let (params, values) = self.pages.remove(&k).map(|entry| (entry.params, entry.values)).unwrap_or_default();
        if let Some(api) = self.api.as_ref().filter(|_| self.state(ext) == ExtState::Running) {
            api.view_closed(ext, json!({ "view": view, "key": key, "params": params, "values": values }));
        }
    }

    /// Updates which pages are currently visible on screen, triggering lazy start and stale refreshes.
    pub fn set_visible(&mut self, next: HashSet<PageKey>, cx: &mut Context<Self>) {
        let newly_shown: Vec<PageKey> = next.difference(&self.visible).cloned().collect();
        self.visible = next;
        for key in newly_shown {
            if !self.exts.contains_key(&key.ext) {
                continue;
            }
            let needs_fetch = match self.pages.get(&key) {
                None => true,
                Some(entry) => entry.stale || (entry.page.is_none() && !entry.in_flight),
            };
            let state = self.state(&key.ext);
            if needs_fetch || matches!(state, ExtState::Idle) || (matches!(state, ExtState::Failed(_)) && !self.auto_start_blocked(&key.ext)) {
                self.request_page(key, true, cx);
            }
        }
    }

    /// Notifies running extensions of a folder change, drops side-view pages, and re-requests visible ones.
    pub fn set_folder(&mut self, folder: Option<String>, cx: &mut Context<Self>) {
        if folder == self.folder {
            return;
        }
        self.folder = folder.clone();
        self.folder_gen += 1;
        if let Some(api) = &self.api {
            api.set_folder(folder.clone());
        }
        if folder.is_none() {
            self.cancel_dialogs_for(None, t!("The open folder was closed."), cx);
        }
        // Drop pages of side views; bump generation so any in-flight responses from the old folder are dropped.
        let side_keys: Vec<PageKey> = self
            .pages
            .keys()
            .filter(|k| self.view_spec(&k.ext, &k.view).is_none_or(|spec| spec.place == Place::Side))
            .cloned()
            .collect();
        for key in side_keys {
            self.pages.remove(&key);
        }
        for entry in self.pages.values_mut() {
            entry.generation += 1;
            entry.page = None;
            entry.forget_values();
            entry.error = None;
            entry.in_flight = false;
            entry.waiting = false;
            entry.loading = false;
            entry.throttle_task = None;
            entry.stale = true;
        }
        if self.folder.is_some() {
            let visible: Vec<PageKey> = self.visible.iter().cloned().collect();
            for key in visible {
                if self.exts.contains_key(&key.ext) {
                    self.request_page(key, true, cx);
                }
            }
        }
        if self.has_decorators() {
            cx.emit(ExtHostEvent::DecorationsChanged);
        }
        cx.notify();
    }

    /// Whether any extension may paint in files, running or not.
    pub fn has_decorators(&self) -> bool {
        self.exts.values().any(ExtEntry::may_decorate)
    }

    /// What paints in the files of `folder` now. An extension that has stopped isn't here.
    pub fn decorators(&self, folder: &str) -> Vec<Decorator> {
        if self.folder.as_deref() != Some(folder) {
            return Vec::new();
        }
        let mut out = Vec::new();
        for ext in &self.ext_order {
            let Some(entry) = self.exts.get(ext).filter(|entry| entry.may_decorate()) else { continue };
            if !matches!(entry.state, ExtState::Starting | ExtState::Running) {
                continue;
            }
            out.extend(entry.contrib.decorations.iter().map(|spec| Decorator {
                ext: ext.clone(),
                id: spec.id.clone(),
                runs: entry.state == ExtState::Running,
                run: entry.run_gen,
                folder: self.folder_gen,
                refreshes: entry.refreshes.get(&spec.id).copied().unwrap_or_default(),
            }));
        }
        out
    }

    /// Starts those that paint in files, as one of the open folder is on screen. `newly`: it wasn't before, which gives
    /// one that failed another try, as with a view.
    pub fn start_decorators(&mut self, newly: bool, cx: &mut Context<Self>) {
        // Not a failure of the extension.
        if self.api.is_none() {
            return;
        }
        let due = |entry: &ExtEntry| match entry.state {
            ExtState::Idle => true,
            ExtState::Failed(_) => newly && !entry.auto_start_blocked,
            _ => false,
        };
        let waits = |id: &&String| self.exts.get(*id).is_some_and(|entry| entry.may_decorate() && due(entry));
        let ids: Vec<String> = self.ext_order.iter().filter(waits).cloned().collect();
        for id in ids {
            self.start_ext(&id, cx);
        }
    }

    /// Asks what `decorator` paints in a file of the open folder. Nothing if it can't tell, which the log explains
    /// where the extension's author can do something about it.
    pub fn decorate(&self, decorator: &Decorator, path: String, indent: Indent, text: Rope, cx: &mut Context<Self>) -> Task<Vec<Decoration>> {
        let (ext, id, run) = (decorator.ext.clone(), decorator.id.clone(), decorator.run);
        cx.spawn(async move |this, cx| {
            let (sent, text) = cx
                .background_spawn(async move {
                    let text = text.to_string();
                    (text.clone(), text)
                })
                .await;
            let file = DecoratedFile {
                language: language_of(&path).map(str::to_owned),
                path,
                text: sent,
                tab_size: indent.size,
                insert_spaces: !indent.hard_tabs,
            };
            let asking = this.update(cx, |this, _| {
                let api = this.api.as_ref().filter(|_| this.is_run(&ext, run))?;
                Some(api.call(&ext, Call::Decorate { decorator: id.clone(), file }))
            });
            let Ok(Some(asking)) = asking else { return Vec::new() };
            // What the function threw was logged by the helper, and a file it may not read is no failure.
            let Ok(reply) = asking.await else { return Vec::new() };
            let read = cx.background_spawn(async move { decorations::read(reply, &text) }).await;
            let (found, note) = match read {
                Ok((found, false)) => return found,
                Ok((found, true)) => {
                    let note = t!("Only the first {max} decorations of a file are shown.", max = MAX_DECORATIONS);
                    (found, (Level::Warn, note))
                }
                Err(error) => (Vec::new(), (Level::Error, error)),
            };
            let _ = this.update(cx, |this, cx| {
                if this.is_run(&ext, run) {
                    this.note_once(&ext, &id, note, cx);
                }
            });
            found
        })
    }

    /// Asks what could be typed next in the code `code` of `page`, with the cursor at a byte of `text`. What is
    /// replaced is in bytes of `text` too. Nothing if the extension doesn't run; for the rest see [`Self::decorate`].
    pub fn complete(
        &self,
        page: &PageKey,
        code: &str,
        completer: &str,
        text: Rope,
        cursor: usize,
        cx: &mut Context<Self>,
    ) -> Task<Vec<Completion>> {
        let Some(run) = self.exts.get(&page.ext).filter(|entry| entry.state == ExtState::Running).map(|entry| entry.run_gen) else {
            return Task::ready(Vec::new());
        };
        let params = self.pages.get(page).map(|entry| entry.params.clone()).unwrap_or_default();
        let (page, code, completer) = (page.clone(), code.to_owned(), completer.to_owned());
        cx.spawn(async move |this, cx| {
            let (sent, text, cursor, offset, breaks) = cx
                .background_spawn(async move {
                    let text = text.to_string();
                    // Pasted text can have them. Where the `\r` were, in the text without them.
                    let breaks: Vec<usize> = text.match_indices("\r\n").enumerate().map(|(n, (at, _))| at - n).collect();
                    let cursor = cursor - text[..cursor].matches("\r\n").count();
                    let text = if breaks.is_empty() { text } else { text.replace("\r\n", "\n") };
                    let offset = text[..cursor].encode_utf16().count();
                    (text.clone(), text, cursor, offset, breaks)
                })
                .await;
            let asking = this.update(cx, |this, _| {
                let api = this.api.as_ref().filter(|_| this.is_run(&page.ext, run))?;
                let code = CompletedCode { view: page.view.clone(), key: page.key.clone(), params, id: code, text: sent, offset };
                Some(api.call(&page.ext, Call::Complete { completer: completer.clone(), code }))
            });
            let Ok(Some(asking)) = asking else { return Vec::new() };
            // What the function threw was logged by the helper.
            let Ok(reply) = asking.await else { return Vec::new() };
            let read = cx.background_spawn(async move {
                let (mut found, more) = completions::read(reply, &text, cursor)?;
                let back = |at: usize| at + breaks.partition_point(|gone| *gone < at);
                found.iter_mut().for_each(|one| one.replaces = back(one.replaces.start)..back(one.replaces.end));
                Ok((found, more))
            });
            let (found, note) = match read.await {
                Ok((found, more)) => {
                    let note = || (Level::Warn, t!("Only the first {max} completions are used.", max = MAX_COMPLETIONS));
                    (found, more.then(note))
                }
                Err(error) => (Vec::new(), Some((Level::Error, error))),
            };
            let current = this.update(cx, |this, cx| {
                let current = this.is_run(&page.ext, run);
                if let Some(note) = note.filter(|_| current) {
                    this.note_once(&page.ext, &completer, note, cx);
                }
                current
            });
            if current.unwrap_or_default() { found } else { Vec::new() }
        })
    }

    fn is_run(&self, ext: &str, run: u64) -> bool {
        self.exts.get(ext).is_some_and(|entry| entry.run_gen == run && entry.state == ExtState::Running)
    }

    /// Logs what is wrong with an answer of a decorator or completer once in a run, not for every edit and file.
    fn note_once(&mut self, ext: &str, asked: &str, (level, text): (Level, String), cx: &mut Context<Self>) {
        let Some(entry) = self.exts.get_mut(ext) else { return };
        // Errors can have words of the script in them, so that there is no end of different ones.
        if entry.notes.len() >= MAX_LOGS {
            entry.notes.clear();
        }
        if entry.notes.insert((asked.to_owned(), text.clone())) {
            self.push_log(ext, level, format!("{asked}: {text}"));
            cx.notify();
        }
    }

    fn decorations_changed(&self, ext: &str, cx: &mut Context<Self>) {
        if self.exts.get(ext).is_some_and(ExtEntry::may_decorate) {
            cx.emit(ExtHostEvent::DecorationsChanged);
        }
    }

    /// Takes which file is in front and in which folder, and tells the extensions if it is another one.
    pub fn set_active_file(&mut self, active: Option<(String, String)>) {
        if active != self.active_file {
            self.active_file = active;
            let active = self.active_editor();
            self.tell("editor.changed", active);
        }
    }

    /// Something in the open folder may have changed.
    pub fn files_changed(&self) {
        self.tell("files.changed", Value::Null);
    }

    /// The answer to `editor.active`: `{ path, language }` or null.
    fn active_editor(&self) -> Value {
        let active = self.active_file.as_ref().filter(|(folder, _)| self.folder.as_ref() == Some(folder));
        active.map_or(Value::Null, |(_, path)| {
            json!({ "path": path, "language": language_of(path) })
        })
    }

    fn tell(&self, name: &str, data: Value) {
        // One that is starting may have asked already, and would miss the change.
        let runs = self.exts.values().any(|entry| matches!(entry.state, ExtState::Starting | ExtState::Running));
        if let Some(api) = self.api.as_ref().filter(|_| runs) {
            api.event(name, data);
        }
    }

    /// Explicitly restarts an extension (user pressed "Restart"); clears the auto-start block.
    pub fn restart(&mut self, ext: &str, cx: &mut Context<Self>) {
        let Some(entry) = self.exts.get_mut(ext) else { return };
        if matches!(entry.state, ExtState::Starting | ExtState::Running)
            && let Some(api) = &self.api
        {
            api.stop(ext);
        }
        entry.stops.clear();
        entry.auto_start_blocked = false;
        entry.state = ExtState::Idle;
        entry.servers.clear();
        // What the run before asked is of no use to the next one.
        self.cancel_dialogs_for(Some(ext), t!("The extension was restarted."), cx);
        for (k, page) in &mut self.pages {
            if k.ext == ext {
                page.generation += 1;
                page.in_flight = false;
                page.waiting = false;
                page.loading = false;
                page.throttle_task = None;
                page.error = None;
                page.stale = true;
            }
        }
        self.start_ext(ext, cx);
    }

    /// Manually retries loading one page (e.g. "Try again" button after a page error).
    pub fn retry_page(&mut self, ext: &str, view: &str, key: &str, cx: &mut Context<Self>) {
        let page_key = PageKey::tab(ext, view, key);
        if let Some(entry) = self.pages.get_mut(&page_key) {
            entry.error = None;
            entry.stale = true;
        }
        self.request_page(page_key, true, cx);
    }

    fn start_ext(&mut self, ext: &str, cx: &mut Context<Self>) {
        let Some(api) = self.api.clone() else {
            if let Some(entry) = self.exts.get_mut(ext) {
                entry.state = ExtState::Failed(t!("The extension host isn't connected.").into());
                for pending in entry.pending_commands.drain(..) {
                    pending.done.send(Err(t!("The extension host isn't connected.").into()));
                }
                cx.notify();
            }
            return;
        };
        let Some(entry) = self.exts.get_mut(ext) else { return };
        if matches!(entry.state, ExtState::Starting | ExtState::Running) {
            return;
        }
        entry.run_gen += 1;
        entry.retry = None;
        entry.start_seq = self.log_seq;
        entry.notes.clear();
        let run_gen = entry.run_gen;
        let main = entry.contrib.code.main.clone();
        let ext_id = ext.to_owned();
        let folder = self.folder.clone();
        entry.state = ExtState::Starting;
        cx.notify();

        let fut = api.start(ext_id.clone(), main, folder);
        cx.spawn(async move |this, cx| {
            let result = fut.await;
            let _ = this.update(cx, |this, cx| {
                let Some(entry) = this.exts.get_mut(&ext_id) else { return };
                if entry.run_gen != run_gen {
                    return;
                }
                if let Err(error) = result {
                    entry.state = ExtState::Failed(error.clone());
                    entry.servers.clear();
                    for pending in entry.pending_commands.drain(..) {
                        pending.done.send(Err(error.clone()));
                    }
                    this.log_failure(&ext_id, error);
                    this.decorations_changed(&ext_id, cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    // ---- settings ----

    /// The settings of an enabled extension, as its manifest lists them.
    pub fn setting_specs(&self, ext: &str) -> &[SettingSpec] {
        self.exts.get(ext).map_or(&[], |entry| &entry.contrib.settings)
    }

    /// What a setting is now, or will be once it is saved. Nothing until the values were read.
    pub fn setting(&self, ext: &str, id: &str) -> Option<&Value> {
        let settings = self.settings.get(ext)?;
        let saved = settings.values.as_ref()?.get(id);
        let new = settings.saves.get(id).and_then(|save| save.next.as_ref().or(save.sent.as_ref()));
        new.map(|new| &new.value).or(saved)
    }

    /// Why the values couldn't be read.
    pub fn settings_error(&self, ext: &str) -> Option<&str> {
        self.settings.get(ext)?.error.as_deref()
    }

    /// Reads the values, unless they are known. After a failure it tries again.
    pub fn load_settings(&mut self, ext: &str, cx: &mut Context<Self>) {
        if self.exts.contains_key(ext) && !self.settings.get(ext).is_some_and(|settings| settings.loading || settings.values.is_some()) {
            self.read_settings(ext, cx);
        }
    }

    fn read_settings(&mut self, ext: &str, cx: &mut Context<Self>) {
        let Some(api) = self.api.clone() else { return };
        let settings = self.settings.entry(ext.to_owned()).or_default();
        settings.loading = true;
        settings.read += 1;
        let (read, ext, reply) = (settings.read, ext.to_owned(), api.settings(ext));
        cx.spawn(async move |this, cx| {
            let result = reply.await;
            let _ = this.update(cx, |this, cx| {
                let Some(settings) = this.settings.get_mut(&ext).filter(|settings| settings.read == read) else { return };
                settings.loading = false;
                settings.error = None;
                match result {
                    Ok(values) => settings.values = Some(values),
                    Err(error) => settings.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Another version may have other settings: those known stay as far as they fit, until all are read again.
    fn settings_updated(&mut self, ext: &str, cx: &mut Context<Self>) {
        let (Some(entry), Some(settings)) = (self.exts.get(ext), self.settings.get_mut(ext)) else { return };
        if let Some(values) = &mut settings.values {
            *values = resolve(&entry.contrib.settings, values);
        }
        self.read_settings(ext, cx);
    }

    /// Changes a setting, `None` to its default. One is saved at a time, and of those that came meanwhile only the last.
    /// It goes on when the page is closed.
    pub fn set_setting(&mut self, ext: &str, id: &str, value: Option<Value>, cx: &mut Context<Self>) {
        let Some(spec) = self.setting_specs(ext).iter().find(|spec| spec.id == id) else { return };
        let next = Some(NewValue { value: value.clone().unwrap_or_else(|| spec.default()), send: value });
        let saves = &mut self.settings.entry(ext.to_owned()).or_default().saves;
        cx.notify();
        if let Some(save) = saves.get_mut(id) {
            save.next = next;
            return;
        }
        saves.insert(id.to_owned(), Save { next, ..Save::default() });
        let (ext, id) = (ext.to_owned(), id.to_owned());
        cx.spawn(async move |this, cx| {
            while let Ok(Some(reply)) = this.update(cx, |this, _| this.send_setting(&ext, &id)) {
                let gap = cx.background_executor().timer(SETTING_GAP);
                let result = reply.await;
                if this.update(cx, |this, cx| this.setting_saved(&ext, &id, result, cx)).is_err() {
                    return;
                }
                gap.await;
            }
        })
        .detach();
    }

    /// Sends the newest value of a setting, or ends its saving if there is none.
    fn send_setting(&mut self, ext: &str, id: &str) -> Option<Reply<Result<(), String>>> {
        let saves = &mut self.settings.get_mut(ext)?.saves;
        let save = saves.get_mut(id)?;
        let Some(new) = save.next.take() else {
            saves.remove(id);
            return None;
        };
        let reply = match &self.api {
            Some(api) => api.set_setting(ext, id, new.send.clone()),
            None => Box::pin(std::future::ready(Err(t!("The extension host isn't connected.").to_owned()))),
        };
        save.told = false;
        save.sent = Some(new);
        Some(reply)
    }

    fn setting_saved(&mut self, ext: &str, id: &str, result: Result<(), String>, cx: &mut Context<Self>) {
        let Some(settings) = self.settings.get_mut(ext) else { return };
        let Some(save) = settings.saves.get_mut(id) else { return };
        let (sent, told, newer) = (save.sent.take(), save.told, save.next.is_some());
        match result {
            Ok(()) => {
                // The event with it can come later. Until then it would look like the old value.
                if let (Some(sent), Some(values), false) = (sent, &mut settings.values, told) {
                    values.insert(id.to_owned(), sent.value);
                }
            }
            Err(error) => {
                if !newer && let Some(spec) = self.setting_specs(ext).iter().find(|spec| spec.id == id) {
                    let title = baton_i18n::data_text("extension", &spec.title);
                    let text = t!("Couldn't save “{title}”: {error}", title, error);
                    cx.emit(ExtHostEvent::Toast { ext: ext.to_owned(), text, tone: Tone::Danger });
                }
            }
        }
        cx.notify();
    }

    /// The user or the script changed a setting. What it shows may depend on that, so that it is asked for all of it.
    fn settings_changed(&mut self, ext: &str, values: Map<String, Value>, cx: &mut Context<Self>) {
        let Some(entry) = self.exts.get_mut(ext) else { return };
        for spec in &entry.contrib.decorations {
            *entry.refreshes.entry(spec.id.clone()).or_default() += 1;
        }
        let views: Vec<String> = entry.contrib.views.iter().map(|view| view.id.clone()).collect();
        let settings = self.settings.entry(ext.to_owned()).or_default();
        for (id, save) in &mut settings.saves {
            save.told |= save.sent.as_ref().is_some_and(|sent| values.get(id) == Some(&sent.value));
        }
        settings.values = Some(values);
        settings.error = None;
        settings.loading = false;
        settings.read += 1;
        for view in views {
            self.refresh_view(ext, &view, None, cx);
        }
        self.decorations_changed(ext, cx);
        cx.notify();
    }

    /// Requests a page from its extension, applying visibility, lazy-start, in-flight+waiting=1, and 100 ms throttle.
    fn request_page(&mut self, key: PageKey, allow_auto_start: bool, cx: &mut Context<Self>) {
        if self.view_spec(&key.ext, &key.view).is_none() {
            return;
        }
        if !self.visible.contains(&key) {
            self.pages.entry(key).or_default().stale = true;
            return;
        }
        let state = self.state(&key.ext);
        let blocked = self.auto_start_blocked(&key.ext);
        match state {
            ExtState::Idle => {
                self.pages.entry(key.clone()).or_default().stale = true;
                if allow_auto_start && !blocked {
                    self.start_ext(&key.ext, cx);
                }
                return;
            }
            ExtState::Starting => {
                self.pages.entry(key).or_default().stale = true;
                return;
            }
            ExtState::Failed(_) => {
                if allow_auto_start && !blocked {
                    self.pages.entry(key.clone()).or_default().stale = true;
                    self.start_ext(&key.ext, cx);
                }
                return;
            }
            ExtState::Running => {}
        }

        let Some(api) = self.api.clone() else { return };
        let run_gen = self.exts.get(&key.ext).map_or(0, |e| e.run_gen);
        let folder_gen = self.folder_gen;
        let now = self.now();

        let entry = self.pages.entry(key.clone()).or_default();
        if entry.in_flight {
            // At most one waiting request per page.
            entry.waiting = true;
            return;
        }
        if let Some(last) = entry.last_requested {
            let elapsed = now.saturating_duration_since(last);
            if elapsed < REFRESH_MIN_GAP {
                entry.waiting = true;
                if entry.throttle_task.is_none() {
                    let wait = REFRESH_MIN_GAP - elapsed;
                    let key_for_task = key.clone();
                    entry.throttle_task = Some(cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(wait).await;
                        let _ = this.update(cx, |this, cx| {
                            if let Some(entry) = this.pages.get_mut(&key_for_task) {
                                entry.throttle_task = None;
                                if entry.waiting {
                                    entry.waiting = false;
                                    this.request_page(key_for_task, false, cx);
                                }
                            }
                        });
                    }));
                }
                return;
            }
        }

        entry.in_flight = true;
        entry.waiting = false;
        entry.loading = true;
        entry.stale = false;
        entry.last_requested = Some(now);
        let page_gen = entry.generation;
        let params = entry.params.clone();
        cx.notify();

        let call = Call::View { view: key.view.clone(), key: key.key.clone(), params };
        let fut = api.call(&key.ext, call);
        cx.spawn(async move |this, cx| {
            let raw = fut.await;
            let parsed = match raw {
                Ok(value) => {
                    let read = cx.background_spawn(async move { Page::read(value) }).await;
                    read.map_err(|error| (t!("The page isn't in the right format: {error}", error), true))
                }
                // What the function threw was logged by the helper.
                Err(error) => Err((error, false)),
            };
            let _ = this.update(cx, |this, cx| {
                // Drop late pages from an old folder, stopped run, or invalidated page.
                if this.folder_gen != folder_gen {
                    return;
                }
                let still_running = this
                    .exts
                    .get(&key.ext)
                    .is_some_and(|ext| ext.run_gen == run_gen && ext.state == ExtState::Running);
                if !still_running {
                    return;
                }
                let Some(entry) = this.pages.get_mut(&key) else { return };
                if entry.generation != page_gen {
                    return;
                }
                entry.in_flight = false;
                entry.loading = false;
                let mut log = None;
                match parsed {
                    Ok(page) => {
                        entry.set_page(page);
                        entry.error = None;
                    }
                    Err((error, unlogged)) => {
                        // Once, not for every refresh.
                        log = (unlogged && entry.error.as_ref() != Some(&error)).then(|| error.clone());
                        entry.error = Some(error);
                    }
                }
                let again = std::mem::take(&mut entry.waiting);
                if let Some(error) = log {
                    this.push_log(&key.ext, Level::Error, format!("{}: {error}", key.view));
                }
                cx.notify();
                if again && this.visible.contains(&key) {
                    this.request_page(key, false, cx);
                }
            });
        })
        .detach();
    }

    /// The value of a field or a code with an id.
    pub fn value(&self, page: &PageKey, id: &str) -> Option<&Value> {
        self.pages.get(page)?.values.get(id)
    }

    /// Takes what the user typed or chose; for one that is no longer in the page nothing. Doesn't redraw: the view
    /// that changed it shows it already.
    pub fn set_value(&mut self, page: &PageKey, id: &str, value: Value) {
        if let Some(now) = self.pages.get_mut(page).and_then(|entry| entry.values.get_mut(id)) {
            *now = value;
        }
    }

    /// See [`crate::ext_part::Part::add_code`].
    pub fn add_code(&mut self, page: &PageKey, id: &str, editor: WeakEntity<EditorState>) {
        self.codes.retain(|(_, _, editor)| editor.upgrade().is_some());
        self.codes.push((page.clone(), id.to_owned(), editor));
    }

    fn page_command(&self, page: &PageKey, invoke: &Invoke, edit: Option<CellEdit>, cx: &App) -> PendingCommand {
        let values = self.pages.get(page).map(|entry| entry.values.clone()).unwrap_or_default();
        let selection = |(at, id, editor): &(PageKey, String, WeakEntity<EditorState>)| {
            let value = values.get(id).filter(|_| at == page)?.as_str()?;
            Some((id.clone(), ext_code::selection(editor.upgrade()?.read(cx), value)))
        };
        let selections = self.codes.iter().filter_map(selection).collect();
        PendingCommand {
            command: invoke.command.clone(),
            args: invoke.args.clone(),
            values,
            selections,
            edit,
            done: OneShot::new(),
        }
    }

    /// Runs what was clicked in `page` with the values of its fields and what is selected in its codes, unless it still runs. `place` tells apart
    /// what can be clicked in the page.
    pub fn run_in_page(&mut self, page: &PageKey, place: &str, invoke: &Invoke, cx: &mut Context<Self>) {
        let button = page_button(page, place);
        if !self.running_buttons.insert(button.clone()) {
            return;
        }
        cx.notify();
        let cmd = self.page_command(page, invoke, None, cx);
        let task = self.run_with_values(&page.ext, cmd, true, cx);
        cx.spawn(async move |this, cx| {
            let _ = task.await;
            let _ = this.update(cx, |this, cx| {
                this.running_buttons.remove(&button);
                cx.notify();
            });
        })
        .detach();
    }

    /// Runs a table's `edit` command with the page's values, code selections and `edit`. Several may run at once; the table
    /// itself keeps a cell from being edited while its command runs. A failure shows the usual error toast.
    pub fn run_edit_in_page(&mut self, page: &PageKey, invoke: &Invoke, edit: CellEdit, cx: &mut Context<Self>) -> Task<Result<Value, String>> {
        let command = self.page_command(page, invoke, Some(edit), cx);
        self.run_with_values(&page.ext, command, true, cx)
    }

    pub fn runs_in_page(&self, page: &PageKey, place: &str) -> bool {
        self.running_buttons.contains(&page_button(page, place))
    }

    /// Runs a command on an extension, starting it lazily if needed.
    /// If `toast_on_error` is true, failures emit a prefixed toast automatically.
    pub fn run_command(
        &mut self,
        ext: &str,
        command: &str,
        args: Value,
        toast_on_error: bool,
        cx: &mut Context<Self>,
    ) -> Task<Result<Value, String>> {
        let (command, values, selections, done) = (command.to_owned(), Map::new(), BTreeMap::new(), OneShot::new());
        self.run_with_values(ext, PendingCommand { command, args, values, selections, edit: None, done }, toast_on_error, cx)
    }

    fn run_with_values(
        &mut self,
        ext: &str,
        command: PendingCommand,
        toast_on_error: bool,
        cx: &mut Context<Self>,
    ) -> Task<Result<Value, String>> {
        let Some(entry) = self.exts.get_mut(ext) else {
            return Task::ready(Err(t!("Couldn't find the extension.").into()));
        };
        let ext_id = ext.to_owned();
        let ext_name = entry.name.clone();
        if entry.auto_start_blocked && matches!(entry.state, ExtState::Failed(_)) {
            let err = t!("Automatic start is off because the extension kept stopping. Restart it from its view.").to_owned();
            if toast_on_error {
                cx.emit(ExtHostEvent::Toast { ext: ext_id, text: format!("{ext_name}: {err}"), tone: Tone::Danger });
            }
            return Task::ready(Err(err));
        }

        let done = command.done.clone();
        match entry.state {
            ExtState::Running => {
                self.dispatch_command(ext, command, cx);
            }
            ExtState::Idle | ExtState::Failed(_) => {
                entry.pending_commands.push(command);
                self.start_ext(ext, cx);
            }
            ExtState::Starting => {
                entry.pending_commands.push(command);
            }
        }

        cx.spawn(async move |this, cx| {
            let result = done.await;
            if let Err(err) = &result
                && toast_on_error
            {
                let text = format!("{ext_name}: {err}");
                let _ = this.update(cx, |_, cx| {
                    cx.emit(ExtHostEvent::Toast { ext: ext_id, text, tone: Tone::Danger });
                });
            }
            result
        })
    }

    fn dispatch_command(
        &self,
        ext: &str,
        PendingCommand { command, args, values, selections, edit, done }: PendingCommand,
        cx: &mut Context<Self>,
    ) {
        let Some(api) = self.api.clone() else {
            done.send(Err(t!("The extension host isn't connected.").into()));
            return;
        };
        let fut = api.call(ext, Call::Command { command, args, values, selections, edit });
        cx.spawn(async move |_, _| {
            done.send(fut.await);
        })
        .detach();
    }

    /// Opens an extension's own tab view (used by `Row.open` and `views.open`).
    pub fn open_own_view(&mut self, ext: &str, open: OpenView, cx: &mut Context<Self>) -> Result<(), String> {
        if self.folder.is_none() {
            return Err(t!("No folder is open.").into());
        }
        let Some(spec) = self.view_spec(ext, &open.view) else {
            return Err(t!("This view doesn't belong to this extension.").into());
        };
        if spec.place != Place::Tab {
            return Err(t!("This view can't be opened in a tab.").into());
        }
        if open.key.len() > MAX_KEY_LEN || open.key.contains('\0') {
            return Err(t!("The tab key isn't valid.").into());
        }
        let page_key = PageKey::tab(ext, &open.view, &open.key);
        let entry = self.pages.entry(page_key.clone()).or_default();
        let params_changed = entry.params != open.params;
        entry.params = open.params;
        if let Some(title) = open.title {
            entry.open_title = Some(cut_line(&title));
        }
        if params_changed || entry.page.is_none() {
            entry.stale = true;
        }
        let already_visible = self.visible.contains(&page_key);
        cx.emit(ExtHostEvent::OpenView {
            ext: ext.to_owned(),
            view: open.view,
            key: open.key,
        });
        if already_visible && params_changed {
            self.request_page(page_key, true, cx);
        }
        cx.notify();
        Ok(())
    }

    /// Opens a workspace-relative file after validating it through `Work` (used by `Row.open`).
    pub fn open_workspace_file(&mut self, ext: &str, path: String, line: Option<u32>, cx: &mut Context<Self>) {
        let ext_id = ext.to_owned();
        let ext_name = self.ext_name(ext).unwrap_or(ext).to_owned();
        let Some(folder) = self.folder.clone() else {
            cx.emit(ExtHostEvent::Toast {
                ext: ext_id,
                text: t!("{ext_name}: No folder is open.", ext_name),
                tone: Tone::Danger,
            });
            return;
        };
        let check = self.work.stat_files(&folder, std::slice::from_ref(&path));
        cx.spawn(async move |this, cx| {
            let res = check.await;
            let _ = this.update(cx, |this, cx| {
                if this.folder.as_deref() != Some(folder.as_str()) {
                    return;
                }
                match res {
                    Ok(times) if times.first().copied().flatten().is_some() => {
                        cx.emit(ExtHostEvent::OpenFile { folder, path, line });
                    }
                    Ok(_) => {
                        cx.emit(ExtHostEvent::Toast {
                            ext: ext_id,
                            text: t!("{ext_name}: Couldn't find the file: {path}", ext_name, path),
                            tone: Tone::Danger,
                        });
                    }
                    Err(err) => {
                        cx.emit(ExtHostEvent::Toast {
                            ext: ext_id,
                            text: format!("{ext_name}: {}", err.message),
                            tone: Tone::Danger,
                        });
                    }
                }
            });
        })
        .detach();
    }

    /// Handles one event from the helper process (also called directly in tests).
    pub fn on_event(&mut self, event: ExtEvent, cx: &mut Context<Self>) {
        match event {
            ExtEvent::Started { ext } => {
                let pending = {
                    // Told late, one that was stopped meanwhile doesn't run.
                    let Some(entry) = self.exts.get_mut(&ext).filter(|entry| entry.state != ExtState::Idle) else { return };
                    entry.state = ExtState::Running;
                    std::mem::take(&mut entry.pending_commands)
                };
                for cmd in pending {
                    self.dispatch_command(&ext, cmd, cx);
                }
                let visible: Vec<PageKey> = self.visible.iter().filter(|k| k.ext == ext).cloned().collect();
                for key in visible {
                    self.request_page(key, false, cx);
                }
                self.decorations_changed(&ext, cx);
                cx.notify();
            }
            ExtEvent::Stopped { ext, error } => {
                let now = self.now();
                let Some(entry) = self.exts.get_mut(&ext) else { return };
                entry.run_gen += 1;
                while entry.stops.front().is_some_and(|t| now.saturating_duration_since(*t) > CRASH_WINDOW) {
                    entry.stops.pop_front();
                }
                entry.stops.push_back(now);
                if entry.stops.len() >= MAX_CRASHES {
                    entry.auto_start_blocked = true;
                }
                entry.retry = (self.background_allowed && entry.sig.allowed.background && !entry.auto_start_blocked).then(|| {
                    let ext = ext.clone();
                    cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(BACKGROUND_RETRY).await;
                        let _ = this.update(cx, |this, cx| {
                            if this.background {
                                this.start_ext(&ext, cx);
                            }
                        });
                    })
                });
                let msg = if error.trim().is_empty() { t!("The extension stopped unexpectedly.").to_owned() } else { error };
                entry.state = ExtState::Failed(msg.clone());
                entry.servers.clear();
                for pending in entry.pending_commands.drain(..) {
                    pending.done.send(Err(msg.clone()));
                }
                for (k, page) in &mut self.pages {
                    if k.ext == ext {
                        page.generation += 1;
                        page.in_flight = false;
                        page.waiting = false;
                        page.loading = false;
                        page.throttle_task = None;
                        // It may run again before a hidden one is shown, which then has to be asked for anew.
                        page.stale = true;
                    }
                }
                self.log_failure(&ext, msg);
                self.cancel_dialogs_for(Some(&ext), t!("The extension stopped."), cx);
                self.decorations_changed(&ext, cx);
                cx.notify();
            }
            ExtEvent::Request { id, ext, method, params } => {
                self.on_request(id, ext, method, params, cx);
            }
            ExtEvent::Ask { id, ext, ask } => self.on_ask(id, ext, ask, cx),
            ExtEvent::Servers { ext, ports } => {
                // One told late, after the run has ended, is of no use.
                let runs = |entry: &&mut ExtEntry| matches!(entry.state, ExtState::Starting | ExtState::Running);
                if let Some(entry) = self.exts.get_mut(&ext).filter(runs)
                    && entry.servers != ports
                {
                    entry.servers = ports;
                    cx.notify();
                }
            }
            ExtEvent::Settings { ext, values } => self.settings_changed(&ext, values, cx),
            ExtEvent::Log { ext, level, text } => {
                self.push_log(&ext, level, text);
                cx.notify();
            }
        }
    }

    /// A failed start is told up to three times: logged by the helper with its place, as the answer to the
    /// start, and as the end of the extension. The first is enough.
    fn log_failure(&mut self, ext: &str, error: String) {
        let started = self.exts.get(ext).map_or(0, |entry| entry.start_seq);
        let last = self.logs.get(ext).and_then(VecDeque::back).filter(|last| last.seq > started);
        if !last.is_some_and(|last| last.level == Level::Error && last.text.contains(error.trim())) {
            self.push_log(ext, Level::Error, error);
        }
    }

    fn push_log(&mut self, ext: &str, level: Level, text: String) {
        self.push_entry(ext, level, cut_log(&text).into(), false);
    }

    fn push_entry(&mut self, ext: &str, level: Level, text: SharedString, divider: bool) {
        self.log_seq += 1;
        let buf = self.logs.entry(ext.to_owned()).or_default();
        while buf.len() >= MAX_LOGS {
            buf.pop_front();
        }
        buf.push_back(LogEntry { seq: self.log_seq, time: now_hms(), level, text, divider });
    }

    fn reply_once(&mut self, id: u64, result: Result<Value, String>) {
        if self.pending_requests.remove(&id)
            && let Some(api) = &self.api
        {
            api.reply(id, result);
        }
    }

    fn answer_once(&mut self, id: u64, answer: Answer) {
        if self.pending_asks.remove(&id)
            && let Some(api) = &self.api
        {
            api.answer(id, answer);
        }
    }

    /// What Baton itself has to ask for an extension. Anything but an answer of the user denies.
    fn on_ask(&mut self, id: u64, ext: String, ask: Ask, cx: &mut Context<Self>) {
        self.pending_asks.insert(id);
        let now = self.now();
        let runs = |entry: &&mut ExtEntry| matches!(entry.state, ExtState::Starting | ExtState::Running);
        let Some(entry) = self.exts.get_mut(&ext).filter(runs) else { return self.answer_once(id, Answer::Deny) };
        let (ext_name, readable) = (one_line(&entry.name, MAX_QUESTION_NAME), entry.sig.allowed.secrets_read);
        let kind = match ask {
            Ask::Key { new } => {
                self.key_waiting.push((id, ext));
                return self.look_up_key(new, cx);
            }
            Ask::Origin { origin, private } => ExtDialogKind::Origin { origin, private },
            Ask::Secret { name, title, origin } => {
                let title = if title.trim().is_empty() { name } else { title };
                ExtDialogKind::Secret { title: one_line(&title, MAX_QUESTION_TITLE), origin, readable }
            }
            Ask::SaveFile { name } => ExtDialogKind::SaveFile { name: one_line(&name, MAX_QUESTION_TITLE) },
            Ask::OpenFile { write, create } => ExtDialogKind::OpenFile { write, create },
            Ask::PemFile => ExtDialogKind::PemFile,
        };
        // They have their own count, so that the extension's dialogs can't use it up.
        if !take_slot(&mut entry.question_times, now, OPEN_WINDOW, MAX_OPENS) {
            self.push_log(&ext, Level::Warn, t!("Denied: it asked for permission or a password too often.").into());
            cx.notify();
            return self.answer_once(id, Answer::Deny);
        }
        self.enqueue_dialog(ExtDialogRequest { request_id: id, ext_id: ext, ext_name, kind }, cx);
    }

    /// Finds the key for all in `key_waiting`, unless that is being done already.
    fn look_up_key(&mut self, new: Key, cx: &mut Context<Self>) {
        if self.key_lookup {
            return;
        }
        self.key_lookup = true;
        let keys = self.keys.clone();
        cx.spawn(async move |this, cx| {
            let found = ext_keys::read_or_save(&*keys, new, cx).await;
            if let Err(error) = &found {
                eprintln!("Couldn't use the key that locks extension passwords: {error}");
            }
            let _ = this.update(cx, |this, _| {
                this.key_lookup = false;
                for (id, _) in std::mem::take(&mut this.key_waiting) {
                    this.answer_once(id, found.as_ref().map_or(Answer::Deny, |key| Answer::Key(key.clone())));
                }
            });
        })
        .detach();
    }

    fn on_request(&mut self, id: u64, ext: String, method: String, params: Value, cx: &mut Context<Self>) {
        self.pending_requests.insert(id);
        let Some(ext_name) = self.exts.get(&ext).map(|entry| entry.name.clone()) else {
            self.reply_once(id, Err(t!("Unknown extension.").into()));
            return;
        };

        if matches!(method.as_str(), "views.open" | "editor.open" | "ui.confirm" | "ui.input" | "ui.openUrl") {
            let now = self.now();
            let entry = self.exts.get_mut(&ext);
            if !entry.is_some_and(|entry| take_slot(&mut entry.open_times, now, OPEN_WINDOW, MAX_OPENS)) {
                self.reply_once(id, Err(t!("It opened tabs or windows too often.").into()));
                return;
            }
        }

        match method.as_str() {
            "views.refresh" => {
                #[derive(Deserialize)]
                struct Params {
                    view: String,
                    #[serde(default)]
                    key: Option<String>,
                }
                let Ok(p) = serde_json::from_value::<Params>(params) else {
                    self.reply_once(id, Err(t!("The arguments of views.refresh aren't valid.").into()));
                    return;
                };
                if self.view_spec(&ext, &p.view).is_none() {
                    self.reply_once(id, Err(t!("This view doesn't belong to this extension.").into()));
                    return;
                }
                self.refresh_view(&ext, &p.view, p.key.as_deref(), cx);
                self.reply_once(id, Ok(Value::Null));
            }
            "editor.decorations.refresh" => {
                #[derive(Deserialize)]
                struct Params {
                    #[serde(default)]
                    id: Option<String>,
                }
                let Ok(p) = serde_json::from_value::<Params>(params) else {
                    self.reply_once(id, Err(t!("The arguments of editor.decorations.refresh aren't valid.").into()));
                    return;
                };
                let Some(entry) = self.exts.get_mut(&ext) else { return };
                let all = entry.contrib.decorations.iter().map(|spec| &spec.id);
                let asked: Vec<String> = all.filter(|one| p.id.as_ref().is_none_or(|id| id == *one)).cloned().collect();
                if asked.is_empty() && p.id.is_some() {
                    self.reply_once(id, Err(t!("These decorations don't belong to this extension.").into()));
                    return;
                }
                for one in asked {
                    *entry.refreshes.entry(one).or_default() += 1;
                }
                self.decorations_changed(&ext, cx);
                self.reply_once(id, Ok(Value::Null));
            }
            "views.open" => {
                let Ok(open) = serde_json::from_value::<OpenView>(params) else {
                    self.reply_once(id, Err(t!("The arguments of views.open aren't valid.").into()));
                    return;
                };
                let res = self.open_own_view(&ext, open, cx).map(|()| Value::Null);
                self.reply_once(id, res);
            }
            "ui.toast" => {
                #[derive(Deserialize)]
                struct Params {
                    text: String,
                    #[serde(default)]
                    tone: Option<String>,
                }
                let Ok(p) = serde_json::from_value::<Params>(params) else {
                    self.reply_once(id, Err(t!("The arguments of ui.toast aren't valid.").into()));
                    return;
                };
                let now = self.now();
                let entry = self.exts.get_mut(&ext);
                if !entry.is_some_and(|entry| take_slot(&mut entry.toast_times, now, TOAST_WINDOW, MAX_TOASTS)) {
                    // Left out quietly: the command that ends with it has done its work.
                    let text = t!("Didn't show a notification because they were sent too often: {text}", text = cut_line(&p.text));
                    self.push_log(&ext, Level::Warn, text);
                    self.reply_once(id, Ok(Value::Null));
                    return;
                }
                let tone = parse_tone(p.tone.as_deref());
                let text = format!("{ext_name}: {}", cut_line(&p.text));
                cx.emit(ExtHostEvent::Toast { ext, text, tone });
                self.reply_once(id, Ok(Value::Null));
            }
            "ui.confirm" => {
                if self.folder.is_none() {
                    self.reply_once(id, Err(t!("No folder is open.").into()));
                    return;
                }
                #[derive(Deserialize)]
                struct Params {
                    title: String,
                    #[serde(default)]
                    text: Option<String>,
                    #[serde(default)]
                    ok: Option<String>,
                    #[serde(default)]
                    danger: bool,
                }
                let Ok(p) = serde_json::from_value::<Params>(params) else {
                    self.reply_once(id, Err(t!("The arguments of ui.confirm aren't valid.").into()));
                    return;
                };
                self.enqueue_dialog(
                    ExtDialogRequest {
                        request_id: id,
                        ext_id: ext,
                        ext_name,
                        kind: ExtDialogKind::Confirm {
                            title: cut_line(&p.title),
                            text: p.text.map(|t| cut_text(&t)),
                            ok: p.ok.map(|o| cut_line(&o)),
                            danger: p.danger,
                        },
                    },
                    cx,
                );
            }
            "ui.input" => {
                if self.folder.is_none() {
                    self.reply_once(id, Err(t!("No folder is open.").into()));
                    return;
                }
                #[derive(Deserialize)]
                struct Params {
                    title: String,
                    #[serde(default)]
                    value: Option<String>,
                    #[serde(default)]
                    placeholder: Option<String>,
                }
                let Ok(p) = serde_json::from_value::<Params>(params) else {
                    self.reply_once(id, Err(t!("The arguments of ui.input aren't valid.").into()));
                    return;
                };
                self.enqueue_dialog(
                    ExtDialogRequest {
                        request_id: id,
                        ext_id: ext,
                        ext_name,
                        kind: ExtDialogKind::Input {
                            title: cut_line(&p.title),
                            value: p.value.map(|v| cut_line(&v)),
                            placeholder: p.placeholder.map(|v| cut_line(&v)),
                        },
                    },
                    cx,
                );
            }
            "ui.openUrl" => {
                #[derive(Deserialize)]
                struct Params {
                    url: String,
                }
                let Ok(p) = serde_json::from_value::<Params>(params) else {
                    self.reply_once(id, Err(t!("The arguments of ui.openUrl aren't valid.").into()));
                    return;
                };
                let url = match web_url(&p.url) {
                    Ok(url) => url,
                    Err(error) => return self.reply_once(id, Err(error.into())),
                };
                if is_own_server(&url, self.servers(&ext)) {
                    cx.open_url(url.as_str());
                    self.reply_once(id, Ok(Value::Bool(true)));
                    return;
                }
                // Asked each time: an address can carry data out.
                let ext_name = one_line(&ext_name, MAX_QUESTION_NAME);
                let kind = ExtDialogKind::OpenUrl { url: url.into() };
                self.enqueue_dialog(ExtDialogRequest { request_id: id, ext_id: ext, ext_name, kind }, cx);
            }
            "editor.active" => self.reply_once(id, Ok(self.active_editor())),
            "editor.open" => {
                let Some(folder) = self.folder.clone() else {
                    self.reply_once(id, Err(t!("No folder is open.").into()));
                    return;
                };
                #[derive(Deserialize)]
                struct Params {
                    path: String,
                    #[serde(default)]
                    line: Option<u32>,
                }
                let Ok(p) = serde_json::from_value::<Params>(params) else {
                    self.reply_once(id, Err(t!("The arguments of editor.open aren't valid.").into()));
                    return;
                };
                let run_gen = self.exts.get(&ext).map_or(0, |e| e.run_gen);
                let path = p.path;
                let line = p.line;
                let check = self.work.stat_files(&folder, std::slice::from_ref(&path));
                cx.spawn(async move |this, cx| {
                    let res = check.await;
                    let _ = this.update(cx, |this, cx| {
                        let valid_context = this.folder.as_deref() == Some(folder.as_str())
                            && this.exts.get(&ext).is_some_and(|e| e.run_gen == run_gen);
                        if !valid_context {
                            this.reply_once(id, Err(t!("The open folder changed or the extension stopped.").into()));
                            return;
                        }
                        match res {
                            Ok(times) if times.first().copied().flatten().is_some() => {
                                cx.emit(ExtHostEvent::OpenFile { folder, path, line });
                                this.reply_once(id, Ok(Value::Null));
                            }
                            Ok(_) => this.reply_once(id, Err(t!("Couldn't find the file.").into())),
                            Err(err) => this.reply_once(id, Err(err.message)),
                        }
                    });
                })
                .detach();
            }
            _ => {
                self.reply_once(id, Err(t!("Unsupported request: {method}", method)));
            }
        }
    }

    fn refresh_view(&mut self, ext: &str, view: &str, key: Option<&str>, cx: &mut Context<Self>) {
        let targets: Vec<PageKey> = match key {
            Some(key) => vec![PageKey::tab(ext, view, key)],
            None => {
                let mut set: HashSet<PageKey> = self
                    .pages
                    .keys()
                    .chain(&self.visible)
                    .filter(|k| k.ext == ext && k.view == view)
                    .cloned()
                    .collect();
                if self.view_spec(ext, view).is_some_and(|spec| spec.place == Place::Side) {
                    set.insert(PageKey::side(ext, view));
                }
                set.into_iter().collect()
            }
        };
        for target in targets {
            if self.visible.contains(&target) {
                self.request_page(target, false, cx);
            } else if let Some(entry) = self.pages.get_mut(&target) {
                // One never shown is asked for anyway when it is.
                entry.stale = true;
            }
        }
    }

    fn enqueue_dialog(&mut self, req: ExtDialogRequest, cx: &mut Context<Self>) {
        if self.active_dialog.is_none() {
            self.active_dialog = Some(req.clone());
            cx.emit(ExtHostEvent::ShowDialog(req));
            return;
        }
        // Baton's own questions always get their turn, and don't take that of a dialog.
        let dialogs = self.dialog_queue.iter().filter(|waiting| !waiting.kind.is_question()).count();
        if !req.kind.is_question() && dialogs >= MAX_WAITING_DIALOGS {
            self.reply_once(req.request_id, Err(t!("Too many dialogs are waiting.").into()));
            return;
        }
        self.dialog_queue.push_back(req);
    }

    /// Called by the window when the user confirms, cancels, or closes an extension dialog.
    pub fn answer_dialog(&mut self, request_id: u64, result: Result<Value, String>, cx: &mut Context<Self>) {
        let Some(active) = self.active_dialog.take_if(|active| active.request_id == request_id) else { return };
        // Opened here, so that it is the address that was shown.
        if let ExtDialogKind::OpenUrl { url } = &active.kind
            && result == Ok(Value::Bool(true))
        {
            cx.open_url(url);
        }
        self.reply_once(request_id, result);
        self.show_next_dialog(cx);
    }

    /// The same for a question of Baton's own. Only the first answer counts, so that closing the dialog can always deny.
    pub fn answer_question(&mut self, request_id: u64, answer: Answer, cx: &mut Context<Self>) {
        let Some(active) = self.active_dialog.take_if(|active| active.request_id == request_id) else { return };
        let always = matches!(answer, Answer::Always);
        self.answer_once(request_id, answer);
        if always && let ExtDialogKind::Origin { origin, private } = active.kind {
            cx.emit(ExtHostEvent::OriginAllowed { ext: active.ext_id, origin, private });
        }
        self.show_next_dialog(cx);
    }

    /// Whether the dialog still waits for an answer.
    pub fn is_asking(&self, request_id: u64) -> bool {
        self.active_dialog.as_ref().is_some_and(|active| active.request_id == request_id)
    }

    fn show_next_dialog(&mut self, cx: &mut Context<Self>) {
        if let Some(next) = self.dialog_queue.pop_front() {
            self.active_dialog = Some(next.clone());
            cx.emit(ExtHostEvent::ShowDialog(next));
        }
    }

    /// The answer to one that is dropped.
    fn refuse(&mut self, req: &ExtDialogRequest, reason: &str) {
        if req.kind.is_question() {
            self.answer_once(req.request_id, Answer::Deny);
        } else {
            self.reply_once(req.request_id, Err(reason.to_owned()));
        }
    }

    /// Drops everything that waits for the user for an extension that stops; with `None` the dialogs of all of them,
    /// but not Baton's own questions, which have nothing to do with the open folder.
    fn cancel_dialogs_for(&mut self, ext: Option<&str>, reason: &str, cx: &mut Context<Self>) {
        let matches = |req: &ExtDialogRequest| ext.map_or(!req.kind.is_question(), |id| req.ext_id == id);
        if let Some(ext) = ext {
            let (dropped, kept) = std::mem::take(&mut self.key_waiting).into_iter().partition(|(_, of)| of == ext);
            self.key_waiting = kept;
            let dropped: Vec<(u64, String)> = dropped;
            for (id, _) in dropped {
                self.answer_once(id, Answer::Deny);
            }
        }
        let closed = self.active_dialog.take_if(|active| matches(active));
        if let Some(active) = &closed {
            cx.emit(ExtHostEvent::CloseDialog { request_id: active.request_id });
            self.refuse(active, reason);
        }
        let mut kept = VecDeque::new();
        while let Some(req) = self.dialog_queue.pop_front() {
            if matches(&req) {
                self.refuse(&req, reason);
            } else {
                kept.push_back(req);
            }
        }
        self.dialog_queue = kept;
        if closed.is_some() {
            self.show_next_dialog(cx);
        }
    }

    /// Stops all running extensions (on app shutdown).
    pub fn stop_all(&mut self, cx: &mut Context<Self>) {
        self.background = false;
        self.background_timer = None;
        let ids: Vec<String> = self.exts.keys().cloned().collect();
        for id in ids {
            self.stop_and_drop(&id, t!("The app has quit."), cx);
        }
    }

    /// Stops all running extensions and shuts down this window's helper process.
    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.stop_all(cx);
        self._events = None;
        if let Some(api) = self.api.take() {
            api.close();
        }
    }
}

/// Whether one more fits into the last `window`; counts it if so.
fn take_slot(times: &mut VecDeque<Instant>, now: Instant, window: Duration, max: usize) -> bool {
    while times.front().is_some_and(|t| now.saturating_duration_since(*t) >= window) {
        times.pop_front();
    }
    let free = times.len() < max;
    if free {
        times.push_back(now);
    }
    free
}

/// An address that an extension wants opened in the browser: a web address without a user name or password.
fn web_url(text: &str) -> Result<Url, &'static str> {
    if text.chars().nth(MAX_URL).is_some() {
        return Err(t!("The address is too long. Up to 2,000 characters can be opened."));
    }
    let url = Url::parse(text).map_err(|_| t!("That isn't a valid address."))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(t!("Only http and https addresses can be opened."));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(t!("Addresses with a username or password in them can't be opened."));
    }
    Ok(url)
}

/// Whether it leads to one of the extension's own servers, which listen on `ports`.
fn is_own_server(url: &Url, ports: &[u16]) -> bool {
    url.scheme() == "http"
        && matches!(url.host_str(), Some("127.0.0.1" | "localhost"))
        && url.port().is_some_and(|port| ports.contains(&port))
}

/// As scripts are told; none for plain text.
fn language_of(path: &str) -> Option<&'static str> {
    Some(code_text::language(path)).filter(|language| *language != "text")
}

fn parse_tone(raw: Option<&str>) -> Tone {
    match raw.map(str::to_ascii_lowercase).as_deref() {
        Some("ok" | "success") => Tone::Ok,
        Some("warn" | "warning") => Tone::Warn,
        Some("danger" | "error") => Tone::Danger,
        Some("accent" | "info") => Tone::Accent,
        Some("muted") => Tone::Muted,
        _ => Tone::Normal,
    }
}

fn cut_line(text: &str) -> String {
    text.chars().take(MAX_TEXT).map(|c| if matches!(c, '\n' | '\r') { ' ' } else { c }).collect()
}

fn cut_text(text: &str) -> String {
    text.chars().take(MAX_TEXT).collect()
}

/// Words of an extension in a sentence of Baton's: one line, without signs that change the order of the letters.
fn one_line(text: &str, max: usize) -> String {
    let reorders = |c: &char| matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    let mut letters = text.trim().chars().filter(|c| !reorders(c)).map(|c| if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') { ' ' } else { c });
    let line: String = letters.by_ref().take(max).collect();
    if letters.next().is_some() { format!("{line}…") } else { line }
}

/// Unlike the other texts it keeps its lines: a stack has to be read in full.
fn cut_log(text: &str) -> String {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let text = text.trim_end();
    match text.char_indices().nth(MAX_LOG_CHARS) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

fn now_hms() -> String {
    let ms = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64;
    let dt = crate::history::local_datetime(ms);
    format!("{:02}:{:02}:{:02}", dt.hour, dt.minute, dt.second)
}

fn page_button(page: &PageKey, place: &str) -> String {
    format!("page:{}/{}/{}:{place}", page.ext, page.view, page.key)
}

/// Validates an extension id (`[a-z0-9-]+`, 1..=64) matching `baton_core::extensions`.
pub fn valid_ext_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Validates a view id via `baton_ext::manifest::valid_id`.
pub fn valid_view_id(id: &str) -> bool {
    baton_ext::manifest::valid_id(id)
}

#[cfg(test)]
#[path = "ext_host_tests.rs"]
pub mod tests;
