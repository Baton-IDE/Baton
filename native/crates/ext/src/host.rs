//! Sandboxed QuickJS extension host: reads [`ToHost`] JSON lines from stdin and writes [`ToApp`]
//! JSON lines to stdout. Each extension runs on its own OS thread with its own QuickJS runtime
//! and memory/stack/time/rate limits.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use rquickjs::context::EvalOptions;
use rquickjs::{
    Array, Context, Ctx, Error, Exception, Function, Module, Object, Persistent, Runtime, String as JsString,
    TypedArray, Value as JsValue,
};
use serde_json::Value;
use url::{Url, form_urlencoded, quirks};

use crate::protocol::{Call, Folder, Level, MAX_LINE, ToApp, ToHost};

const PRELUDE_JS: &str = include_str!("prelude.js");
const WEB_JS: &str = include_str!("web.js");

pub const MEMORY_LIMIT: usize = 64 * 1024 * 1024;
pub const STACK_LIMIT: usize = 1024 * 1024;
pub const TURN_LIMIT: Duration = Duration::from_secs(2);
pub const MAX_EVENTS_PER_SEC: u32 = 1000;
pub const MAX_LOG_CHARS: usize = 4000;
const MAX_TIMERS: usize = 1024;
/// How long past its turn limit an extension may go on before the watchdog ends the process.
const STUCK_GRACE: Duration = Duration::from_secs(1);

pub const TIMEOUT_ERROR: &str = mark!("The extension was stopped because it computed for too long.");
pub const MEMORY_ERROR: &str = mark!("The extension was stopped because it used too much memory.");
pub const FLOOD_ERROR: &str = mark!("The extension was stopped because it sent too many messages.");
const OVERSIZED_REPLY_ERROR: &str = mark!("The response is too large.");
const OVERSIZED_REQUEST_ERROR: &str = mark!("The request is too large.");
const NOT_RUNNING_ERROR: &str = mark!("The extension isn't running.");

/// Resource limits for each extension runtime.
#[derive(Clone, Copy, Debug)]
struct Limits {
    memory_bytes: usize,
    stack_bytes: usize,
    turn_time: Duration,
    max_events_per_sec: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            memory_bytes: MEMORY_LIMIT,
            stack_bytes: STACK_LIMIT,
            turn_time: TURN_LIMIT,
            max_events_per_sec: MAX_EVENTS_PER_SEC,
        }
    }
}

/// The variable with the path of the language pack that Baton shows its texts with.
pub const LANGUAGE_PACK: &str = "BATON_LANGUAGE_PACK";

/// Takes over Baton's language, for the errors and for `baton.language`. Call it before [`run`]; without a file that
/// can be read, it stays English.
pub fn install_language() {
    let bytes = std::env::var_os(LANGUAGE_PACK).and_then(|path| std::fs::read(path).ok());
    if let Some(pack) = bytes.and_then(|bytes| baton_i18n::Pack::parse(&bytes).ok()) {
        baton_i18n::install(pack);
    }
}

/// Entry point for the helper process (`--extension-host`). Reads [`ToHost`] lines from stdin,
/// writes [`ToApp`] lines to stdout, and exits when stdin closes.
pub fn run() -> ! {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let limits = Limits::default();
    let out = Arc::new(OutWriter::new(BufWriter::new(stdout)));
    let turns = Arc::new(Turns::default());
    {
        let (out, turns) = (out.clone(), turns.clone());
        thread::spawn(move || {
            loop {
                thread::sleep(Duration::from_millis(250));
                if let Some(ext) = turns.stuck(limits.turn_time + STUCK_GRACE) {
                    // Its thread can't be ended alone; Baton starts a new process for the others.
                    let _ = out.send_stopped(ext, baton_i18n::text(TIMEOUT_ERROR).into());
                    std::process::exit(1);
                }
            }
        });
    }
    run_io(BufReader::new(stdin.lock()), out, turns, limits);
    std::process::exit(0);
}

/// The turns running now, by extension run. The engine asks its interrupt handler only between
/// JavaScript steps; some built-in functions (`Array.prototype.reverse` on a huge length) never
/// do, so a watchdog looks at this from outside.
#[derive(Default)]
struct Turns(Mutex<HashMap<u64, (String, Instant)>>);

impl Turns {
    fn begin(&self, epoch: u64, ext: &str) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).insert(epoch, (ext.to_owned(), Instant::now()));
    }

    fn end(&self, epoch: u64) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).remove(&epoch);
    }

    fn stuck(&self, limit: Duration) -> Option<String> {
        let turns = self.0.lock().unwrap_or_else(|e| e.into_inner());
        turns.values().find(|(_, since)| since.elapsed() >= limit).map(|(ext, _)| ext.clone())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SendOutcome {
    Sent,
    TooLarge,
    IoError,
}

struct OutWriter {
    inner: Mutex<Box<dyn Write + Send>>,
}

impl OutWriter {
    fn new<W: Write + Send + 'static>(writer: W) -> Self {
        Self { inner: Mutex::new(Box::new(writer)) }
    }

    fn send(&self, msg: &ToApp) -> SendOutcome {
        let Ok(line) = serde_json::to_string(msg) else {
            return SendOutcome::TooLarge;
        };
        if line.len() + 1 > MAX_LINE {
            return SendOutcome::TooLarge;
        }
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.write_all(line.as_bytes()).is_err() || guard.write_all(b"\n").is_err() || guard.flush().is_err() {
            return SendOutcome::IoError;
        }
        SendOutcome::Sent
    }

    fn send_log(&self, ext: String, level: Level, text: String) -> SendOutcome {
        let text = truncate_chars(&text, MAX_LOG_CHARS);
        self.send(&ToApp::Log { ext, level, text })
    }

    fn send_stopped(&self, ext: String, error: String) -> SendOutcome {
        let error = truncate_chars(&error, MAX_LOG_CHARS);
        self.send(&ToApp::Stopped { ext, error })
    }

    fn send_reply(&self, id: u64, result: Result<Value, String>) -> SendOutcome {
        match self.send(&ToApp::Reply { id, result }) {
            SendOutcome::TooLarge => self.send(&ToApp::Reply { id, result: Err(baton_i18n::text(OVERSIZED_REPLY_ERROR).into()) }),
            other => other,
        }
    }
}

enum LineRead {
    Line(Vec<u8>),
    TooLong,
    Eof,
}

fn read_line_bounded<R: BufRead>(reader: &mut R, max: usize) -> io::Result<LineRead> {
    let mut buf = Vec::new();
    let mut oversized = false;
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            if oversized {
                return Ok(LineRead::TooLong);
            }
            if buf.is_empty() {
                return Ok(LineRead::Eof);
            }
            return Ok(LineRead::Line(buf));
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if !oversized {
                if buf.len() + pos > max {
                    oversized = true;
                } else {
                    buf.extend_from_slice(&available[..pos]);
                }
            }
            reader.consume(take);
            if oversized {
                return Ok(LineRead::TooLong);
            }
            if buf.last() == Some(&b'\r') {
                buf.pop();
            }
            return Ok(LineRead::Line(buf));
        }
        let take = available.len();
        if !oversized {
            if buf.len() + take > max {
                oversized = true;
                buf.clear();
            } else {
                buf.extend_from_slice(available);
            }
        }
        reader.consume(take);
    }
}

enum WorkerMsg {
    Folder(Option<Folder>),
    Event { name: String, data: Value },
    Call { id: u64, call: Call },
    Reply { id: u64, result: Result<Value, String> },
    Stop,
}

struct RunningExt {
    epoch: u64,
    cancel: Arc<AtomicBool>,
    tx: mpsc::Sender<WorkerMsg>,
    handle: Option<JoinHandle<()>>,
}

type PendingRequests = Arc<Mutex<HashMap<u64, (String, u64, mpsc::Sender<WorkerMsg>)>>>;

fn run_io<R: BufRead>(mut reader: R, out: Arc<OutWriter>, turns: Arc<Turns>, limits: Limits) {
    let pending_requests: PendingRequests = Arc::new(Mutex::new(HashMap::new()));
    let next_request_id = Arc::new(AtomicU64::new(1));
    let mut extensions: HashMap<String, RunningExt> = HashMap::new();
    let mut next_epoch: u64 = 1;

    loop {
        let line = match read_line_bounded(&mut reader, MAX_LINE) {
            Ok(LineRead::Line(line)) => line,
            Ok(LineRead::TooLong) => continue,
            Ok(LineRead::Eof) | Err(_) => break,
        };
        if line.iter().all(|b| b.is_ascii_whitespace()) {
            continue;
        }
        let Ok(msg) = serde_json::from_slice::<ToHost>(&line) else {
            continue;
        };

        match msg {
            ToHost::Start { ext, script, folder, settings } => {
                stop_existing(&mut extensions, &pending_requests, &ext);
                let epoch = next_epoch;
                next_epoch += 1;
                let cancel = Arc::new(AtomicBool::new(false));
                let (tx, rx) = mpsc::channel();
                let worker_tx = tx.clone();
                let worker_cancel = cancel.clone();
                let worker_out = out.clone();
                let worker_turns = turns.clone();
                let worker_pending = pending_requests.clone();
                let worker_next_req = next_request_id.clone();
                let ext_name = ext.clone();
                let thread_name = format!("ext-{}", truncate_chars(&ext, 24));
                let spawned = thread::Builder::new().name(thread_name).spawn(move || {
                    run_extension_worker(WorkerConfig {
                        ext: ext_name,
                        epoch,
                        script,
                        folder,
                        settings: Value::Object(settings).to_string(),
                        limits,
                        cancel: worker_cancel,
                        rx,
                        self_tx: worker_tx,
                        out: worker_out,
                        turns: worker_turns,
                        pending_requests: worker_pending,
                        next_request_id: worker_next_req,
                    });
                });
                match spawned {
                    Ok(handle) => {
                        extensions.insert(ext, RunningExt { epoch, cancel, tx, handle: Some(handle) });
                    }
                    Err(err) => {
                        let _ = out.send_stopped(ext, t!("Couldn't start the extension thread: {err}", err));
                    }
                }
            }
            ToHost::Stop { ext } => {
                stop_existing(&mut extensions, &pending_requests, &ext);
            }
            ToHost::Folder { ext, folder } => {
                if let Some(running) = extensions.get(&ext)
                    && running.tx.send(WorkerMsg::Folder(folder)).is_err()
                {
                    stop_existing(&mut extensions, &pending_requests, &ext);
                }
            }
            ToHost::Event { ext, name, data } => {
                if let Some(running) = extensions.get(&ext)
                    && running.tx.send(WorkerMsg::Event { name, data }).is_err()
                {
                    stop_existing(&mut extensions, &pending_requests, &ext);
                }
            }
            ToHost::Call { id, ext, call } => {
                if let Some(running) = extensions.get(&ext) {
                    if running.tx.send(WorkerMsg::Call { id, call }).is_err() {
                        stop_existing(&mut extensions, &pending_requests, &ext);
                        let _ = out.send_reply(id, Err(baton_i18n::text(NOT_RUNNING_ERROR).into()));
                    }
                } else {
                    let _ = out.send_reply(id, Err(baton_i18n::text(NOT_RUNNING_ERROR).into()));
                }
            }
            ToHost::Reply { id, result } => {
                let target = pending_requests.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                if let Some((ext, epoch, tx)) = target
                    && extensions.get(&ext).is_some_and(|r| r.epoch == epoch)
                {
                    let _ = tx.send(WorkerMsg::Reply { id, result });
                }
            }
        }
    }

    // Stdin closed: cancel and join every running extension cleanly.
    let all: Vec<String> = extensions.keys().cloned().collect();
    for ext in all {
        stop_existing(&mut extensions, &pending_requests, &ext);
    }
}

fn stop_existing(
    extensions: &mut HashMap<String, RunningExt>,
    pending_requests: &PendingRequests,
    ext: &str,
) {
    if let Some(mut running) = extensions.remove(ext) {
        running.cancel.store(true, Ordering::SeqCst);
        let _ = running.tx.send(WorkerMsg::Stop);
        pending_requests
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|_, (name, epoch, _)| !(name == ext && *epoch == running.epoch));
        if let Some(handle) = running.handle.take() {
            let _ = handle.join();
        }
    }
}

