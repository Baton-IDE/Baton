//! Saving files where the user chooses (`baton.files.saveAs`). The user picks the place each time, so no permission is
//! needed; the extension never learns the folder or absolute path. The helper names each open save by a number of its
//! own; the file handle and path stay here.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs::{self, Permissions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use ring::rand::{SecureRandom as _, SystemRandom};
use serde_json::{Value, json};
use tokio::sync::{Semaphore, oneshot};
use tokio::task::JoinSet;

use crate::ext_ask::{Answer, Ask, Asker};
use crate::ext_socket::UsedIds;

/// Saves of one extension at the same time, including those whose dialog is still open.
const MAX_SAVES: usize = 4;
/// Requests of one extension that wait, for all of its saves.
const MAX_WAITING: usize = 1024;
/// One write message: the same limit as sockets.
const MAX_WRITE: usize = 5 * 1024 * 1024;
/// What waits to be written to one file.
const MAX_QUEUED: usize = 8 * 1024 * 1024;
/// Maximum total size of one saved file (4 GiB).
const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024 * 1024;
/// Maximum length of the suggested file name, in characters.
const MAX_NAME_CHARS: usize = 200;
/// Maximum hops when resolving a symlink target.
const MAX_SYMLINK_HOPS: usize = 40;
/// Failed saves kept so later `write` and `close` fail with the same reason.
const MAX_FAILED_KEPT: usize = 64;

const FORMAT_ERROR: &str = mark!("The request isn't valid.");
const CLOSED_ERROR: &str = mark!("The file is already closed.");
const NOT_OPEN_ERROR: &str = mark!("The file isn't open.");
const NOT_READY_ERROR: &str = mark!("The file isn't open yet.");
const ABORTED_ERROR: &str = mark!("Saving was canceled.");
const TOO_LARGE_ERROR: &str = mark!("A saved file can be up to 4 GB.");

type Work = Pin<Box<dyn Future<Output = Result<Value, String>> + Send>>;
type ReplyFn = Box<dyn FnOnce(Result<Value, String>) + Send>;

pub(crate) fn is_save_method(method: &str) -> bool {
    matches!(method, "files.saveAs" | "files.saveWrite" | "files.saveClose" | "files.saveAbort")
}

/// Answers exactly once: when its task is dropped, by an error.
struct Reply(Option<ReplyFn>);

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

/// The open saves of one run of an extension. Dropping it ends their tasks and removes any temporary files off-thread.
pub(crate) struct Saves {
    asker: Asker,
    saves: HashMap<u64, Save>,
    used: UsedIds,
    waiting: Arc<Semaphore>,
    max_bytes: u64,
}

struct Save {
    state: Arc<Mutex<State>>,
    writer: oneshot::Receiver<WriterState>,
    tasks: JoinSet<()>,
}

struct State {
    phase: Phase,
    queued: usize,
    aborted: bool,
}

#[derive(Clone, PartialEq)]
enum Phase {
    Opening,
    Open,
    Closing,
    Failed(String),
    Done,
}

impl Phase {
    fn is_active(&self) -> bool {
        matches!(self, Self::Opening | Self::Open | Self::Closing)
    }
}

enum WriterState {
    Open(OpenFile),
    Failed(String),
}

struct OpenFile {
    target: PathBuf,
    temp: TempFile,
    /// Of the file it replaces. Used on Unix only.
    perms: Option<Permissions>,
    written: u64,
    max_bytes: u64,
}

/// A temporary file next to the target. Dropping it closes the handle and deletes the file on a blocking thread so it
/// never blocks the manager.
struct TempFile {
    path: Option<PathBuf>,
    file: Option<fs::File>,
}

impl TempFile {
    fn remove_now(&mut self) {
        // Close the handle before removing (required on Windows).
        self.file.take();
        if let Some(path) = self.path.take() {
            let _ = fs::remove_file(path);
        }
    }

    fn take_for_rename(mut self) -> Option<(PathBuf, fs::File)> {
        Some((self.path.take()?, self.file.take()?))
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let file = self.file.take();
        let path = self.path.take();
        if file.is_some() || path.is_some() {
            let cleanup = move || {
                drop(file);
                if let Some(path) = path {
                    let _ = fs::remove_file(path);
                }
            };
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn_blocking(cleanup);
            } else {
                std::thread::spawn(cleanup);
            }
        }
    }
}

impl Saves {
    pub fn new(asker: Asker) -> Self {
        Self::with_limit(asker, MAX_FILE_BYTES)
    }