struct WorkerConfig {
    ext: String,
    epoch: u64,
    script: String,
    folder: Option<Folder>,
    /// The value of every setting, as JSON.
    settings: String,
    limits: Limits,
    cancel: Arc<AtomicBool>,
    rx: mpsc::Receiver<WorkerMsg>,
    self_tx: mpsc::Sender<WorkerMsg>,
    out: Arc<OutWriter>,
    turns: Arc<Turns>,
    pending_requests: PendingRequests,
    next_request_id: Arc<AtomicU64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FatalStop {
    Cancelled,
    Timeout,
    Memory,
    Flood,
}

impl FatalStop {
    fn message(self) -> Option<&'static str> {
        match self {
            FatalStop::Cancelled => None,
            FatalStop::Timeout => Some(baton_i18n::text(TIMEOUT_ERROR)),
            FatalStop::Memory => Some(baton_i18n::text(MEMORY_ERROR)),
            FatalStop::Flood => Some(baton_i18n::text(FLOOD_ERROR)),
        }
    }
}

struct TimerEntry {
    due: Instant,
    interval: Option<Duration>,
}

struct WorkerState {
    cancel: Arc<AtomicBool>,
    deadline: Cell<Option<Instant>>,
    fatal: Cell<Option<FatalStop>>,
    rate_window_start: Cell<Instant>,
    rate_count: Cell<u32>,
    max_events_per_sec: u32,
    timers: RefCell<HashMap<u64, TimerEntry>>,
    unhandled: RefCell<Vec<(Persistent<JsValue<'static>>, String)>>,
}

impl WorkerState {
    fn new(cancel: Arc<AtomicBool>, max_events_per_sec: u32) -> Self {
        Self {
            cancel,
            deadline: Cell::new(None),
            fatal: Cell::new(None),
            rate_window_start: Cell::new(Instant::now()),
            rate_count: Cell::new(0),
            max_events_per_sec,
            timers: RefCell::new(HashMap::new()),
            unhandled: RefCell::new(Vec::new()),
        }
    }

    fn set_fatal(&self, stop: FatalStop) {
        if self.fatal.get().is_none() {
            self.fatal.set(Some(stop));
        }
    }

    fn fatal(&self) -> Option<FatalStop> {
        if self.cancel.load(Ordering::Relaxed) {
            self.set_fatal(FatalStop::Cancelled);
        }
        self.fatal.get()
    }

    fn begin_turn(&self, duration: Duration) {
        self.deadline.set(Some(Instant::now() + duration));
    }

    fn end_turn(&self) {
        self.deadline.set(None);
    }

    /// Counts an outgoing log or request against the per-second flood limit.
    fn record_event(&self) -> bool {
        if self.fatal().is_some() {
            return false;
        }
        let now = Instant::now();
        if now.duration_since(self.rate_window_start.get()) >= Duration::from_secs(1) {
            self.rate_window_start.set(now);
            self.rate_count.set(0);
        }
        let next = self.rate_count.get().saturating_add(1);
        self.rate_count.set(next);
        if next > self.max_events_per_sec {
            self.set_fatal(FatalStop::Flood);
            return false;
        }
        true
    }

    fn next_timer_due(&self) -> Option<Instant> {
        self.timers.borrow().values().map(|t| t.due).min()
    }

    fn take_due_timers(&self, now: Instant) -> Vec<u64> {
        let mut timers = self.timers.borrow_mut();
        let mut due_ids: Vec<(Instant, u64)> = timers
            .iter()
            .filter_map(|(&id, entry)| (entry.due <= now).then_some((entry.due, id)))
            .collect();
        due_ids.sort_unstable();
        let mut fired = Vec::with_capacity(due_ids.len());
        for (_, id) in due_ids {
            if let Some(entry) = timers.get_mut(&id) {
                if let Some(interval) = entry.interval {
                    entry.due = now + interval;
                } else {
                    timers.remove(&id);
                }
                fired.push(id);
            }
        }
        fired
    }
}

struct DispatchHandles {
    on_call: Persistent<Function<'static>>,
    on_reply: Persistent<Function<'static>>,
    on_folder: Persistent<Function<'static>>,
    on_event: Persistent<Function<'static>>,
    on_timer: Persistent<Function<'static>>,
}

fn run_extension_worker(cfg: WorkerConfig) {
    let rt = match Runtime::new() {
        Ok(rt) => rt,
        Err(_) => {
            let _ = cfg.out.send_stopped(cfg.ext, baton_i18n::text(MEMORY_ERROR).into());
            return;
        }
    };
    rt.set_memory_limit(cfg.limits.memory_bytes);
    rt.set_max_stack_size(cfg.limits.stack_bytes);

    let state = Rc::new(WorkerState::new(cfg.cancel.clone(), cfg.limits.max_events_per_sec));

    {
        let state = state.clone();
        rt.set_interrupt_handler(Some(Box::new(move || {
            if state.fatal.get().is_some() {
                return true;
            }
            if state.cancel.load(Ordering::Relaxed) {
                state.set_fatal(FatalStop::Cancelled);
                return true;
            }
            if let Some(deadline) = state.deadline.get()
                && Instant::now() >= deadline
            {
                state.set_fatal(FatalStop::Timeout);
                return true;
            }
            false
        })));
    }

    {
        let state = state.clone();
        rt.set_host_promise_rejection_tracker(Some(Box::new(move |ctx, promise, reason, is_handled| {
            if state.fatal().is_some() {
                return;
            }
            let mut list = state.unhandled.borrow_mut();
            if is_handled {
                if let Some(idx) = list.iter().position(|(p, _)| p.clone().restore(&ctx).ok().as_ref() == Some(&promise)) {
                    list.remove(idx);
                }
            } else {
                let (msg, stack) = extract_js_value_error(&ctx, reason);
                let text = if stack.is_empty() { msg } else { stack };
                let saved = Persistent::save(&ctx, promise);
                list.push((saved, text));
            }
        })));
    }

    let ctx = match Context::full(&rt) {
        Ok(ctx) => ctx,
        Err(_) => {
            let _ = cfg.out.send_stopped(cfg.ext, baton_i18n::text(MEMORY_ERROR).into());
            return;
        }
    };

    // Scope ensures every Persistent handle is dropped before `ctx` and `rt`.
    let stop_error = {
        let dispatch = match install_prelude(&ctx, &cfg, &state) {
            Ok(handles) => handles,
            Err(err) => {
                drop(ctx);
                drop(rt);
                let _ = cfg.out.send_stopped(cfg.ext, err);
                return;
            }
        };

        // Run the extension's top-level script in one bounded turn.
        let start_result = run_startup(&ctx, &cfg, &state);
        if let Err(err) = start_result {
            clear_unhandled(&state);
            drop(dispatch);
            drop(ctx);
            drop(rt);
            cleanup_pending(&cfg);
            if let Some(error) = err {
                let _ = cfg.out.send_stopped(cfg.ext, error);
            }
            return;
        }

        if cfg.out.send(&ToApp::Started { ext: cfg.ext.clone() }) == SendOutcome::IoError {
            clear_unhandled(&state);
            drop(dispatch);
            drop(ctx);
            drop(rt);
            cleanup_pending(&cfg);
            return;
        }

        // Main event loop for calls, replies, folder changes, events, and timers.
        let mut final_stop: Option<String> = None;
        loop {
            if let Some(fatal) = state.fatal() {
                final_stop = fatal.message().map(str::to_owned);
                break;
            }

            // Fire any timers already due before blocking.
            let now = Instant::now();
            let due = state.take_due_timers(now);
            let fired = !due.is_empty();
            if fired {
                for timer_id in due {
                    run_turn(&ctx, &cfg, &state, |ctx| {
                        let f = dispatch.on_timer.clone().restore(ctx)?;
                        f.call::<_, ()>((timer_id as f64,))
                    });
                    if let Some(fatal) = state.fatal() {
                        final_stop = fatal.message().map(str::to_owned);
                        break;
                    }
                }
                if final_stop.is_some() || state.fatal().is_some() {
                    break;
                }
            }

            // Timers that are always due must not keep messages waiting.
            let msg = if fired {
                match cfg.rx.try_recv() {
                    Ok(msg) => Some(msg),
                    Err(mpsc::TryRecvError::Empty) => None,
                    Err(mpsc::TryRecvError::Disconnected) => break,
                }
            } else {
                match state.next_timer_due() {
                    Some(next_due) => {
                        let wait = next_due.saturating_duration_since(Instant::now());
                        match cfg.rx.recv_timeout(wait) {
                            Ok(msg) => Some(msg),
                            Err(mpsc::RecvTimeoutError::Timeout) => None,
                            Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        }
                    }
                    None => match cfg.rx.recv() {
                        Ok(msg) => Some(msg),
                        Err(_) => break,
                    },
                }
            };

            let Some(msg) = msg else { continue };
            match msg {
                WorkerMsg::Stop => break,
                WorkerMsg::Folder(folder) => {
                    let name = folder.map(|f| f.name);
                    run_turn(&ctx, &cfg, &state, |ctx| {
                        let f = dispatch.on_folder.clone().restore(ctx)?;
                        f.call::<_, ()>((name,))
                    });
                }
                WorkerMsg::Event { name, data } => {
                    let data_json = serde_json::to_string(&data).unwrap_or_else(|_| "null".into());
                    run_turn(&ctx, &cfg, &state, |ctx| {
                        let f = dispatch.on_event.clone().restore(ctx)?;
                        f.call::<_, ()>((name, data_json))
                    });
                }
                WorkerMsg::Call { id, call } => {
                    let none = || serde_json::json!({});
                    let (kind, name, key, payload, from) = match call {
                        Call::View { view, key, params } => ("view", view, key, params, none()),
                        Call::Command { command, args, values, selections, edit } => {
                            let mut from = serde_json::json!({ "values": values, "selections": selections });
                            if let Some(edit) = edit {
                                from["edit"] = serde_json::to_value(edit).unwrap_or_default();
                            }
                            ("command", command, String::new(), args, from)
                        }
                        Call::Complete { completer, code } => {
                            ("complete", completer, String::new(), serde_json::to_value(code).unwrap_or_default(), none())
                        }
                        Call::Decorate { decorator, file } => {
                            ("decorate", decorator, String::new(), serde_json::to_value(file).unwrap_or_default(), none())
                        }
                    };
                    let from_json = from.to_string();
                    let payload_json = serde_json::to_string(&payload).unwrap_or_else(|_| "null".into());
                    run_turn(&ctx, &cfg, &state, |ctx| {
                        let f = dispatch.on_call.clone().restore(ctx)?;
                        f.call::<_, ()>((id as f64, kind, name, key, payload_json, from_json))
                    });
                }
                WorkerMsg::Reply { id, result } => {
                    let (ok, text) = match result {
                        Ok(val) => (true, serde_json::to_string(&val).unwrap_or_else(|_| "null".into())),
                        Err(err) => (false, err),
                    };
                    run_turn(&ctx, &cfg, &state, |ctx| {
                        let f = dispatch.on_reply.clone().restore(ctx)?;
                        f.call::<_, ()>((id as f64, ok, text))
                    });
                }
            }

            if let Some(fatal) = state.fatal() {
                final_stop = fatal.message().map(str::to_owned);
                break;
            }
        }

        clear_unhandled(&state);
        drop(dispatch);
        final_stop
    };

    drop(ctx);
    drop(rt);
    cleanup_pending(&cfg);

    if let Some(error) = stop_error {
        let _ = cfg.out.send_stopped(cfg.ext, error);
    }
}

fn cleanup_pending(cfg: &WorkerConfig) {
    cfg.pending_requests
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|_, (name, epoch, _)| !(name == &cfg.ext && *epoch == cfg.epoch));
}

fn clear_unhandled(state: &Rc<WorkerState>) {
    state.unhandled.borrow_mut().clear();
}

/// What `prelude.js` and `web.js` say in the user's language, by the name they know it by.
fn script_texts() -> [(&'static str, &'static str); 22] {
    [
        ("noRequest", t!("Couldn't send the request.")),
        ("timerLimit", t!("The timer limit was exceeded.")),
        ("socketClosed", t!("The socket is closed.")),
        ("tooManySockets", t!("Up to 16 sockets can be open at a time.")),
        ("tooManyDns", t!("Too many DNS lookups are waiting. Try again after an earlier one finishes.")),
        ("tlsStarting", t!("TLS is starting.")),
        ("alreadyReading", t!("This socket is already being read.")),
        ("notSent", t!("Couldn't send.")),
        ("writeEnded", t!("Sending has ended on this socket.")),
        ("tlsBusy", t!("TLS can't be started while reading or sending.")),
        ("sqliteClosed", t!("The database is closed.")),
        ("tooManyDatabases", t!("Up to 8 databases can be open at a time.")),
        ("tooManyQueries", t!("Too many database requests are waiting. Try again after an earlier one finishes.")),
        ("tooManyServers", t!("Up to 4 servers can be open at a time.")),
        ("notResponse", t!("fetch must return a Response or null.")),
        ("errorResponse", t!("Response.error() can't be sent.")),
        ("bodyUsed", t!("A body that was already used can't be sent. Make a new Response for each request.")),
        ("headersTooLarge", t!("The response headers are too large.")),
        ("bodyTooLarge", t!("The response body can be up to 5 MB.")),
        ("tooManySaves", t!("Up to 4 files can be saved at a time.")),
        ("saveClosed", t!("The file is already closed.")),
        ("saveAborted", t!("Saving was canceled.")),
    ]
}