    fn with_limit(asker: Asker, max_bytes: u64) -> Self {
        Self {
            asker,
            saves: HashMap::new(),
            used: UsedIds::default(),
            waiting: Arc::new(Semaphore::new(MAX_WAITING)),
            max_bytes,
        }
    }

    /// Handles `files.saveAs`, `files.saveWrite`, `files.saveClose`, and `files.saveAbort`. `answer` is called once.
    pub fn request(&mut self, method: &str, params: &Value, answer: impl FnOnce(Result<Value, String>) + Send + 'static) {
        let reply = Reply(Some(Box::new(answer)));
        let Ok(permit) = self.waiting.clone().try_acquire_owned() else {
            return reply.send(Err(t!("Too many save requests are waiting. Try again after an earlier one finishes.").into()));
        };
        match self.start(method, params) {
            Ok(Started::Done(value)) => {
                drop(permit);
                reply.send(Ok(value));
            }
            Ok(Started::Work(save, work)) => {
                while save.tasks.try_join_next().is_some() {}
                save.tasks.spawn(async move {
                    let result = work.await;
                    drop(permit);
                    reply.send(result);
                });
            }
            Err(error) => {
                drop(permit);
                reply.send(Err(error));
            }
        }
    }

    fn start(&mut self, method: &str, params: &Value) -> Result<Started<'_>, String> {
        let id = params["id"].as_u64().ok_or(baton_i18n::text(FORMAT_ERROR))?;
        if method == "files.saveAs" {
            let (save, work) = self.save_as(id, params)?;
            return Ok(Started::Work(self.saves.entry(id).insert_entry(save).into_mut(), work));
        }
        if method == "files.saveAbort" {
            return Ok(self.abort(id));
        }
        let save = self.saves.get_mut(&id).ok_or(baton_i18n::text(NOT_OPEN_ERROR))?;
        let work = match method {
            "files.saveWrite" => save.write(params)?,
            "files.saveClose" => save.close()?,
            _ => return Err(t!("This request isn't allowed: {method}", method)),
        };
        Ok(Started::Work(save, work))
    }

    fn save_as(&mut self, id: u64, params: &Value) -> Result<(Save, Work), String> {
        let raw_name = params["name"].as_str().ok_or(baton_i18n::text(FORMAT_ERROR))?;
        let name = check_name(raw_name)?;
        self.take_place(id)?;
        let (save, to_writer) = Save::new();
        let (asker, state, max_bytes) = (self.asker.clone(), save.state.clone(), self.max_bytes);
        let work: Work = Box::pin(async move {
            let answer = asker.ask(Ask::SaveFile { name }).await;
            let Answer::Path(path) = answer else {
                lock(&state).phase = Phase::Done;
                return Ok(Value::Null);
            };
            let opened = tokio::task::spawn_blocking(move || open_target(path, max_bytes))
                .await
                .unwrap_or_else(|_| Err(t!("Couldn't create the file.").into()));
            let mut st = lock(&state);
            if st.aborted {
                st.phase = Phase::Done;
                return Err(baton_i18n::text(ABORTED_ERROR).into());
            }
            match opened {
                Ok((chosen_name, open_file)) => {
                    let _ = to_writer.send(WriterState::Open(open_file));
                    st.phase = Phase::Open;
                    Ok(json!({ "name": chosen_name }))
                }
                Err(error) => {
                    st.phase = Phase::Done;
                    Err(error)
                }
            }
        });
        Ok((save, work))
    }

    fn abort(&mut self, id: u64) -> Started<'_> {
        let Some(phase) = self.saves.get(&id).map(|save| save.state().phase.clone()) else {
            return Started::Done(Value::Null);
        };
        match phase {
            Phase::Opening => {
                // Dropping cancels the pending open/dialog task and cleans up any temp file off-thread.
                self.saves.remove(&id);
                Started::Done(Value::Null)
            }
            Phase::Open => {
                let save = self.saves.get_mut(&id).expect("save present");
                let work = save.abort();
                Started::Work(save, work)
            }
            Phase::Closing => Started::Done(Value::Null),
            Phase::Failed(_) | Phase::Done => {
                let empty = if let Some(save) = self.saves.get_mut(&id) {
                    while save.tasks.try_join_next().is_some() {}
                    save.tasks.is_empty()
                } else {
                    false
                };
                if empty {
                    self.saves.remove(&id);
                }
                Started::Done(Value::Null)
            }
        }
    }

    fn take_place(&mut self, id: u64) -> Result<(), String> {
        self.reap();
        let active = self.saves.values().filter(|save| save.state().phase.is_active()).count();
        if active >= MAX_SAVES {
            return Err(t!("Up to 4 files can be saved at a time.").into());
        }
        if !self.used.take(id) {
            return Err(t!("This save number is already used.").into());
        }
        Ok(())
    }

    fn reap(&mut self) {
        self.saves.retain(|_, save| {
            while save.tasks.try_join_next().is_some() {}
            !save.tasks.is_empty() || !matches!(save.state().phase, Phase::Done)
        });
        let failed: Vec<u64> = self
            .saves
            .iter()
            .filter_map(|(&id, save)| (save.tasks.is_empty() && matches!(save.state().phase, Phase::Failed(_))).then_some(id))
            .collect();
        if failed.len() > MAX_FAILED_KEPT {
            let excess = failed.len() - MAX_FAILED_KEPT;
            for id in failed.into_iter().take(excess) {
                self.saves.remove(&id);
            }
        }
    }
}

enum Started<'a> {
    Done(Value),
    Work(&'a mut Save, Work),
}

impl Save {
    fn new() -> (Self, oneshot::Sender<WriterState>) {
        let (to_writer, writer) = oneshot::channel();
        let state = State { phase: Phase::Opening, queued: 0, aborted: false };
        (Self { state: Arc::new(Mutex::new(state)), writer, tasks: JoinSet::new() }, to_writer)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    fn opened(&self) -> Result<MutexGuard<'_, State>, String> {
        let state = self.state();
        match &state.phase {
            Phase::Open => Ok(state),
            Phase::Opening => Err(baton_i18n::text(NOT_READY_ERROR).into()),
            Phase::Closing => Err(baton_i18n::text(CLOSED_ERROR).into()),
            Phase::Failed(error) => Err(error.clone()),
            Phase::Done => Err(baton_i18n::text(NOT_OPEN_ERROR).into()),
        }
    }

    fn write(&mut self, params: &Value) -> Result<Work, String> {
        let mut state = self.opened()?;
        let text = params["base64"].as_str().ok_or(baton_i18n::text(FORMAT_ERROR))?;
        if text.len() > MAX_WRITE.div_ceil(3) * 4 {
            return Err(t!("One write can send up to 5 MB.").into());
        }
        let bytes = STANDARD.decode(text).map_err(|_| baton_i18n::text(FORMAT_ERROR))?;
        if bytes.len() > MAX_WRITE {
            return Err(t!("One write can send up to 5 MB.").into());
        }
        let len = bytes.len();
        if state.queued + len > MAX_QUEUED {
            return Err(t!("More than 8 MB of data is waiting to be written. Write more after the earlier write finishes.").into());
        }
        state.queued += len;
        drop(state);

        let (next, writer) = oneshot::channel();
        let (writer, state) = (std::mem::replace(&mut self.writer, writer), self.state.clone());
        Ok(Box::pin(async move {
            let result = async {
                let prev = writer.await.map_err(|_| baton_i18n::text(CLOSED_ERROR).to_owned())?;
                if lock(&state).aborted {
                    let _ = next.send(prev);
                    return Err(baton_i18n::text(ABORTED_ERROR).into());
                }
                match prev {
                    WriterState::Failed(error) => {
                        let _ = next.send(WriterState::Failed(error.clone()));
                        Err(error)
                    }
                    WriterState::Open(open) => {
                        let (next_state, res) = tokio::task::spawn_blocking(move || write_chunk(open, bytes))
                            .await
                            .unwrap_or_else(|_| {
                                let msg: String = t!("Couldn't write to the file.").into();
                                (WriterState::Failed(msg.clone()), Err(msg))
                            });
                        if let Err(error) = &res {
                            lock(&state).phase = Phase::Failed(error.clone());
                        }
                        let _ = next.send(next_state);
                        res
                    }
                }
            }
            .await;
            lock(&state).queued -= len;
            result
        }))
    }