fn install_prelude(ctx: &Context, cfg: &WorkerConfig, state: &Rc<WorkerState>) -> Result<DispatchHandles, String> {
    ctx.with(|ctx| {
        let host = Object::new(ctx.clone()).map_err(|e| t!("Couldn't create the host object: {e}", e))?;

        // texts: only the prelude and `web.js` hold this object; the extension's script can't reach it.
        let texts = Object::new(ctx.clone()).map_err(|e| e.to_string())?;
        for (name, text) in script_texts() {
            texts.set(name, text).map_err(|e| e.to_string())?;
        }
        host.set("texts", texts).map_err(|e| e.to_string())?;

        // initialFolder() -> string | null
        let init_folder = cfg.folder.as_ref().map(|f| f.name.clone());
        host.set(
            "initialFolder",
            Function::new(ctx.clone(), move || init_folder.clone()).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;

        host.set("initialSettings", cfg.settings.as_str()).map_err(|e| e.to_string())?;

        host.set("language", baton_i18n::language()).map_err(|e| e.to_string())?;

        // log(level, text)
        {
            let ext = cfg.ext.clone();
            let out = cfg.out.clone();
            let state = state.clone();
            host.set(
                "log",
                Function::new(ctx.clone(), move |level: String, text: String| {
                    if !state.record_event() {
                        return;
                    }
                    let level = match level.as_str() {
                        "warn" => Level::Warn,
                        "error" => Level::Error,
                        _ => Level::Info,
                    };
                    if out.send_log(ext.clone(), level, text) == SendOutcome::IoError {
                        state.set_fatal(FatalStop::Cancelled);
                    }
                })
                .map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
        }

        // sendRequest(method, paramsJson) -> requestId (f64, 0 on failure)
        {
            let ext = cfg.ext.clone();
            let epoch = cfg.epoch;
            let out = cfg.out.clone();
            let state = state.clone();
            let pending = cfg.pending_requests.clone();
            let next_req = cfg.next_request_id.clone();
            let self_tx = cfg.self_tx.clone();
            host.set(
                "sendRequest",
                Function::new(ctx.clone(), move |method: String, params_json: String| -> f64 {
                    // The prelude lets only a few of these wait at a time (of sockets, one read and one write each),
                    // so many in a second are no flood. Opening and closing sockets counts.
                    // `server.respond` is one per request that came in, and at most 32 of those wait at a time.
                    let in_turn = ["files.", "git.", "history.", "http."].iter().any(|start| method.starts_with(start))
                        || matches!(method.as_str(), "socket.read" | "socket.write" | "sqlite.query" | "sqlite.exec" | "server.respond" | "dns.resolve");
                    if state.fatal().is_some() || (!in_turn && !state.record_event()) {
                        return 0.0;
                    }
                    let params: Value = match serde_json::from_str(&params_json) {
                        Ok(v) => v,
                        Err(_) => Value::Null,
                    };
                    let id = next_req.fetch_add(1, Ordering::Relaxed);
                    pending
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(id, (ext.clone(), epoch, self_tx.clone()));

                    let msg = ToApp::Request { id, ext: ext.clone(), method, params };
                    match out.send(&msg) {
                        SendOutcome::Sent => id as f64,
                        SendOutcome::TooLarge => {
                            pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                            let _ = self_tx.send(WorkerMsg::Reply { id, result: Err(baton_i18n::text(OVERSIZED_REQUEST_ERROR).into()) });
                            id as f64
                        }
                        SendOutcome::IoError => {
                            pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                            state.set_fatal(FatalStop::Cancelled);
                            0.0
                        }
                    }
                })
                .map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
        }

        // finishCall(callId, ok, payloadOrErr, stack)
        {
            let ext = cfg.ext.clone();
            let out = cfg.out.clone();
            let state = state.clone();
            host.set(
                "finishCall",
                Function::new(ctx.clone(), move |call_id: f64, ok: bool, payload: String, stack: String| {
                    if state.fatal().is_some() {
                        return;
                    }
                    let id = call_id as u64;
                    if ok {
                        let result = serde_json::from_str::<Value>(&payload)
                            .map_err(|e| t!("Couldn't serialize the response: {e}", e));
                        if out.send_reply(id, result) == SendOutcome::IoError {
                            state.set_fatal(FatalStop::Cancelled);
                        }
                    } else {
                        if !stack.is_empty() && state.record_event() {
                            let _ = out.send_log(ext.clone(), Level::Error, stack);
                        }
                        if out.send_reply(id, Err(truncate_chars(&payload, MAX_LOG_CHARS))) == SendOutcome::IoError {
                            state.set_fatal(FatalStop::Cancelled);
                        }
                    }
                })
                .map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
        }

        // setTimer(id, delayMs, repeat) -> bool
        {
            let state = state.clone();
            host.set(
                "setTimer",
                Function::new(ctx.clone(), move |id: f64, delay_ms: f64, repeat: bool| -> bool {
                    let mut timers = state.timers.borrow_mut();
                    if timers.len() >= MAX_TIMERS {
                        return false;
                    }
                    let ms = delay_ms.max(0.0) as u64;
                    let dur = Duration::from_millis(ms);
                    let interval = repeat.then(|| Duration::from_millis(ms.max(1)));
                    timers.insert(id as u64, TimerEntry { due: Instant::now() + dur, interval });
                    true
                })
                .map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
        }

        // clearTimer(id)
        {
            let state = state.clone();
            host.set(
                "clearTimer",
                Function::new(ctx.clone(), move |id: f64| {
                    state.timers.borrow_mut().remove(&(id as u64));
                })
                .map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
        }

        // oom() — called by prelude when an InternalError: out of memory is caught in JS.
        {
            let state = state.clone();
            host.set(
                "oom",
                Function::new(ctx.clone(), move || {
                    state.set_fatal(FatalStop::Memory);
                })
                .map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
        }

        install_web_helpers(&ctx, &host)?;

        let eval = |script: &str, name: &str| -> Result<Function, String> {
            let mut opts = EvalOptions::default();
            opts.global = true;
            opts.strict = true;
            opts.filename = Some(name.into());
            ctx.eval_with_options(script, opts).map_err(|e| format_ctx_error(&ctx, e).0)
        };
        let dispatch: Object =
            eval(PRELUDE_JS, "<prelude>")?.call((host.clone(),)).map_err(|e| format_ctx_error(&ctx, e).0)?;
        let bridge: Object = dispatch.get("webBridge").map_err(|e| e.to_string())?;
        eval(WEB_JS, "<web>")?.call::<_, ()>((host, bridge)).map_err(|e| format_ctx_error(&ctx, e).0)?;

        let get_fn = |name: &str| -> Result<Persistent<Function<'static>>, String> {
            let f: Function = dispatch.get(name).map_err(|e| e.to_string())?;
            Ok(Persistent::save(&ctx, f))
        };

        Ok(DispatchHandles {
            on_call: get_fn("onCall")?,
            on_reply: get_fn("onReply")?,
            on_folder: get_fn("onFolder")?,
            on_event: get_fn("onEvent")?,
            on_timer: get_fn("onTimer")?,
        })
    })
}

const FORGIVING_BASE64: GeneralPurpose = GeneralPurpose::new(
    &base64::alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_allow_trailing_bits(true)
        .with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

/// Converts QuickJS WTF-8 bytes to valid UTF-8, turning each lone surrogate into a single U+FFFD.
fn wtf8_to_utf8(bytes: &[u8]) -> Cow<'_, [u8]> {
    if std::str::from_utf8(bytes).is_ok() {
        return Cow::Borrowed(bytes);
    }
    let mut out = Vec::with_capacity(bytes.len());
    let mut rest = bytes;
    while !rest.is_empty() {
        match std::str::from_utf8(rest) {
            Ok(valid) => {
                out.extend_from_slice(valid.as_bytes());
                break;
            }
            Err(err) => {
                let valid = err.valid_up_to();
                out.extend_from_slice(&rest[..valid]);
                rest = &rest[valid..];
                if rest.len() >= 3 && rest[0] == 0xED && (0xA0..=0xBF).contains(&rest[1]) && (0x80..=0xBF).contains(&rest[2]) {
                    out.extend_from_slice("\u{FFFD}".as_bytes());
                    rest = &rest[3..];
                } else {
                    let skip = err.error_len().unwrap_or(rest.len());
                    out.extend_from_slice("\u{FFFD}".as_bytes());
                    rest = &rest[skip..];
                }
            }
        }
    }
    Cow::Owned(out)
}

/// Converts a JS string (which may contain lone surrogates) to a valid Rust UTF-8 string.
fn js_to_usv(s: &JsString<'_>) -> rquickjs::Result<String> {
    let cstr = s.clone().to_cstring()?;
    let bytes = wtf8_to_utf8(cstr.as_bytes());
    Ok(String::from_utf8(bytes.into_owned()).unwrap_or_default())
}

/// Encodes WTF-8 source bytes into `dst` without splitting characters or surrogate pairs.
/// Returns `(utf16_units_read, utf8_bytes_written)`.
fn utf8_encode_into(src: &[u8], dst: &mut [u8]) -> (usize, usize) {
    let mut i = 0;
    let mut read = 0;
    let mut written = 0;
    while i < src.len() {
        let b = src[i];
        let (src_len, dst_len, units, replacement) = if b < 0x80 {
            (1, 1, 1, false)
        } else if b < 0xE0 {
            (2, 2, 1, false)
        } else if b < 0xF0 {
            let lone = i + 2 < src.len()
                && b == 0xED
                && (0xA0..=0xBF).contains(&src[i + 1])
                && (0x80..=0xBF).contains(&src[i + 2]);
            (3, 3, 1, lone)
        } else {
            (4, 4, 2, false)
        };
        if i + src_len > src.len() || written + dst_len > dst.len() {
            break;
        }
        if replacement {
            dst[written..written + 3].copy_from_slice("\u{FFFD}".as_bytes());
        } else {
            dst[written..written + dst_len].copy_from_slice(&src[i..i + src_len]);
        }
        i += src_len;
        written += dst_len;
        read += units;
    }
    (read, written)
}

/// Decodes a UTF-8 chunk with WHATWG BOM, fatal, and streaming semantics.
fn utf8_decode_chunk<'js>(
    ctx: &Ctx<'js>,
    input: &[u8],
    pending: &[u8],
    fatal: bool,
    ignore_bom: bool,
    mut bom_seen: bool,
    stream: bool,
) -> rquickjs::Result<(String, Vec<u8>, bool)> {
    let combined: Cow<'_, [u8]> = if pending.is_empty() {
        Cow::Borrowed(input)
    } else {
        let mut buf = Vec::with_capacity(pending.len() + input.len());
        buf.extend_from_slice(pending);
        buf.extend_from_slice(input);
        Cow::Owned(buf)
    };
    let mut slice = combined.as_ref();

    if !ignore_bom && !bom_seen {
        if stream && slice.len() < 3 && [0xEF, 0xBB, 0xBF].starts_with(slice) {
            return Ok((String::new(), slice.to_vec(), false));
        }
        if slice.starts_with(&[0xEF, 0xBB, 0xBF]) {
            slice = &slice[3..];
            bom_seen = true;
        } else if !slice.is_empty() {
            bom_seen = true;
        }
    }

    if let Ok(valid) = std::str::from_utf8(slice) {
        return Ok((valid.to_owned(), Vec::new(), if stream { bom_seen } else { false }));
    }

    let mut out = String::with_capacity(slice.len());
    let mut new_pending = Vec::new();
    while !slice.is_empty() {
        match std::str::from_utf8(slice) {
            Ok(valid) => {
                out.push_str(valid);
                break;
            }
            Err(err) => {
                let valid = err.valid_up_to();
                // SAFETY: just checked up to there.
                out.push_str(unsafe { std::str::from_utf8_unchecked(&slice[..valid]) });
                slice = &slice[valid..];
                match err.error_len() {
                    Some(len) => {
                        if fatal {
                            return Err(Exception::throw_type(ctx, "The encoded data was not valid for encoding utf-8"));
                        }
                        out.push('\u{FFFD}');
                        slice = &slice[len..];
                    }
                    None => {
                        if stream {
                            new_pending.extend_from_slice(slice);
                        } else if fatal {
                            return Err(Exception::throw_type(ctx, "The encoded data was not valid for encoding utf-8"));
                        } else {
                            out.push('\u{FFFD}');
                        }
                        break;
                    }
                }
            }
        }
    }

    if !stream {
        bom_seen = false;
        new_pending.clear();
    }
    Ok((out, new_pending, bom_seen))
}

fn btoa_impl(raw: &[u8]) -> Option<String> {
    let s = std::str::from_utf8(raw).ok()?;
    let mut bytes = Vec::with_capacity(s.len());
    for ch in s.chars() {
        let code = ch as u32;
        if code > 0xFF {
            return None;
        }
        bytes.push(code as u8);
    }
    Some(base64::engine::general_purpose::STANDARD.encode(&bytes))
}

fn atob_impl(raw: &[u8]) -> Option<String> {
    let mut cleaned = Vec::with_capacity(raw.len());
    for &b in raw {
        if matches!(b, b'\t' | b'\n' | 0x0C | b'\r' | b' ') {
            continue;
        }
        cleaned.push(b);
    }
    if cleaned.len() % 4 == 0 {
        for _ in 0..2 {
            if cleaned.last() == Some(&b'=') {
                cleaned.pop();
            }
        }
    }
    if cleaned.len() % 4 == 1 {
        return None;
    }
    if !cleaned.iter().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/')) {
        return None;
    }
    let decoded = FORGIVING_BASE64.decode(&cleaned).ok()?;
    let mut out = String::with_capacity(decoded.len());
    for b in decoded {
        out.push(char::from(b));
    }
    Some(out)
}

/// What the getters of `URL` give, in the order `web.js` reads them.
fn url_parts(url: &Url) -> Vec<String> {
    vec![
        quirks::href(url).to_owned(),
        quirks::origin(url),
        quirks::protocol(url).to_owned(),
        quirks::username(url).to_owned(),
        quirks::password(url).to_owned(),
        quirks::host(url).to_owned(),
        quirks::hostname(url).to_owned(),
        quirks::port(url).to_owned(),
        quirks::pathname(url).to_owned(),
        quirks::search(url).to_owned(),
        quirks::hash(url).to_owned(),
    ]
}

/// Sets one part of a URL; a value it can't have changes nothing, as in the standard. `None` is an invalid `href`.
fn url_set_impl(href: &str, part: &str, value: &str) -> Option<Vec<String>> {
    let mut url = Url::parse(href).ok()?;
    match part {
        "href" => quirks::set_href(&mut url, value).ok()?,
        "protocol" => _ = quirks::set_protocol(&mut url, value),
        "username" => _ = quirks::set_username(&mut url, value),
        "password" => _ = quirks::set_password(&mut url, value),
        "host" => _ = quirks::set_host(&mut url, value),
        "hostname" => _ = quirks::set_hostname(&mut url, value),
        "port" => _ = quirks::set_port(&mut url, value),
        "pathname" => quirks::set_pathname(&mut url, value),
        "search" => quirks::set_search(&mut url, value),
        "searchParams" => url.set_query((!value.is_empty()).then_some(value)),
        "hash" => quirks::set_hash(&mut url, value),
        _ => {}
    }
    Some(url_parts(&url))
}

/// What `web.js` leaves to Rust: text encodings, base64 and URLs, in one step however long the input is.
fn install_web_helpers<'js>(ctx: &Ctx<'js>, host: &Object<'js>) -> Result<(), String> {
    host.set(
        "copyBytes",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, input: TypedArray<'js, u8>| -> rquickjs::Result<TypedArray<'js, u8>> {
            // SAFETY: no JavaScript executes while `bytes` is borrowed.
            let bytes = unsafe { input.as_bytes() }.unwrap_or(&[]);
            TypedArray::new_copy(ctx, bytes)
        })
        .map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;

    host.set(
        "utf8Encode",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, s: JsString<'js>| -> rquickjs::Result<TypedArray<'js, u8>> {
            let cstr = s.to_cstring()?;
            let bytes = wtf8_to_utf8(cstr.as_bytes());
            TypedArray::new_copy(ctx, bytes.as_ref())
        })
        .map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;

    host.set(
        "utf8EncodeInto",
        Function::new(
            ctx.clone(),
            |ctx: Ctx<'js>, s: JsString<'js>, dst: TypedArray<'js, u8>| -> rquickjs::Result<Array<'js>> {
                let cstr = s.to_cstring()?;
                let (read, written) = if let Some(mut raw) = dst.as_raw() {
                    // SAFETY: no JavaScript executes while `buf` is borrowed.
                    let buf = unsafe { raw.as_mut() };
                    utf8_encode_into(cstr.as_bytes(), buf)
                } else {
                    (0, 0)
                };
                let arr = Array::new(ctx)?;
                arr.set(0, read as f64)?;
                arr.set(1, written as f64)?;
                Ok(arr)
            },
        )
        .map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;

    host.set(
        "utf8Decode",
        Function::new(
            ctx.clone(),
            |ctx: Ctx<'js>,
             input: TypedArray<'js, u8>,
             pending: Option<TypedArray<'js, u8>>,
             fatal: bool,
             ignore_bom: bool,
             bom_seen: bool,
             stream: bool|
             -> rquickjs::Result<Array<'js>> {
                // SAFETY: no JavaScript executes while the byte slices are borrowed.
                let (text, new_pending, new_bom_seen) = {
                    let in_bytes = unsafe { input.as_bytes() }.unwrap_or(&[]);
                    let pend_bytes = pending.as_ref().and_then(|p| unsafe { p.as_bytes() }).unwrap_or(&[]);
                    utf8_decode_chunk(&ctx, in_bytes, pend_bytes, fatal, ignore_bom, bom_seen, stream)?
                };
                let arr = Array::new(ctx.clone())?;
                arr.set(0, text)?;
                if new_pending.is_empty() {
                    arr.set(1, JsValue::new_null(ctx))?;
                } else {
                    arr.set(1, TypedArray::new_copy(ctx, &new_pending)?)?;
                }
                arr.set(2, new_bom_seen)?;
                Ok(arr)
            },
        )
        .map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;

    host.set(
        "base64Encode",
        Function::new(ctx.clone(), |input: TypedArray<'js, u8>| -> rquickjs::Result<String> {
            // SAFETY: no JavaScript executes while `bytes` is borrowed.
            let bytes = unsafe { input.as_bytes() }.unwrap_or(&[]);
            Ok(base64::engine::general_purpose::STANDARD.encode(bytes))
        })
        .map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;

    host.set(
        "base64Decode",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, s: JsString<'js>| -> rquickjs::Result<TypedArray<'js, u8>> {
            let cstr = s.to_cstring()?;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(cstr.as_bytes())
                .map_err(|_| Exception::throw_type(&ctx, "Invalid base64 response body"))?;
            TypedArray::new_copy(ctx, &bytes)
        })
        .map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;

    host.set(
        "base64ToUtf8",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, s: JsString<'js>| -> rquickjs::Result<String> {
            let cstr = s.to_cstring()?;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(cstr.as_bytes())
                .map_err(|_| Exception::throw_type(&ctx, "Invalid base64 response body"))?;
            let (text, _, _) = utf8_decode_chunk(&ctx, &bytes, &[], false, false, false, false)?;
            Ok(text)
        })
        .map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;

    host.set(
        "btoa",
        Function::new(ctx.clone(), |s: JsString<'js>| -> rquickjs::Result<Option<String>> {
            let cstr = s.to_cstring()?;
            Ok(btoa_impl(cstr.as_bytes()))
        })
        .map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;

    host.set(
        "atob",
        Function::new(ctx.clone(), |s: JsString<'js>| -> rquickjs::Result<Option<String>> {
            let cstr = s.to_cstring()?;
            Ok(atob_impl(cstr.as_bytes()))
        })
        .map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;

    host.set(
        "urlParse",
        Function::new(
            ctx.clone(),
            |input: JsString<'js>, base: Option<JsString<'js>>| -> rquickjs::Result<Option<Vec<String>>> {
                let input = js_to_usv(&input)?;
                let parsed = match base {
                    Some(b) => {
                        let base_str = js_to_usv(&b)?;
                        Url::parse(&base_str).ok().and_then(|u| u.join(&input).ok())
                    }
                    None => Url::parse(&input).ok(),
                };
                Ok(parsed.map(|u| url_parts(&u)))
            },
        )
        .map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;

    host.set(
        "urlSet",
        Function::new(
            ctx.clone(),
            |href: JsString<'js>, part: String, value: JsString<'js>| -> rquickjs::Result<Option<Vec<String>>> {
                let href = js_to_usv(&href)?;
                let value = js_to_usv(&value)?;
                Ok(url_set_impl(&href, &part, &value))
            },
        )
        .map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;

    host.set(
        "formParse",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, input: JsString<'js>| -> rquickjs::Result<Array<'js>> {
            let s = js_to_usv(&input)?;
            let stripped = s.strip_prefix('?').unwrap_or(&s);
            let out = Array::new(ctx.clone())?;
            for (idx, (k, v)) in form_urlencoded::parse(stripped.as_bytes()).enumerate() {
                let pair = Array::new(ctx.clone())?;
                pair.set(0, k.into_owned())?;
                pair.set(1, v.into_owned())?;
                out.set(idx, pair)?;
            }
            Ok(out)
        })
        .map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;

    host.set(
        "formSerialize",
        Function::new(ctx.clone(), |pairs: Array<'js>| -> rquickjs::Result<String> {
            let mut ser = form_urlencoded::Serializer::new(String::new());
            for item in pairs.iter::<Array<'js>>() {
                let pair = item?;
                let k: JsString<'js> = pair.get(0)?;
                let v: JsString<'js> = pair.get(1)?;
                ser.append_pair(&js_to_usv(&k)?, &js_to_usv(&v)?);
            }
            Ok(ser.finish())
        })
        .map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;

    Ok(())
}

/// Evaluates a classic script, falling back to an import-less ES module only when classic syntax
/// fails on `export`. Static `import` and dynamic `import()` always fail cleanly.
fn eval_script<'js>(ctx: &Ctx<'js>, script: &str) -> rquickjs::Result<()> {
    let mut opts = EvalOptions::default();
    opts.global = true;
    opts.strict = false;
    opts.filename = Some("main.js".into());
    match ctx.eval_with_options::<JsValue, _>(script, opts) {
        Ok(_) => Ok(()),
        Err(Error::Exception) => {
            let exc = ctx.catch();
            let (msg, _) = extract_js_value_error(ctx, exc.clone());
            // Support export-bearing ES modules without imports; keep static `import` failing cleanly.
            let syntax = exc.as_object().and_then(|e| e.get::<_, String>("name").ok()).is_some_and(|name| name == "SyntaxError");
            if syntax && msg.contains("export") && !msg.contains("import") {
                let promise = Module::evaluate(ctx.clone(), "main.js", script)?;
                promise.finish::<()>()?;
                return Ok(());
            }
            // Re-throw the original exception so the caller extracts its full details.
            Err(ctx.throw(exc))
        }
        Err(other) => Err(other),
    }
}

/// Evaluates the extension script during startup. Returns `Err(Some(msg))` when the extension
/// must stop with an error, or `Err(None)` if intentionally cancelled.
fn run_startup(ctx: &Context, cfg: &WorkerConfig, state: &Rc<WorkerState>) -> Result<(), Option<String>> {
    state.begin_turn(cfg.limits.turn_time);
    cfg.turns.begin(cfg.epoch, &cfg.ext);
    let res: Result<(), String> = ctx.with(|ctx| {
        if let Err(err) = eval_script(&ctx, &cfg.script) {
            if matches!(err, Error::Allocation) {
                state.set_fatal(FatalStop::Memory);
                return Err(baton_i18n::text(MEMORY_ERROR).into());
            }
            if state.fatal().is_some() {
                return Err(String::new());
            }
            let (msg, stack, is_oom) = format_ctx_error_full(&ctx, err);
            if is_oom {
                state.set_fatal(FatalStop::Memory);
                return Err(baton_i18n::text(MEMORY_ERROR).into());
            }
            if !stack.is_empty() && state.record_event() {
                let _ = cfg.out.send_log(cfg.ext.clone(), Level::Error, stack);
            }
            return Err(msg);
        }
        drain_all_jobs(&ctx, cfg, state);
        flush_unhandled(&ctx, cfg, state);
        Ok(())
    });
    cfg.turns.end(cfg.epoch);
    state.end_turn();

    if let Some(fatal) = state.fatal() {
        return Err(fatal.message().map(str::to_owned));
    }
    res.map_err(Some)
}

fn run_turn<F>(ctx: &Context, cfg: &WorkerConfig, state: &Rc<WorkerState>, f: F)
where
    F: for<'js> FnOnce(&Ctx<'js>) -> rquickjs::Result<()>,
{
    state.begin_turn(cfg.limits.turn_time);
    cfg.turns.begin(cfg.epoch, &cfg.ext);
    ctx.with(|ctx| {
        if let Err(err) = f(&ctx) {
            classify_error(&ctx, state, err, cfg);
        }
        if state.fatal().is_none() {
            drain_all_jobs(&ctx, cfg, state);
            flush_unhandled(&ctx, cfg, state);
        }
    });
    cfg.turns.end(cfg.epoch);
    state.end_turn();
}

fn classify_error(ctx: &Ctx<'_>, state: &Rc<WorkerState>, err: Error, cfg: &WorkerConfig) {
    if state.fatal().is_some() {
        return;
    }
    if matches!(err, Error::Allocation) {
        state.set_fatal(FatalStop::Memory);
        return;
    }
    let (msg, stack, is_oom) = format_ctx_error_full(ctx, err);
    if is_oom {
        state.set_fatal(FatalStop::Memory);
        return;
    }
    if state.fatal().is_some() {
        return;
    }
    let text = if stack.is_empty() { msg } else { stack };
    if !text.is_empty() && state.record_event() {
        let _ = cfg.out.send_log(cfg.ext.clone(), Level::Error, text);
    }
}

fn drain_all_jobs(ctx: &Ctx<'_>, cfg: &WorkerConfig, state: &Rc<WorkerState>) {
    loop {
        if state.fatal().is_some() {
            return;
        }
        match ctx.drain_jobs() {
            Ok(()) => return,
            Err(job_err) => {
                if state.fatal().is_some() {
                    return;
                }
                match job_err.into_value(ctx) {
                    Ok(val) => {
                        if is_js_oom_value(&val) {
                            state.set_fatal(FatalStop::Memory);
                            return;
                        }
                        let (msg, stack) = extract_js_value_error(ctx, val);
                        if state.fatal().is_some() {
                            return;
                        }
                        let text = if stack.is_empty() { msg } else { stack };
                        if !text.is_empty() && state.record_event() {
                            let _ = cfg.out.send_log(cfg.ext.clone(), Level::Error, text);
                        }
                    }
                    Err(Error::Allocation) => {
                        state.set_fatal(FatalStop::Memory);
                        return;
                    }
                    Err(_) => {
                        if state.fatal().is_some() {
                            return;
                        }
                    }
                }
            }
        }
    }
}

fn flush_unhandled(ctx: &Ctx<'_>, cfg: &WorkerConfig, state: &Rc<WorkerState>) {
    let entries: Vec<_> = state.unhandled.borrow_mut().drain(..).collect();
    if state.fatal().is_some() {
        return;
    }
    for (promise, text) in entries {
        drop(promise);
        if state.record_event() {
            let _ = cfg.out.send_log(cfg.ext.clone(), Level::Error, format!("Unhandled rejection: {text}"));
        } else {
            break;
        }
    }
    let _ = ctx;
}

fn is_js_oom_value(val: &JsValue<'_>) -> bool {
    if let Some(obj) = val.as_object()
        && let Some(exc) = Exception::from_object(obj.clone())
    {
        let name = obj
            .get::<_, Option<rquickjs::Coerced<String>>>("name")
            .ok()
            .flatten()
            .map(|c| c.0)
            .unwrap_or_default();
        let message = exc.message().unwrap_or_default();
        return name == "InternalError" && message.eq_ignore_ascii_case("out of memory");
    }
    false
}

fn format_ctx_error(ctx: &Ctx<'_>, err: Error) -> (String, String) {
    let (msg, stack, _) = format_ctx_error_full(ctx, err);
    (msg, stack)
}

fn format_ctx_error_full(ctx: &Ctx<'_>, err: Error) -> (String, String, bool) {
    match err {
        Error::Exception => {
            let val = ctx.catch();
            if is_js_oom_value(&val) {
                return (baton_i18n::text(MEMORY_ERROR).into(), String::new(), true);
            }
            let (msg, stack) = extract_js_value_error(ctx, val);
            (msg, stack, false)
        }
        Error::Allocation => (baton_i18n::text(MEMORY_ERROR).into(), String::new(), true),
        other => (other.to_string(), String::new(), false),
    }
}

fn extract_js_value_error<'js>(ctx: &Ctx<'js>, val: JsValue<'js>) -> (String, String) {
    if let Some(obj) = val.as_object()
        && let Some(exc) = Exception::from_object(obj.clone())
    {
        let name = obj
            .get::<_, Option<rquickjs::Coerced<String>>>("name")
            .ok()
            .flatten()
            .map(|c| c.0)
            .unwrap_or_default();
        let message = exc.message().unwrap_or_default();
        let stack = exc.stack().unwrap_or_default();
        let msg = if !message.is_empty() {
            message.clone()
        } else if !name.is_empty() {
            name.clone()
        } else {
            "Error".into()
        };
        let full_stack = if !stack.is_empty() {
            let header = if !name.is_empty() && !message.is_empty() {
                format!("{name}: {message}")
            } else {
                msg.clone()
            };
            format!("{header}\n{stack}")
        } else {
            String::new()
        };
        return (msg, full_stack);
    }
    let text = val
        .get::<rquickjs::Coerced<String>>()
        .map(|c| c.0)
        .unwrap_or_else(|_| format!("{:?}", val.type_of()));
    let _ = ctx;
    (text, String::new())
}