    fn close(&mut self) -> Result<Work, String> {
        let mut state = self.opened()?;
        state.phase = Phase::Closing;
        drop(state);

        let (next, writer) = oneshot::channel();
        let (writer, state) = (std::mem::replace(&mut self.writer, writer), self.state.clone());
        Ok(Box::pin(async move {
            let prev = writer.await.map_err(|_| baton_i18n::text(CLOSED_ERROR).to_owned())?;
            if lock(&state).aborted {
                let _ = next.send(prev);
                return Err(baton_i18n::text(ABORTED_ERROR).into());
            }
            match prev {
                WriterState::Failed(error) => {
                    lock(&state).phase = Phase::Failed(error.clone());
                    let _ = next.send(WriterState::Failed(error.clone()));
                    Err(error)
                }
                WriterState::Open(open) => {
                    let res = tokio::task::spawn_blocking(move || finalize(open))
                        .await
                        .unwrap_or_else(|_| Err(t!("Couldn't finish saving the file.").into()));
                    match &res {
                        Ok(()) => lock(&state).phase = Phase::Done,
                        Err(error) => lock(&state).phase = Phase::Failed(error.clone()),
                    }
                    res.map(|()| Value::Null)
                }
            }
        }))
    }

    fn abort(&mut self) -> Work {
        let mut state = self.state();
        state.aborted = true;
        state.phase = Phase::Done;
        drop(state);

        let (_next, writer) = oneshot::channel();
        let writer = std::mem::replace(&mut self.writer, writer);
        Box::pin(async move {
            if let Ok(WriterState::Open(mut open)) = writer.await {
                let _ = tokio::task::spawn_blocking(move || open.temp.remove_now()).await;
            }
            Ok(Value::Null)
        })
    }
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(|e| e.into_inner())
}

/// Validates a suggested file name: only a plain file name, no separators, control chars, leading dots, `:`,
/// Windows-reserved names, or over 200 characters.
pub(crate) fn check_name(name: &str) -> Result<String, String> {
    let invalid = || Err(t!("The suggested file name isn't valid.").into());
    if name.trim().is_empty() || name.chars().count() > MAX_NAME_CHARS {
        return invalid();
    }
    if name.starts_with('.') || name.ends_with(['.', ' ']) {
        return invalid();
    }
    let bad_char = |c: char| {
        c.is_control()
            || matches!(
                c,
                '/' | '\\'
                    | ':'
                    | '<'
                    | '>'
                    | '"'
                    | '|'
                    | '?'
                    | '*'
                    | '\u{200e}'
                    | '\u{200f}'
                    | '\u{202a}'..='\u{202e}'
                    | '\u{2066}'..='\u{2069}'
                    | '\u{2028}'
                    | '\u{2029}'
            )
    };
    if name.chars().any(bad_char) || is_windows_reserved(name) {
        return invalid();
    }
    Ok(name.to_owned())
}

fn is_windows_reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").trim_end_matches(' ');
    const RESERVED: &[&str] = &[
        "CON", "PRN", "AUX", "NUL",
        "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9",
        "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    RESERVED.iter().any(|r| stem.eq_ignore_ascii_case(r))
}

fn open_target(path: PathBuf, max_bytes: u64) -> Result<(String, OpenFile), String> {
    if !path.is_absolute() {
        return Err(t!("Couldn't save to this location.").into());
    }
    let chosen_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
        .ok_or_else(|| t!("Couldn't save to this location.").to_owned())?;
    let initial_parent = path.parent().ok_or_else(|| t!("Couldn't save to this location.").to_owned())?;
    if !fs::metadata(initial_parent).is_ok_and(|m| m.is_dir()) {
        return Err(t!("The destination folder doesn't exist.").into());
    }

    let resolved = resolve_target(&path)?;
    let target_parent = resolved.parent().ok_or_else(|| t!("Couldn't save to this location.").to_owned())?;
    let target_name = resolved.file_name().ok_or_else(|| t!("Couldn't save to this location.").to_owned())?;
    let real_parent = fs::canonicalize(target_parent).map_err(|_| t!("The destination folder doesn't exist.").to_owned())?;
    if !real_parent.is_dir() {
        return Err(t!("The destination folder doesn't exist.").into());
    }
    let target = real_parent.join(target_name);
    if fs::metadata(&target).is_ok_and(|m| m.is_dir()) {
        return Err(t!("Can't overwrite a folder.").into());
    }

    let perms = fs::metadata(&target).ok().map(|m| m.permissions());
    let (tmp_path, file) = create_temp(&real_parent, perms.is_some()).map_err(|e| io_error("open", &e))?;
    Ok((
        chosen_name,
        OpenFile {
            target,
            temp: TempFile { path: Some(tmp_path), file: Some(file) },
            perms,
            written: 0,
            max_bytes,
        },
    ))
}

/// Follows symlinks at `path` so saving writes to the target file rather than replacing the link itself.
fn resolve_target(path: &Path) -> Result<PathBuf, String> {
    let mut current = path.to_path_buf();
    for _ in 0..MAX_SYMLINK_HOPS {
        match fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => {
                let link = fs::read_link(&current).map_err(|_| t!("Couldn't save to this location.").to_owned())?;
                current = if link.is_absolute() {
                    link
                } else {
                    current.parent().ok_or_else(|| t!("Couldn't save to this location.").to_owned())?.join(link)
                };
            }
            Ok(meta) if meta.is_dir() => return Err(t!("Can't overwrite a folder.").into()),
            Ok(_) => return Ok(current),
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(current),
            Err(err) => return Err(io_error("open", &err)),
        }
    }
    Err(t!("Couldn't save to this location.").into())
}

fn create_temp(dir: &Path, existing_target: bool) -> io::Result<(PathBuf, fs::File)> {
    let rng = SystemRandom::new();
    for _ in 0..8 {
        let mut rand = [0u8; 16];
        rng.fill(&mut rand).map_err(|_| io::Error::other("random failed"))?;
        let mut name = String::from(".baton-tmp-");
        for b in rand {
            let _ = write!(name, "{b:02x}");
        }
        let path = dir.join(name);
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            // Existing files keep their permissions on rename; create their temp private meanwhile.
            // New files get 0644 masked by umask, never executable.
            opts.mode(if existing_target { 0o600 } else { 0o644 });
        }
        #[cfg(not(unix))]
        let _ = existing_target;
        match opts.open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, "temp file collision"))
}

fn write_chunk(mut open: OpenFile, bytes: Vec<u8>) -> (WriterState, Result<Value, String>) {
    let Some(next_total) = open.written.checked_add(bytes.len() as u64) else {
        open.temp.remove_now();
        let err: String = baton_i18n::text(TOO_LARGE_ERROR).into();
        return (WriterState::Failed(err.clone()), Err(err));
    };
    if next_total > open.max_bytes {
        open.temp.remove_now();
        let err: String = baton_i18n::text(TOO_LARGE_ERROR).into();
        return (WriterState::Failed(err.clone()), Err(err));
    }
    let Some(file) = open.temp.file.as_mut() else {
        let err: String = baton_i18n::text(CLOSED_ERROR).into();
        return (WriterState::Failed(err.clone()), Err(err));
    };
    if let Err(err) = file.write_all(&bytes) {
        open.temp.remove_now();
        let msg = io_error("write", &err);
        return (WriterState::Failed(msg.clone()), Err(msg));
    }
    open.written = next_total;
    (WriterState::Open(open), Ok(Value::Null))
}

fn finalize(open: OpenFile) -> Result<(), String> {
    let OpenFile { target, temp, perms, .. } = open;
    let Some((tmp, file)) = temp.take_for_rename() else {
        return Err(baton_i18n::text(CLOSED_ERROR).into());
    };
    let done = (|| -> io::Result<()> {
        file.sync_all()?;
        #[cfg(unix)]
        if let Some(perms) = perms {
            file.set_permissions(perms)?;
        }
        #[cfg(not(unix))]
        let _ = perms;
        drop(file);
        fs::rename(&tmp, &target)?;
        #[cfg(unix)]
        if let Some(dir) = target.parent() {
            let dir = if dir.as_os_str().is_empty() { Path::new(".") } else { dir };
            if let Ok(d) = fs::File::open(dir) {
                let _ = d.sync_all();
            }
        }
        Ok(())
    })();
    if let Err(err) = done {
        let _ = fs::remove_file(&tmp);
        return Err(io_error("close", &err));
    }
    Ok(())
}

/// Safe user-facing I/O errors that never include file or folder paths.
fn io_error(action: &str, err: &io::Error) -> String {
    match err.kind() {
        io::ErrorKind::PermissionDenied => t!("Permission denied while saving the file.").into(),
        io::ErrorKind::StorageFull => t!("Not enough disk space to save the file.").into(),
        io::ErrorKind::NotFound => t!("The destination folder isn't available anymore.").into(),
        io::ErrorKind::ReadOnlyFilesystem => t!("The destination is read-only.").into(),
        _ => match action {
            "open" => t!("Couldn't create the file.").into(),
            "write" => t!("Couldn't write to the file.").into(),
            _ => t!("Couldn't finish saving the file.").into(),
        },
    }
}

#[cfg(test)]
#[path = "ext_save_tests.rs"]
mod tests;