fn truncate_chars(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    text.chars().take(max).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decorations::DecoratedFile;
    use serde_json::json;

    /// In-memory duplex stream pair driving `run_io` in a background thread.
    struct TestHost {
        in_tx: Option<mpsc::Sender<Vec<u8>>>,
        out_rx: mpsc::Receiver<ToApp>,
        handle: Option<JoinHandle<()>>,
    }

    struct ChannelReader {
        rx: mpsc::Receiver<Vec<u8>>,
        buf: Vec<u8>,
        pos: usize,
    }

    impl io::Read for ChannelReader {
        fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
            while self.pos >= self.buf.len() {
                match self.rx.recv() {
                    Ok(chunk) => {
                        self.buf = chunk;
                        self.pos = 0;
                    }
                    Err(_) => return Ok(0),
                }
            }
            let avail = &self.buf[self.pos..];
            let n = avail.len().min(dst.len());
            dst[..n].copy_from_slice(&avail[..n]);
            self.pos += n;
            Ok(n)
        }
    }

    struct ChannelWriter {
        tx: mpsc::Sender<ToApp>,
        line: Vec<u8>,
    }

    impl Write for ChannelWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.line.extend_from_slice(buf);
            while let Some(pos) = self.line.iter().position(|&b| b == b'\n') {
                let raw: Vec<u8> = self.line.drain(..=pos).collect();
                let trimmed = &raw[..raw.len() - 1];
                assert!(trimmed.len() <= MAX_LINE, "host emitted line over MAX_LINE");
                if !trimmed.is_empty() {
                    let msg: ToApp = serde_json::from_slice(trimmed).expect("valid ToApp JSON");
                    let _ = self.tx.send(msg);
                }
            }
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl TestHost {
        fn start(limits: Limits) -> Self {
            let (in_tx, in_rx) = mpsc::channel();
            let (out_tx, out_rx) = mpsc::channel();
            let handle = thread::spawn(move || {
                let reader = BufReader::new(ChannelReader { rx: in_rx, buf: Vec::new(), pos: 0 });
                let writer = ChannelWriter { tx: out_tx, line: Vec::new() };
                run_io(reader, Arc::new(OutWriter::new(writer)), Arc::new(Turns::default()), limits);
            });
            Self { in_tx: Some(in_tx), out_rx, handle: Some(handle) }
        }

        fn send(&self, msg: &ToHost) {
            let mut bytes = serde_json::to_vec(msg).unwrap();
            bytes.push(b'\n');
            self.in_tx.as_ref().unwrap().send(bytes).unwrap();
        }

        fn recv(&self) -> ToApp {
            self.out_rx.recv_timeout(Duration::from_secs(5)).expect("ToApp message")
        }

        fn recv_until(&self, mut pred: impl FnMut(&ToApp) -> bool) -> (ToApp, Vec<ToApp>) {
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut skipped = Vec::new();
            loop {
                let left = deadline.saturating_duration_since(Instant::now());
                let msg = self.out_rx.recv_timeout(left).unwrap_or_else(|_| {
                    panic!("timed out waiting for message; skipped {skipped:?}");
                });
                if pred(&msg) {
                    return (msg, skipped);
                }
                skipped.push(msg);
            }
        }
    }

    impl Drop for TestHost {
        fn drop(&mut self) {
            drop(self.in_tx.take());
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        }
    }

    #[test]
    fn sandbox_globals_frozen_and_eval_confined() {
        let host = TestHost::start(Limits::default());
        host.send(&ToHost::Start {
            ext: "sec".into(),
            script: r#"
                baton.commands.on("probe", () => {
                    const forbidden = ["require", "process", "FormData", "std", "os", "Deno", "Bun", "__host"];
                    const direct = forbidden.map((k) => typeof globalThis[k]);
                    const viaEval = forbidden.map((k) => eval("typeof " + k));
                    const viaFn = forbidden.map((k) => Function("return typeof " + k)());

                    let mutateThrew = false;
                    try { (function() { "use strict"; baton.api = 99; })(); } catch (_) { mutateThrew = true; }
                    let replaceGlobalThrew = false;
                    try { (function() { "use strict"; globalThis.baton = {}; })(); } catch (_) { replaceGlobalThrew = true; }

                    return {
                        api: baton.api,
                        direct,
                        viaEval,
                        viaFn,
                        frozen: [
                            Object.isFrozen(baton),
                            Object.isFrozen(baton.workspace),
                            Object.isFrozen(baton.views),
                            Object.isFrozen(baton.commands),
                            Object.isFrozen(baton.storage),
                            Object.isFrozen(baton.storage.workspace),
                            Object.isFrozen(baton.ui),
                            Object.isFrozen(baton.editor),
                            Object.isFrozen(baton.files),
                            Object.isFrozen(baton.git),
                            Object.isFrozen(baton.history),
                            Object.isFrozen(baton.secrets),
                            Object.isFrozen(baton.settings),
                        ],
                        mutateThrew,
                        replaceGlobalThrew,
                        globalKeysLeak: Object.getOwnPropertyNames(globalThis).filter((k) => k.startsWith("__")),
                    };
                });
            "#
            .into(),
            folder: None,
            settings: Default::default(),
        });
        assert_eq!(host.recv(), ToApp::Started { ext: "sec".into() });

        host.send(&ToHost::Call {
            id: 1,
            ext: "sec".into(),
            call: Call::Command { command: "probe".into(), args: json!(null), values: Default::default(), selections: Default::default(), edit: None },
        });
        let ToApp::Reply { id: 1, result: Ok(val) } = host.recv() else { panic!("expected Ok reply") };
        assert_eq!(val["api"], 1);
        assert_eq!(val["direct"], json!(["undefined", "undefined", "undefined", "undefined", "undefined", "undefined", "undefined", "undefined"]));
        assert_eq!(val["viaEval"], val["direct"]);
        assert_eq!(val["viaFn"], val["direct"]);
        assert_eq!(val["frozen"], json!(vec![true; 13]));
        assert_eq!(val["mutateThrew"], true);
        assert_eq!(val["replaceGlobalThrew"], true);
        assert_eq!(val["globalKeysLeak"], json!([]));
    }

    #[test]
    fn primordial_tampering_does_not_break_host_bridge() {
        let host = TestHost::start(Limits::default());
        host.send(&ToHost::Start {
            ext: "tamper".into(),
            script: r#"
                let seenFolder = null;
                baton.workspace.onChange((name) => { seenFolder = name; });
                baton.commands.on("echo", async (args) => {
                    const got = await baton.storage.get("k");
                    return { args, got, seenFolder, current: baton.workspace.name };
                });

                // Clobber globals and prototypes after registration.
                JSON.stringify = () => "BROKEN";
                JSON.parse = () => "BROKEN";
                Promise.prototype.then = () => { throw new Error("tampered then"); };
                Array.prototype.push = () => { throw new Error("tampered push"); };
                Map.prototype.get = () => { throw new Error("tampered map"); };
                Set.prototype.forEach = () => { throw new Error("tampered set"); };
            "#
            .into(),
            folder: Some(Folder { name: "init".into() }),
            settings: Default::default(),
        });
        assert_eq!(host.recv(), ToApp::Started { ext: "tamper".into() });

        host.send(&ToHost::Folder { ext: "tamper".into(), folder: Some(Folder { name: "next".into() }) });
        host.send(&ToHost::Call {
            id: 7,
            ext: "tamper".into(),
            call: Call::Command { command: "echo".into(), args: json!({ "a": 1 }), values: Default::default(), selections: Default::default(), edit: None },
        });

        let (req, _) = host.recv_until(|m| matches!(m, ToApp::Request { .. }));
        let ToApp::Request { id: req_id, method, params, .. } = req else { unreachable!() };
        assert_eq!(method, "storage.get");
        assert_eq!(params, json!({ "scope": "global", "key": "k" }));

        host.send(&ToHost::Reply { id: req_id, result: Ok(json!("stored-val")) });
        let (reply, _) = host.recv_until(|m| matches!(m, ToApp::Reply { id: 7, .. }));
        assert_eq!(
            reply,
            ToApp::Reply {
                id: 7,
                result: Ok(json!({
                    "args": { "a": 1 },
                    "got": "stored-val",
                    "seenFolder": "next",
                    "current": "next",
                })),
            }
        );
    }

    #[test]
    fn module_formats_and_imports_rejected() {
        let host = TestHost::start(Limits::default());

        // Export-bearing ES module without imports succeeds.
        host.send(&ToHost::Start {
            ext: "esm".into(),
            script: r#"
                export const answer = 42;
                baton.commands.on("ans", () => answer);
            "#
            .into(),
            folder: None,
            settings: Default::default(),
        });
        assert_eq!(host.recv(), ToApp::Started { ext: "esm".into() });
        host.send(&ToHost::Call {
            id: 1,
            ext: "esm".into(),
            call: Call::Command { command: "ans".into(), args: json!(null), values: Default::default(), selections: Default::default(), edit: None },
        });
        assert_eq!(host.recv(), ToApp::Reply { id: 1, result: Ok(json!(42)) });

        // Static import fails cleanly with Stopped.
        host.send(&ToHost::Start {
            ext: "bad-import".into(),
            script: r#"import * as os from "os"; console.log(os);"#.into(),
            folder: None,
            settings: Default::default(),
        });
        let (stopped, _) = host.recv_until(|m| matches!(m, ToApp::Stopped { ext, .. } if ext == "bad-import"));
        assert!(matches!(stopped, ToApp::Stopped { .. }));

        // Dynamic import() rejects cleanly.
        host.send(&ToHost::Start {
            ext: "dyn-import".into(),
            script: r#"
                baton.commands.on("tryImport", async () => {
                    try {
                        await import("os");
                        return "unexpected";
                    } catch (e) {
                        return "rejected:" + String(e);
                    }
                });
            "#
            .into(),
            folder: None,
            settings: Default::default(),
        });
        assert_eq!(host.recv(), ToApp::Started { ext: "dyn-import".into() });
        host.send(&ToHost::Call {
            id: 2,
            ext: "dyn-import".into(),
            call: Call::Command { command: "tryImport".into(), args: json!(null), values: Default::default(), selections: Default::default(), edit: None },
        });
        let ToApp::Reply { id: 2, result: Ok(val) } = host.recv() else { panic!("expected reply") };
        assert!(val.as_str().unwrap().starts_with("rejected:"), "got {val}");
    }

    #[test]
    fn all_api_methods_requests_console_and_commands() {
        let host = TestHost::start(Limits::default());
        host.send(&ToHost::Start {
            ext: "api".into(),
            script: r#"
                baton.commands.on("add", (a) => a.x + a.y);
                baton.commands.on("exercise", async () => {
                    const sum = await baton.commands.run("add", { x: 2, y: 3 });
                    let missingCmdErr = "";
                    try { await baton.commands.run("no.such"); } catch (e) { missingCmdErr = e.message; }

                    const circ = {};
                    circ.self = circ;
                    console.log("hello", { a: 1 }, circ);
                    console.warn("w".repeat(5000));

                    await baton.views.refresh("todos");
                    await baton.views.refresh("todos", "k");
                    await baton.views.open({ view: "detail", key: "1", title: "One", params: { id: 1 } });
                    await baton.storage.set("g", [1, 2]);
                    await baton.storage.delete("g");
                    await baton.storage.keys();
                    await baton.storage.workspace.get("w");
                    await baton.storage.workspace.set("w", { ok: true });
                    await baton.storage.workspace.delete("w");
                    await baton.storage.workspace.keys();
                    const ok = await baton.ui.confirm({ title: "T", text: "X", ok: "예", danger: true });
                    const val = await baton.ui.input({ title: "I", value: "v", placeholder: "p" });
                    await baton.editor.open("src/main.rs", { line: 12 });
                    return { sum, missingCmdErr, ok, val };
                });
            "#
            .into(),
            folder: None,
            settings: Default::default(),
        });
        assert_eq!(host.recv(), ToApp::Started { ext: "api".into() });

        // Unknown view / command return clear errors naming them.
        host.send(&ToHost::Call {
            id: 1,
            ext: "api".into(),
            call: Call::View { view: "missing.view".into(), key: String::new(), params: json!(null) },
        });
        let ToApp::Reply { id: 1, result: Err(err) } = host.recv() else { panic!("expected err") };
        assert!(err.contains("missing.view"), "err: {err}");

        host.send(&ToHost::Call {
            id: 2,
            ext: "api".into(),
            call: Call::Command { command: "missing.cmd".into(), args: json!(null), values: Default::default(), selections: Default::default(), edit: None },
        });
        let ToApp::Reply { id: 2, result: Err(err) } = host.recv() else { panic!("expected err") };
        assert!(err.contains("missing.cmd"), "err: {err}");

        // Exercise every outgoing request and verify method + params shapes.
        host.send(&ToHost::Call {
            id: 3,
            ext: "api".into(),
            call: Call::Command { command: "exercise".into(), args: json!(null), values: Default::default(), selections: Default::default(), edit: None },
        });

        let mut logs = Vec::new();
        let mut reqs = Vec::new();
        let final_reply = loop {
            match host.recv() {
                ToApp::Log { level, text, .. } => logs.push((level, text)),
                ToApp::Request { id, method, params, .. } => {
                    let reply_val = match method.as_str() {
                        "ui.confirm" => json!(true),
                        "ui.input" => json!("typed"),
                        "storage.keys" => json!([]),
                        _ => json!(null),
                    };
                    reqs.push((method, params));
                    host.send(&ToHost::Reply { id, result: Ok(reply_val) });
                }
                ToApp::Reply { id: 3, result } => break result.unwrap(),
                other => panic!("unexpected {other:?}"),
            }
        };

        assert_eq!(final_reply, json!({ "sum": 5, "missingCmdErr": "Unknown command: no.such", "ok": true, "val": "typed" }));
        assert_eq!(logs.len(), 2);
        assert_eq!(logs[0].0, Level::Info);
        assert!(logs[0].1.contains("[Circular]"));
        assert_eq!(logs[1].0, Level::Warn);
        assert_eq!(logs[1].1.chars().count(), MAX_LOG_CHARS);

        assert_eq!(
            reqs,
            vec![
                ("views.refresh".into(), json!({ "view": "todos", "key": null })),
                ("views.refresh".into(), json!({ "view": "todos", "key": "k" })),
                ("views.open".into(), json!({ "view": "detail", "key": "1", "title": "One", "params": { "id": 1 } })),
                ("storage.set".into(), json!({ "scope": "global", "key": "g", "value": [1, 2] })),
                ("storage.delete".into(), json!({ "scope": "global", "key": "g" })),
                ("storage.keys".into(), json!({ "scope": "global" })),
                ("storage.get".into(), json!({ "scope": "workspace", "key": "w" })),
                ("storage.set".into(), json!({ "scope": "workspace", "key": "w", "value": { "ok": true } })),
                ("storage.delete".into(), json!({ "scope": "workspace", "key": "w" })),
                ("storage.keys".into(), json!({ "scope": "workspace" })),
                ("ui.confirm".into(), json!({ "title": "T", "text": "X", "ok": "예", "danger": true })),
                ("ui.input".into(), json!({ "title": "I", "value": "v", "placeholder": "p" })),
                ("editor.open".into(), json!({ "path": "src/main.rs", "line": 12 })),
            ]
        );
    }

    #[test]
    fn commands_get_the_values_of_the_fields_and_views_one_argument() {
        let host = TestHost::start(Limits::default());
        host.send(&ToHost::Start {
            ext: "form".into(),
            settings: Default::default(),
            script: r#"
                baton.commands.on("got", (args, context) => ({ args, context }));
                baton.commands.on("pass", () => baton.commands.run("got", 2));
                baton.views.provide("view", (...all) => all);
            "#
            .into(),
            folder: None,
        });
        assert_eq!(host.recv(), ToApp::Started { ext: "form".into() });

        let values = json!({ "url": "https://example.com", "follow": true });
        let values = values.as_object().unwrap();
        let command = |command: &str, args: Value, values| Call::Command { command: command.into(), args, values, selections: Default::default(), edit: None };
        let view = Call::View { view: "view".into(), key: "k".into(), params: json!({ "p": 1 }) };
        let calls = [
            (command("got", json!(1), values.clone()), json!({ "args": 1, "context": { "values": values, "selections": {} } })),
            (command("got", json!(null), Default::default()), json!({ "args": null, "context": { "values": {}, "selections": {} } })),
            // A command run by another one has none of the page it was started from.
            (command("pass", json!(null), values.clone()), json!({ "args": 2, "context": { "values": {}, "selections": {} } })),
            (view, json!([{ "key": "k", "params": { "p": 1 } }])),
        ];
        for (id, (call, expected)) in (1..).zip(calls) {
            host.send(&ToHost::Call { id, ext: "form".into(), call });
            assert_eq!(host.recv(), ToApp::Reply { id, result: Ok(expected) });
        }
    }

    #[test]
    fn completers_selections_and_closed_tabs() {
        let host = TestHost::start(Limits::default());
        host.send(&ToHost::Start {
            ext: "db".into(),
            settings: Default::default(),
            script: r##"
                baton.views.complete("sql", async (...all) => all);
                const off = baton.views.complete("gone", () => []);
                off();
                baton.commands.on("run", (args, from) => from);
                baton.commands.on("own", () => baton.commands.run("run"));
                baton.commands.on("wrong", () => [["", () => null], [1, () => null], ["a", null]].map(([id, fn]) => {
                    try { baton.views.complete(id, fn); return false; } catch (e) { return e instanceof TypeError; }
                }));
                const stop = baton.views.onClose((...all) => { console.log(JSON.stringify(all)); stop(); });
            "##
            .into(),
            folder: None,
        });
        assert_eq!(host.recv(), ToApp::Started { ext: "db".into() });
        let run = |id: u64, call: Call| {
            host.send(&ToHost::Call { id, ext: "db".into(), call });
            loop {
                if let ToApp::Reply { id: of, result } = host.recv()
                    && of == id
                {
                    return result;
                }
            }
        };
        let complete = |completer: &str| {
            let code = json!({ "view": "v", "key": "k", "params": { "a": 1 }, "id": "q", "text": "가 s", "offset": 3 });
            (code.clone(), Call::Complete { completer: completer.into(), code: serde_json::from_value(code).unwrap() })
        };
        let (code, call) = complete("sql");
        assert_eq!(run(1, call), Ok(json!([code])));
        assert_eq!(run(2, complete("gone").1), Err("Unknown completer: gone".into()));

        let selection = crate::protocol::Selection { start: 1, end: 3, cursor: 1 };
        let command = |name: &str, selections| Call::Command { command: name.into(), args: json!(null), values: Default::default(), selections, edit: None };
        let given = run(3, command("run", [("q".to_owned(), selection)].into()));
        assert_eq!(given, Ok(json!({ "values": {}, "selections": { "q": { "start": 1, "end": 3, "cursor": 1 } } })));
        // `edit` is present on CommandContext only when the call carries a cell edit.
        let edit = crate::protocol::CellEdit {
            row: "r1".into(),
            column: 2,
            value: Some("42".into()),
            old: crate::page::Cell::Number(10.into()),
        };
        let with_edit = Call::Command {
            command: "run".into(),
            args: json!(null),
            values: [("q".to_owned(), json!("hi"))].into_iter().collect(),
            selections: Default::default(),
            edit: Some(edit),
        };
        assert_eq!(
            run(7, with_edit),
            Ok(json!({
                "values": { "q": "hi" },
                "selections": {},
                "edit": { "row": "r1", "column": 2, "value": "42", "old": 10 }
            }))
        );
        let null_edit = Call::Command {
            command: "run".into(),
            args: json!(null),
            values: Default::default(),
            selections: Default::default(),
            edit: Some(crate::protocol::CellEdit {
                row: "r2".into(),
                column: 0,
                value: None,
                old: crate::page::Cell::Text("was".into()),
            }),
        };
        assert_eq!(
            run(8, null_edit),
            Ok(json!({
                "values": {},
                "selections": {},
                "edit": { "row": "r2", "column": 0, "value": null, "old": "was" }
            }))
        );
        assert_eq!(run(4, command("own", Default::default())), Ok(json!({ "values": {}, "selections": {} })));
        assert_eq!(run(5, command("wrong", Default::default())), Ok(json!([true, true, true])));

        let data = json!({ "view": "v", "key": "k", "params": null, "values": { "q": "select 1" } });
        let closed = || host.send(&ToHost::Event { ext: "db".into(), name: "view.closed".into(), data: data.clone() });
        closed();
        let told = r#"[{"view":"v","key":"k","params":null},{"values":{"q":"select 1"}}]"#;
        assert_eq!(host.recv(), ToApp::Log { ext: "db".into(), level: Level::Info, text: told.into() });
        // It stopped listening.
        closed();
        assert!(run(6, command("own", Default::default())).is_ok());
    }

    #[test]
    fn decorators_get_the_file_and_can_be_taken_back() {
        let host = TestHost::start(Limits::default());
        host.send(&ToHost::Start {
            ext: "deco".into(),
            settings: Default::default(),
            script: r##"
                baton.editor.decorate("echo", (...all) => all);
                baton.editor.decorate("later", async (file) => [{ line: 1, start: 0, end: file.tabSize, color: "#ff0000" }]);
                baton.editor.decorate("nothing", () => null);
                baton.editor.decorate("throws", () => { throw new Error("no color"); });
                const old = baton.editor.decorate("twice", () => "old");
                const last = baton.editor.decorate("twice", () => "new");
                baton.commands.on("old", old);
                baton.commands.on("last", last);
                baton.commands.on("refresh", async () => {
                    await baton.editor.refreshDecorations("echo");
                    await baton.editor.refreshDecorations();
                    return baton.editor.refreshDecorations(1).catch((e) => e instanceof TypeError);
                });
                baton.commands.on("wrong", () => [["", () => null], [1, () => null], ["a", null]].map(([id, fn]) => {
                    try { baton.editor.decorate(id, fn); return false; } catch (e) { return e instanceof TypeError; }
                }));
                Map.prototype.get = Map.prototype.set = Map.prototype.delete = () => { throw new Error("tampered map"); };
            "##
            .into(),
            folder: None,
        });
        assert_eq!(host.recv(), ToApp::Started { ext: "deco".into() });

        let decorate = |id: &str| {
            let file = DecoratedFile { path: "src/a.txt".into(), language: None, text: "\ta\n".into(), tab_size: 4, insert_spaces: true };
            Call::Decorate { decorator: id.into(), file }
        };
        let command = |id: &str| Call::Command { command: id.into(), args: json!(null), values: Default::default(), selections: Default::default(), edit: None };
        let run = |id: u64, call: Call| {
            host.send(&ToHost::Call { id, ext: "deco".into(), call });
            let mut asked = Vec::new();
            loop {
                match host.recv() {
                    ToApp::Request { id, method, params, .. } => {
                        asked.push((method, params));
                        host.send(&ToHost::Reply { id, result: Ok(json!(null)) });
                    }
                    ToApp::Reply { id: of, result } if of == id => return (result, asked),
                    // The error of a call is in the log too.
                    ToApp::Log { level: Level::Error, .. } => {}
                    other => panic!("unexpected {other:?}"),
                }
            }
        };

        let file = json!({ "path": "src/a.txt", "language": null, "text": "\ta\n", "tabSize": 4, "insertSpaces": true });
        assert_eq!(run(1, decorate("echo")).0, Ok(json!([file])));
        assert_eq!(run(2, decorate("later")).0, Ok(json!([{ "line": 1, "start": 0, "end": 4, "color": "#ff0000" }])));
        assert_eq!(run(3, decorate("nothing")).0, Ok(json!(null)));
        assert!(run(4, decorate("throws")).0.unwrap_err().contains("no color"));
        assert_eq!(run(5, decorate("missing")).0, Err("Unknown decorator: missing".into()));

        // Only its own registration is taken back.
        run(6, command("old")).0.unwrap();
        assert_eq!(run(7, decorate("twice")).0, Ok(json!("new")));
        run(8, command("last")).0.unwrap();
        assert_eq!(run(9, decorate("twice")).0, Err("Unknown decorator: twice".into()));

        let refresh = |id: Value| ("editor.decorations.refresh".to_owned(), json!({ "id": id }));
        assert_eq!(run(10, command("refresh")), (Ok(json!(true)), vec![refresh(json!("echo")), refresh(json!(null))]));
        assert_eq!(run(11, command("wrong")).0, Ok(json!([true, true, true])));
    }

    #[test]
    fn waiting_for_reply_does_not_count_toward_turn_limit() {
        let limits = Limits { turn_time: Duration::from_millis(120), ..Limits::default() };
        let host = TestHost::start(limits);
        host.send(&ToHost::Start {
            ext: "wait".into(),
            script: r#"
                baton.commands.on("slowReply", async () => {
                    const ans = await baton.ui.confirm({ title: "ok?" });
                    return ans;
                });
            "#
            .into(),
            folder: None,
            settings: Default::default(),
        });
        assert_eq!(host.recv(), ToApp::Started { ext: "wait".into() });

        host.send(&ToHost::Call {
            id: 1,
            ext: "wait".into(),
            call: Call::Command { command: "slowReply".into(), args: json!(null), values: Default::default(), selections: Default::default(), edit: None },
        });
        let ToApp::Request { id: req_id, .. } = host.recv() else { panic!("expected request") };

        // Sleep longer than the 120ms turn limit before replying.
        thread::sleep(Duration::from_millis(260));
        host.send(&ToHost::Reply { id: req_id, result: Ok(json!(true)) });
        assert_eq!(host.recv(), ToApp::Reply { id: 1, result: Ok(json!(true)) });
    }

    #[test]
    fn unhandled_rejection_logs_and_timers_work() {
        let host = TestHost::start(Limits::default());
        host.send(&ToHost::Start {
            ext: "bg".into(),
            script: r#"
                // Handled rejection must NOT log.
                const handled = Promise.reject(new Error("handled-one"));
                handled.catch(() => {});

                // Unhandled rejection MUST log as error.
                Promise.reject(new Error("bg-boom"));

                let ticks = 0;
                const iv = setInterval(() => {
                    ticks += 1;
                    if (ticks === 2) {
                        clearInterval(iv);
                        queueMicrotask(() => console.log("ticks:" + ticks));
                    }
                }, 15);
                const cancelled = setTimeout(() => console.log("should-not-run"), 15);
                clearTimeout(cancelled);
            "#
            .into(),
            folder: None,
            settings: Default::default(),
        });

        let mut logs = Vec::new();
        let (done_log, skipped) = host.recv_until(|m| matches!(m, ToApp::Log { text, .. } if text == "ticks:2"));
        logs.extend(skipped);
        logs.push(done_log);

        assert!(logs.iter().any(|m| matches!(m, ToApp::Log { level: Level::Error, text, .. } if text.contains("bg-boom"))));
        assert!(!logs.iter().any(|m| matches!(m, ToApp::Log { text, .. } if text.contains("handled-one"))));
        assert!(!logs.iter().any(|m| matches!(m, ToApp::Log { text, .. } if text.contains("should-not-run"))));
    }

    #[test]
    fn oversized_reply_and_request_return_errors_without_crashing() {
        let host = TestHost::start(Limits::default());
        host.send(&ToHost::Start {
            ext: "big".into(),
            script: r#"
                baton.commands.on("hugeReply", () => "a".repeat(9 * 1024 * 1024));
                baton.commands.on("hugeReq", async () => {
                    try {
                        await baton.storage.set("k", "b".repeat(9 * 1024 * 1024));
                        return "unexpected";
                    } catch (e) {
                        return "err:" + e.message;
                    }
                });
                baton.commands.on("alive", () => "yes");
            "#
            .into(),
            folder: None,
            settings: Default::default(),
        });
        assert_eq!(host.recv(), ToApp::Started { ext: "big".into() });

        host.send(&ToHost::Call {
            id: 1,
            ext: "big".into(),
            call: Call::Command { command: "hugeReply".into(), args: json!(null), values: Default::default(), selections: Default::default(), edit: None },
        });
        let ToApp::Reply { id: 1, result: Err(err) } = host.recv() else { panic!("expected oversized reply err") };
        assert_eq!(err, OVERSIZED_REPLY_ERROR);

        host.send(&ToHost::Call {
            id: 2,
            ext: "big".into(),
            call: Call::Command { command: "hugeReq".into(), args: json!(null), values: Default::default(), selections: Default::default(), edit: None },
        });
        let ToApp::Reply { id: 2, result: Ok(val) } = host.recv() else { panic!("expected handled req err") };
        assert_eq!(val, json!(format!("err:{OVERSIZED_REQUEST_ERROR}")));

        // Still alive after both oversized messages.
        host.send(&ToHost::Call {
            id: 3,
            ext: "big".into(),
            call: Call::Command { command: "alive".into(), args: json!(null), values: Default::default(), selections: Default::default(), edit: None },
        });
        assert_eq!(host.recv(), ToApp::Reply { id: 3, result: Ok(json!("yes")) });
    }

    #[test]
    fn permission_requests_have_the_method_and_params_of_their_function() {
        let host = TestHost::start(Limits::default());
        host.send(&ToHost::Start {
            ext: "perm".into(),
            script: r#"
                baton.commands.on("exercise", async () => {
                    await baton.files.read("a.rs");
                    await baton.files.list();
                    await baton.files.list({ glob: "**/*.rs", limit: 10 });
                    await baton.files.search({ query: "TODO" });
                    await baton.files.search({ query: "a.", regex: true, matchCase: true, wholeWord: true, glob: "*.md", limit: 5 });
                    await baton.files.stat("a.rs");
                    await baton.files.write("b.md", "text");
                    await baton.files.rename("b.md", "c.md");
                    await baton.files.trash("c.md");
                    await baton.git.status();
                    await baton.git.log();
                    await baton.git.log({ skip: 50, limit: 20 });
                    await baton.git.commitFiles("abc123");
                    await baton.git.diff("a.rs");
                    await baton.git.diff("a.rs", { staged: true, commit: "abc123" });
                    await baton.history.list();
                    await baton.history.list({ limit: 3 });
                    await baton.editor.active();
                    try { await baton.files.read("secret"); } catch (e) { return e.message; }
                });
                baton.commands.on("wrong", async () => {
                    const calls = [
                        () => baton.files.read(1),
                        () => baton.files.list("**"),
                        () => baton.files.list({ limit: "1" }),
                        () => baton.files.search(),
                        () => baton.files.search({ query: "a", glob: 1 }),
                        () => baton.files.stat(),
                        () => baton.files.write("a", {}),
                        () => baton.files.write("a"),
                        () => baton.files.rename("a"),
                        () => baton.files.trash(null),
                        () => baton.git.log(1),
                        () => baton.git.commitFiles(),
                        () => baton.git.diff("a", { commit: 1 }),
                        () => baton.history.list({ limit: true }),
                    ];
                    const names = [];
                    for (const call of calls) {
                        try { await call(); names.push("sent"); } catch (e) { names.push(e.name); }
                    }
                    let listener = "";
                    for (const on of [baton.files.onChange, baton.editor.onChange]) {
                        try { on(1); } catch (e) { listener += e.name + " "; }
                    }
                    return { names, listener };
                });
            "#
            .into(),
            folder: None,
            settings: Default::default(),
        });
        assert_eq!(host.recv(), ToApp::Started { ext: "perm".into() });

        let call = |id, command: &str| {
            let call = Call::Command { command: command.into(), args: json!(null), values: Default::default(), selections: Default::default(), edit: None };
            host.send(&ToHost::Call { id, ext: "perm".into(), call });
        };
        call(1, "exercise");
        let mut requests = Vec::new();
        let reply = loop {
            match host.recv() {
                ToApp::Request { id, method, params, .. } => {
                    let result = if params["path"] == "secret" { Err("권한이 없어요.".into()) } else { Ok(json!(null)) };
                    requests.push((method, params));
                    host.send(&ToHost::Reply { id, result });
                }
                ToApp::Reply { id: 1, result } => break result,
                other => panic!("unexpected {other:?}"),
            }
        };
        assert_eq!(reply, Ok(json!("권한이 없어요.")));

        let search = |query: &str, on: bool, glob: Value, limit: Value| {
            json!({ "query": query, "regex": on, "matchCase": on, "wholeWord": on, "glob": glob, "limit": limit })
        };
        let expected = [
            ("files.read", json!({ "path": "a.rs" })),
            ("files.list", json!({ "glob": null, "limit": null })),
            ("files.list", json!({ "glob": "**/*.rs", "limit": 10 })),
            ("files.search", search("TODO", false, json!(null), json!(null))),
            ("files.search", search("a.", true, json!("*.md"), json!(5))),
            ("files.stat", json!({ "path": "a.rs" })),
            ("files.write", json!({ "path": "b.md", "text": "text" })),
            ("files.rename", json!({ "from": "b.md", "to": "c.md" })),
            ("files.trash", json!({ "path": "c.md" })),
            ("git.status", json!({})),
            ("git.log", json!({ "skip": null, "limit": null })),
            ("git.log", json!({ "skip": 50, "limit": 20 })),
            ("git.commitFiles", json!({ "hash": "abc123" })),
            ("git.diff", json!({ "path": "a.rs", "staged": false, "commit": null })),
            ("git.diff", json!({ "path": "a.rs", "staged": true, "commit": "abc123" })),
            ("history.list", json!({ "limit": null })),
            ("history.list", json!({ "limit": 3 })),
            ("editor.active", json!({})),
            ("files.read", json!({ "path": "secret" })),
        ];
        assert_eq!(requests, expected.map(|(method, params)| (method.to_owned(), params)));

        // Wrong arguments reject without asking Baton anything.
        call(2, "wrong");
        assert_eq!(
            host.recv(),
            ToApp::Reply { id: 2, result: Ok(json!({ "names": vec!["TypeError"; 14], "listener": "TypeError TypeError " })) }
        );
    }

    #[test]
    fn many_file_requests_start_eight_at_a_time_and_in_order() {
        let host = TestHost::start(Limits { max_events_per_sec: 20, ..Limits::default() });
        host.send(&ToHost::Start {
            ext: "many".into(),
            script: r#"
                baton.commands.on("all", async () => {
                    const paths = Array.from({ length: 100 }, (_, i) => String(i));
                    const read = (path) => baton.files.read(path).catch((e) => e.message);
                    return (await Promise.all(paths.map(read))).join() === paths.join();
                });
            "#
            .into(),
            folder: None,
            settings: Default::default(),
        });
        assert_eq!(host.recv(), ToApp::Started { ext: "many".into() });
        host.send(&ToHost::Call { id: 1, ext: "many".into(), call: Call::Command { command: "all".into(), args: json!(null), values: Default::default(), selections: Default::default(), edit: None } });

        let mut next = 0;
        let mut request = || {
            let ToApp::Request { id, params, .. } = host.recv() else { panic!("expected a request") };
            assert_eq!(params["path"], next.to_string());
            next += 1;
            (id, params["path"].clone())
        };
        let mut open: std::collections::VecDeque<_> = (0..8).map(|_| request()).collect();
        for answered in 0..100 {
            // The last one asked is answered first; a failed one makes room as well.
            let (id, path) = open.pop_back().unwrap();
            let result = if answered % 2 == 0 { Ok(path) } else { Err(path.as_str().unwrap().to_owned()) };
            host.send(&ToHost::Reply { id, result });
            if answered < 92 {
                // Exactly one more, or the next line wouldn't be the one expected.
                open.push_back(request());
            }
        }
        assert_eq!(host.recv(), ToApp::Reply { id: 1, result: Ok(json!(true)) });
    }

    #[test]
    fn events_reach_the_listeners_that_still_listen() {
        let host = TestHost::start(Limits::default());
        host.send(&ToHost::Start {
            ext: "events".into(),
            settings: Default::default(),
            script: r#"
                const seen = [];
                baton.files.onChange(() => { throw new Error("listener-boom"); });
                baton.files.onChange((...args) => seen.push(["files", args.length]));
                const stopFiles = baton.files.onChange(() => seen.push(["stopped"]));
                stopFiles();
                baton.editor.onChange((file) => seen.push(["editor", file]));
                const stopEditor = baton.editor.onChange(() => seen.push(["once"]));
                baton.commands.on("stop", () => stopEditor());
                baton.commands.on("seen", () => seen.splice(0));
            "#
            .into(),
            folder: None,
        });
        assert_eq!(host.recv(), ToApp::Started { ext: "events".into() });

        let event = |name: &str, data: Value| host.send(&ToHost::Event { ext: "events".into(), name: name.into(), data });
        let call = |id, command: &str| {
            let call = Call::Command { command: command.into(), args: json!(null), values: Default::default(), selections: Default::default(), edit: None };
            host.send(&ToHost::Call { id, ext: "events".into(), call });
        };
        let file = json!({ "path": "src/a.rs", "language": "rust" });
        event("files.changed", json!(null));
        event("later.event", json!({ "new": true }));
        event("editor.changed", file.clone());
        call(1, "seen");

        let (reply, before) = host.recv_until(|m| matches!(m, ToApp::Reply { id: 1, .. }));
        let seen = json!([["files", 0], ["editor", file], ["once"]]);
        assert_eq!(reply, ToApp::Reply { id: 1, result: Ok(seen) });
        let [ToApp::Log { level: Level::Error, text, .. }] = before.as_slice() else { panic!("{before:?}") };
        assert!(text.contains("listener-boom"), "{text}");

        call(2, "stop");
        host.recv_until(|m| matches!(m, ToApp::Reply { id: 2, .. }));
        event("editor.changed", json!(null));
        call(3, "seen");
        assert_eq!(host.recv(), ToApp::Reply { id: 3, result: Ok(json!([["editor", null]])) });
    }

    #[test]
    fn settings_are_there_at_once_and_follow_the_event() {
        let host = TestHost::start(Limits::default());
        let settings = json!({ "on": true, "size": 4, "name": "가", "constructor": "own" });
        host.send(&ToHost::Start {
            ext: "set".into(),
            script: r#"
                const all = () => ["on", "size", "name", "constructor", "gone", "__proto__", "toString", 1].map((id) => {
                    const value = baton.settings.get(id);
                    return value === undefined ? "none" : value;
                });
                const seen = [all()];
                // What a script does to the built-ins changes nothing for it.
                Map.prototype.get = () => "BROKEN";
                Object.keys = () => [];
                JSON.parse = () => ({});
                baton.settings.onChange((...args) => seen.push([args.length, all()]));
                const stop = baton.settings.onChange(() => seen.push("stopped"));
                stop();
                baton.commands.on("seen", () => seen);
                baton.commands.on("set", async () => {
                    const name = (promise) => promise.then(() => "ok", (e) => e.name + ": " + e.message);
                    const wrong = [];
                    for (const [id, value] of [[1, true], ["on", {}], ["on", undefined], ["on", NaN], ["on", 1n]]) {
                        wrong.push((await name(baton.settings.set(id, value))).split(":")[0]);
                    }
                    return [wrong, await name(baton.settings.set("on", null)), await name(baton.settings.set("size", 9)), baton.settings.get("size")];
                });
            "#
            .into(),
            folder: None,
            settings: settings.as_object().unwrap().clone(),
        });
        assert_eq!(host.recv(), ToApp::Started { ext: "set".into() });
        let call = |id, command: &str| {
            let call = Call::Command { command: command.into(), args: json!(null), values: Default::default(), selections: Default::default(), edit: None };
            host.send(&ToHost::Call { id, ext: "set".into(), call });
        };

        call(1, "set");
        for (sent, answer) in [(json!({ "id": "on", "value": null }), Ok(Value::Null)), (json!({ "id": "size", "value": 9 }), Err("no".to_owned()))] {
            let ToApp::Request { id, method, params, .. } = host.recv() else { panic!("expected a request") };
            assert_eq!((method.as_str(), params), ("settings.set", sent));
            host.send(&ToHost::Reply { id, result: answer });
        }
        // Only the event changes a value.
        let wrong = vec!["TypeError"; 5];
        assert_eq!(host.recv(), ToApp::Reply { id: 1, result: Ok(json!([wrong, "ok", "Error: no", 4])) });

        host.send(&ToHost::Event { ext: "set".into(), name: "settings.changed".into(), data: json!({ "on": false, "size": 5 }) });
        call(2, "seen");
        let before = json!([true, 4, "가", "own", "none", "none", "none", "none"]);
        let after = json!([false, 5, "none", "none", "none", "none", "none", "none"]);
        assert_eq!(host.recv(), ToApp::Reply { id: 2, result: Ok(json!([before, [0, after]])) });
    }

    #[test]
    fn an_event_listener_has_the_turn_limit() {
        let limits = Limits { turn_time: Duration::from_millis(120), ..Limits::default() };
        let host = TestHost::start(limits);
        host.send(&ToHost::Start {
            ext: "loop".into(),
            script: "baton.files.onChange(() => { for (;;) {} });".into(),
            folder: None,
            settings: Default::default(),
        });
        assert_eq!(host.recv(), ToApp::Started { ext: "loop".into() });
        host.send(&ToHost::Event { ext: "loop".into(), name: "files.changed".into(), data: Value::Null });
        assert_eq!(host.recv(), ToApp::Stopped { ext: "loop".into(), error: TIMEOUT_ERROR.into() });
    }
}
