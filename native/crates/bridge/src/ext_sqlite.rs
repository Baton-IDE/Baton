//! Hardened SQLite databases for extensions. Each open database runs on its own OS thread, receiving
//! requests in order through a channel. Every rule is enforced here, never trusting the helper.

use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::fs;
use std::path::Path;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Once, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use rusqlite::config::DbConfig;
use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use rusqlite::limits::Limit;
use rusqlite::{Connection, InterruptHandle, OpenFlags, ffi};
use serde_json::{Map, Number, Value, json};

use crate::ext_access::Access;
use crate::ext_ask::{Answer as Chosen, Ask, Asker};
use crate::ext_picked::Picked;
use crate::ext_socket::UsedIds;

/// Open databases of one extension run at the same time (those opening too).
const MAX_DATABASES: usize = 8;
/// Requests waiting in the queue of one database.
const MAX_WAITING: usize = 16;

const DEFAULT_LIMIT: usize = 1_000;
const MIN_LIMIT: usize = 1;
const MAX_LIMIT: usize = 20_000;

const DEFAULT_TIMEOUT_MS: u64 = 30_000;
const MIN_TIMEOUT_MS: u64 = 1;
const MAX_TIMEOUT_MS: u64 = 600_000;

const BUSY_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_BUSY_TIMEOUT_PRAGMA_MS: i64 = 60_000;
const MAX_SQL_LENGTH: i32 = 1024 * 1024;
const MAX_VALUE_LENGTH: i32 = 64 * 1024 * 1024;
const MAX_HEAP: ffi::sqlite3_int64 = 512 * 1024 * 1024;
/// Stop adding rows around 4 MB so the Baton-to-helper JSON line stays well under 5 MB.
const MAX_REPLY_BYTES: usize = 4 * 1024 * 1024;
/// Approximate SQLite VM instructions between progress checks.
const PROGRESS_OPS: c_int = 10_000;

/// Largest integer JavaScript represents exactly as a `number` (2^53 - 1).
const MAX_SAFE_INT: i64 = (1_i64 << 53) - 1;

const FORMAT_ERROR: &str = mark!("The request isn't valid.");
const CLOSED_ERROR: &str = mark!("The database is closed.");
const NOT_OPEN_ERROR: &str = mark!("The database isn't open.");
const NOT_READY_ERROR: &str = mark!("The database is still opening.");
const CANCELLED_ERROR: &str = mark!("The query was canceled.");
const TIMEOUT_ERROR: &str = mark!("The query timed out.");

/// PRAGMAs that only read harmless schema/database metadata or toggle safe session/database settings.
/// Explicitly excludes `database_list` (exposes absolute paths), `writable_schema`, `temp_store_directory`,
/// `data_store_directory`, `mmap_size`, heap limits, and other unsafe pragmas.
const ALLOWED_PRAGMAS: &[&str] = &[
    "table_info",
    "table_xinfo",
    "table_list",
    "index_list",
    "index_info",
    "index_xinfo",
    "foreign_key_list",
    "foreign_key_check",
    "collation_list",
    "function_list",
    "encoding",
    "page_count",
    "page_size",
    "freelist_count",
    "user_version",
    "application_id",
    "integrity_check",
    "quick_check",
    "foreign_keys",
    "journal_mode",
    "synchronous",
    "wal_checkpoint",
    "wal_autocheckpoint",
    "optimize",
    "auto_vacuum",
    "incremental_vacuum",
    "case_sensitive_like",
    "recursive_triggers",
    "defer_foreign_keys",
    "data_version",
];

/// PRAGMAs allowed only for reading (no argument/value).
const READONLY_PRAGMAS: &[&str] = &["schema_version", "query_only"];

/// Virtual-table modules that operate purely inside the database and never touch external files.
const ALLOWED_VTAB_MODULES: &[&str] = &["fts3", "fts4", "fts5", "rtree", "rtree_i32", "geopoly"];

type Answer = Box<dyn FnOnce(Result<Value, String>) + Send>;

/// Answers exactly once: if dropped before being sent, answers with `CLOSED_ERROR`.
struct Reply(Option<Answer>);

impl Reply {
    fn new(answer: impl FnOnce(Result<Value, String>) + Send + 'static) -> Self {
        Self(Some(Box::new(answer)))
    }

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

/// Answers `Ok(Value::Null)` when the close finishes (or when dropped if the thread already ended).
struct CloseReply(Option<Answer>);

impl CloseReply {
    fn new(answer: impl FnOnce(Result<Value, String>) + Send + 'static) -> Self {
        Self(Some(Box::new(answer)))
    }

    fn finish(mut self) {
        if let Some(answer) = self.0.take() {
            answer(Ok(Value::Null));
        }
    }
}

impl Drop for CloseReply {
    fn drop(&mut self) {
        if let Some(answer) = self.0.take() {
            answer(Ok(Value::Null));
        }
    }
}

/// Where the database file comes from.
pub(crate) enum OpenSource {
    /// A path inside the open workspace folder, checked against [`Access`].
    Workspace { folder: Option<String>, path: String },
    /// The id of a file the user picked, see [`Picked`].
    Picked(String),
}

/// The SQLite databases of one run of an extension. Dropping it interrupts and closes them all
/// without waiting for their OS threads.
pub(crate) struct Sqlites {
    access: Arc<Access>,
    picked: Arc<Picked>,
    asker: Asker,
    databases: HashMap<u64, Database>,
    used: UsedIds,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Opening,
    Open,
    Failed,
}

/// Shared state between the manager thread and one database's OS thread.
struct Shared {
    phase: Phase,
    closed: bool,
    waiting: usize,
    active_req: Option<u64>,
    queued_reqs: HashSet<u64>,
    cancelled_reqs: HashSet<u64>,
    interrupt: Option<InterruptHandle>,
}

/// Lock-free progress check state read by SQLite's progress handler on the DB thread.
struct Progress {
    start: Instant,
    closed: AtomicBool,
    cancelled: AtomicBool,
    timed_out: AtomicBool,
    /// Milliseconds since `start`, or `0` when no statement is running.
    deadline_ms: AtomicU64,
}

impl Progress {
    fn new() -> Self {
        Self {
            start: Instant::now(),
            closed: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
            timed_out: AtomicBool::new(false),
            deadline_ms: AtomicU64::new(0),
        }
    }

    fn begin(&self, timeout: Duration) {
        self.cancelled.store(false, Ordering::Release);
        self.timed_out.store(false, Ordering::Release);
        let limit = (self.start.elapsed() + timeout).as_millis().clamp(1, u64::MAX as u128) as u64;
        self.deadline_ms.store(limit, Ordering::Release);
    }

    fn end(&self) {
        self.deadline_ms.store(0, Ordering::Release);
    }

    fn check(&self) -> bool {
        if self.closed.load(Ordering::Relaxed) || self.cancelled.load(Ordering::Relaxed) {
            return true;
        }
        let limit = self.deadline_ms.load(Ordering::Relaxed);
        if limit != 0 && self.start.elapsed().as_millis() as u64 >= limit {
            self.timed_out.store(true, Ordering::Relaxed);
            return true;
        }
        false
    }
}

struct Database {
    tx: mpsc::Sender<Job>,
    shared: Arc<Mutex<Shared>>,
    progress: Arc<Progress>,
    closed_notified: bool,
}

impl Database {
    fn lock(&self) -> MutexGuard<'_, Shared> {
        lock_shared(&self.shared)
    }

    fn is_failed(&self) -> bool {
        self.lock().phase == Phase::Failed
    }

    fn cancel(&self, req: Option<u64>) {
        let mut shared = self.lock();
        if let Some(active) = shared.active_req
            && (req.is_none() || req == Some(active))
        {
            self.progress.cancelled.store(true, Ordering::Release);
            if let Some(handle) = &shared.interrupt {
                handle.interrupt();
            }
            return;
        }
        if let Some(r) = req
            && shared.queued_reqs.contains(&r)
        {
            shared.cancelled_reqs.insert(r);
        }
    }

    fn signal_close(&self) {
        let mut shared = self.lock();
        shared.closed = true;
        self.progress.closed.store(true, Ordering::Release);
        self.progress.cancelled.store(true, Ordering::Release);
        if let Some(handle) = &shared.interrupt {
            handle.interrupt();
        }
    }

    fn close_with_reply(mut self, answer: impl FnOnce(Result<Value, String>) + Send + 'static) {
        self.signal_close();
        self.closed_notified = true;
        let _ = self.tx.send(Job::Close(CloseReply::new(answer)));
    }
}

impl Drop for Database {
    fn drop(&mut self) {
        if !self.closed_notified {
            self.signal_close();
        }
    }
}

enum BindParams {
    None,
    Positional(Vec<SqlParam>),
    Named(Vec<(String, SqlParam)>),
}

enum SqlParam {
    Null,
    Integer(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
}

enum Job {
    Query {
        req: u64,
        sql: String,
        params: BindParams,
        limit: usize,
        timeout: Duration,
        reply: Reply,
    },
    Exec {
        req: u64,
        sql: String,
        timeout: Duration,
        reply: Reply,
    },
    Close(CloseReply),
}

impl Sqlites {
    pub(crate) fn new(access: Arc<Access>, picked: Picked, asker: Asker) -> Self {
        Self { access, picked: Arc::new(picked), asker, databases: HashMap::new(), used: UsedIds::default() }
    }

    /// Handles `sqlite.open`, `sqlite.query`, `sqlite.exec`, `sqlite.close`, and `sqlite.cancel`.
    /// Calls `answer` once, either right away or from the database's OS thread.
    pub(crate) fn request(
        &mut self,
        folder: Option<&str>,
        method: &str,
        params: &Value,
        answer: impl FnOnce(Result<Value, String>) + Send + 'static,
    ) {
        match method {
            "sqlite.open" => {
                let parsed = (|| {
                    let id = params["id"].as_u64().ok_or(baton_i18n::text(FORMAT_ERROR))?;
                    let given = |key: &str| params[key].as_str().filter(|text| !text.is_empty()).map(str::to_owned);
                    let source = match (given("path"), given("file")) {
                        (Some(path), None) => OpenSource::Workspace { folder: folder.map(str::to_owned), path },
                        (None, Some(id)) => OpenSource::Picked(id),
                        _ => return Err(baton_i18n::text(FORMAT_ERROR).into()),
                    };
                    let write = opt_bool(params.get("write"))?;
                    let create = opt_bool(params.get("create"))?;
                    if create && !write {
                        return Err(t!("create can only be used with write.").into());
                    }
                    Ok((id, source, write, create))
                })();
                match parsed {
                    Ok((id, source, write, create)) => self.open_path(id, source, write, create, answer),
                    Err(err) => answer(Err(err)),
                }
            }
            "sqlite.pick" => self.pick(params, answer),
            "sqlite.query" => {
                let reply = Reply::new(answer);
                if let Err(err) = self.enqueue_query(params, reply) {
                    // `enqueue_query` sends the error on `reply` directly when it owns it,
                    // or returns `(reply, err)` when it didn't.
                    err.0.send(Err(err.1));
                }
            }
            "sqlite.exec" => {
                let reply = Reply::new(answer);
                if let Err((reply, err)) = self.enqueue_exec(params, reply) {
                    reply.send(Err(err));
                }
            }
            "sqlite.close" => {
                let Some(id) = params["id"].as_u64() else {
                    return answer(Err(baton_i18n::text(FORMAT_ERROR).into()));
                };
                if let Some(db) = self.databases.remove(&id) {
                    db.close_with_reply(answer);
                } else {
                    answer(Ok(Value::Null));
                }
            }
            "sqlite.cancel" => {
                let Some(id) = params["id"].as_u64() else {
                    return answer(Err(baton_i18n::text(FORMAT_ERROR).into()));
                };
                let req = params.get("req").and_then(Value::as_u64);
                if let Some(db) = self.databases.get(&id) {
                    db.cancel(req);
                }
                answer(Ok(Value::Null));
            }
            _ => answer(Err(t!("This request isn't allowed: {method}", method))),
        }
    }

    /// The user picks a file, which needs no permission.
    fn pick(&self, params: &Value, answer: impl FnOnce(Result<Value, String>) + Send + 'static) {
        let (write, create) = match (opt_bool(params.get("write")), opt_bool(params.get("create"))) {
            (Ok(write), Ok(create)) if write || !create => (write, create),
            (Ok(_), Ok(_)) => return answer(Err(t!("create can only be used with write.").into())),
            _ => return answer(Err(baton_i18n::text(FORMAT_ERROR).into())),
        };
        let (asker, picked) = (self.asker.clone(), self.picked.clone());
        tokio::spawn(async move {
            let Chosen::Path(path) = asker.ask(Ask::OpenFile { write, create }).await else {
                return answer(Ok(Value::Null));
            };
            let kept = tokio::task::spawn_blocking(move || picked.remember(&path, write, create)).await;
            let kept = kept.unwrap_or_else(|_| Err(t!("Couldn't handle the request.").into()));
            answer(kept.map(|(id, name)| json!({ "id": id, "name": name })));
        });
    }

    /// Opens a database from `source` on a dedicated OS thread under `id`.
    fn open_path(
        &mut self,
        id: u64,
        source: OpenSource,
        write: bool,
        create: bool,
        answer: impl FnOnce(Result<Value, String>) + Send + 'static,
    ) {
        let reply = Reply::new(answer);
        if create && !write {
            return reply.send(Err(t!("create can only be used with write.").into()));
        }
        if let Err(err) = self.take_place(id) {
            return reply.send(Err(err));
        }

        let (tx, rx) = mpsc::channel();
        let shared = Arc::new(Mutex::new(Shared {
            phase: Phase::Opening,
            closed: false,
            waiting: 0,
            active_req: None,
            queued_reqs: HashSet::new(),
            cancelled_reqs: HashSet::new(),
            interrupt: None,
        }));
        let progress = Arc::new(Progress::new());

        let db = Database { tx, shared: shared.clone(), progress: progress.clone(), closed_notified: false };
        let (access, picked) = (self.access.clone(), self.picked.clone());

        let spec = OpenSpec { source, write, create };
        let spawned = thread::Builder::new().name("baton-ext-sqlite".into()).spawn(move || {
            run_db_thread(access, picked, spec, shared, progress, rx, reply);
        });
        // Otherwise `reply` was dropped with the closure, which answered.
        if spawned.is_ok() {
            self.databases.insert(id, db);
        }
    }

    fn take_place(&mut self, id: u64) -> Result<(), String> {
        self.databases.retain(|_, db| !db.is_failed());
        if self.databases.len() >= MAX_DATABASES {
            return Err(t!("Up to 8 databases can be open. Close one you don't use.").into());
        }
        if !self.used.take(id) {
            return Err(t!("This database number is already used.").into());
        }
        Ok(())
    }

    fn enqueue_query(&mut self, params: &Value, reply: Reply) -> Result<(), (Reply, String)> {
        let parsed = (|| {
            let id = params["id"].as_u64().ok_or(baton_i18n::text(FORMAT_ERROR))?;
            let req = params.get("req").and_then(Value::as_u64).unwrap_or(0);
            let sql = params["sql"].as_str().ok_or(baton_i18n::text(FORMAT_ERROR))?.to_owned();
            if sql.len() > MAX_SQL_LENGTH as usize {
                return Err(t!("The SQL statement is too long (limit is 1 MB).").into());
            }
            let bind = parse_bind_params(params.get("params"))?;
            let limit = parse_limit(params.get("limit"))?;
            let timeout = parse_timeout(params.get("timeout"))?;
            Ok((id, req, sql, bind, limit, timeout))
        })();
        let (id, req, sql, bind, limit, timeout) = match parsed {
            Ok(v) => v,
            Err(err) => return Err((reply, err)),
        };
        self.enqueue(id, req, |reply| Job::Query { req, sql, params: bind, limit, timeout, reply }, reply)
    }

    fn enqueue_exec(&mut self, params: &Value, reply: Reply) -> Result<(), (Reply, String)> {
        let parsed = (|| {
            let id = params["id"].as_u64().ok_or(baton_i18n::text(FORMAT_ERROR))?;
            let req = params.get("req").and_then(Value::as_u64).unwrap_or(0);
            let sql = params["sql"].as_str().ok_or(baton_i18n::text(FORMAT_ERROR))?.to_owned();
            if sql.len() > MAX_SQL_LENGTH as usize {
                return Err(t!("The SQL script is too long (limit is 1 MB).").into());
            }
            let timeout = parse_timeout(params.get("timeout"))?;
            Ok((id, req, sql, timeout))
        })();
        let (id, req, sql, timeout) = match parsed {
            Ok(v) => v,
            Err(err) => return Err((reply, err)),
        };
        self.enqueue(id, req, |reply| Job::Exec { req, sql, timeout, reply }, reply)
    }

    fn enqueue(&mut self, id: u64, req: u64, make_job: impl FnOnce(Reply) -> Job, reply: Reply) -> Result<(), (Reply, String)> {
        let Some(db) = self.databases.get(&id) else {
            return Err((reply, baton_i18n::text(NOT_OPEN_ERROR).into()));
        };
        {
            let mut shared = db.lock();
            match shared.phase {
                Phase::Opening => return Err((reply, baton_i18n::text(NOT_READY_ERROR).into())),
                Phase::Failed => return Err((reply, baton_i18n::text(NOT_OPEN_ERROR).into())),
                Phase::Open => {}
            }
            if shared.closed {
                return Err((reply, baton_i18n::text(CLOSED_ERROR).into()));
            }
            if shared.waiting >= MAX_WAITING {
                return Err((
                    reply,
                    t!("Too many database requests are waiting. Try again after an earlier one finishes.").into(),
                ));
            }
            shared.waiting += 1;
            if req != 0 {
                shared.queued_reqs.insert(req);
            }
        }
        let job = make_job(reply);
        if let Err(mpsc::SendError(job)) = db.tx.send(job) {
            let mut shared = db.lock();
            shared.waiting = shared.waiting.saturating_sub(1);
            if req != 0 {
                shared.queued_reqs.remove(&req);
            }
            drop(job);
        }
        Ok(())
    }
}

fn lock_shared(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(|e| e.into_inner())
}

// ---------- worker thread ----------

struct OpenSpec {
    source: OpenSource,
    write: bool,
    create: bool,
}

fn run_db_thread(
    access: Arc<Access>,
    picked: Arc<Picked>,
    spec: OpenSpec,
    shared: Arc<Mutex<Shared>>,
    progress: Arc<Progress>,
    rx: mpsc::Receiver<Job>,
    open_reply: Reply,
) {
    let OpenSpec { source, write, create } = spec;
    let resolved = match source {
        OpenSource::Workspace { folder, path } => {
            access.database(folder.as_deref(), &path, write, create).map(|full| (full, path))
        }
        OpenSource::Picked(id) => {
            picked.find(&id, write).and_then(|(path, name)| resolve_picked(&path, &name).map(|()| (path, name)))
        }
    };
    let (db_path, label) = match resolved {
        Ok(pair) => pair,
        Err(err) => {
            lock_shared(&shared).phase = Phase::Failed;
            open_reply.send(Err(err));
            return;
        }
    };

    if lock_shared(&shared).closed {
        lock_shared(&shared).phase = Phase::Failed;
        open_reply.send(Err(baton_i18n::text(CLOSED_ERROR).into()));
        return;
    }

    let in_step_vacuum = Arc::new(AtomicBool::new(false));
    let conn = match open_hardened(&db_path, &label, write, create, &in_step_vacuum, &progress) {
        Ok(conn) => conn,
        Err(err) => {
            lock_shared(&shared).phase = Phase::Failed;
            open_reply.send(Err(err));
            return;
        }
    };

    {
        let mut guard = lock_shared(&shared);
        if guard.closed {
            guard.phase = Phase::Failed;
            drop(guard);
            drop(conn);
            open_reply.send(Err(baton_i18n::text(CLOSED_ERROR).into()));
            return;
        }
        guard.interrupt = Some(conn.get_interrupt_handle());
        guard.phase = Phase::Open;
    }
    open_reply.send(Ok(Value::Null));

    while let Ok(job) = rx.recv() {
        match job {
            Job::Close(close_reply) => {
                drop(conn);
                close_reply.finish();
                return;
            }
            Job::Query { req, sql, params, limit, timeout, reply } => {
                match begin_job(&shared, &progress, req, timeout) {
                    JobStart::Closed => continue,
                    JobStart::Cancelled => {
                        reply.send(Err(baton_i18n::text(CANCELLED_ERROR).into()));
                        continue;
                    }
                    JobStart::Run => {}
                }
                let result = run_query(&conn, &db_path, &label, write, &in_step_vacuum, &progress, &sql, &params, limit, timeout);
                finish_job(&shared, &progress, &conn, timeout);
                reply.send(result);
            }
            Job::Exec { req, sql, timeout, reply } => {
                match begin_job(&shared, &progress, req, timeout) {
                    JobStart::Closed => continue,
                    JobStart::Cancelled => {
                        reply.send(Err(baton_i18n::text(CANCELLED_ERROR).into()));
                        continue;
                    }
                    JobStart::Run => {}
                }
                let result = run_exec(&conn, &db_path, &label, write, &in_step_vacuum, &progress, &sql, timeout);
                finish_job(&shared, &progress, &conn, timeout);
                reply.send(result);
            }
        }
    }
    drop(conn);
}

enum JobStart {
    Run,
    Closed,
    Cancelled,
}

fn begin_job(shared: &Mutex<Shared>, progress: &Progress, req: u64, timeout: Duration) -> JobStart {
    let mut guard = lock_shared(shared);
    guard.waiting = guard.waiting.saturating_sub(1);
    if req != 0 {
        guard.queued_reqs.remove(&req);
    }
    if guard.closed {
        return JobStart::Closed;
    }
    if req != 0 && guard.cancelled_reqs.remove(&req) {
        return JobStart::Cancelled;
    }
    progress.begin(timeout);
    guard.active_req = Some(req);
    JobStart::Run
}

fn finish_job(shared: &Mutex<Shared>, progress: &Progress, conn: &Connection, timeout: Duration) {
    progress.end();
    if timeout < BUSY_TIMEOUT {
        let _ = conn.busy_timeout(BUSY_TIMEOUT);
    }
    lock_shared(shared).active_req = None;
}

/// A picked file was kept as it really is: a link there now is something else.
fn resolve_picked(path: &Path, name: &str) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Ok(()),
        Ok(_) => Err(t!("Not a file: {path}", path = name)),
        Err(_) => Err(t!("File not found: {path}", path = name)),
    }
}

// ---------- connection hardening ----------

fn open_hardened(
    db_path: &Path,
    label: &str,
    write: bool,
    create: bool,
    in_step_vacuum: &Arc<AtomicBool>,
    progress: &Arc<Progress>,
) -> Result<Connection, String> {
    // For all databases together: SQLite runs in Baton itself, so an extension could take all of its memory. Beyond it a
    // statement fails.
    static HEAP: Once = Once::new();
    HEAP.call_once(|| unsafe {
        ffi::sqlite3_hard_heap_limit64(MAX_HEAP);
    });

    // Never pass SQLITE_OPEN_URI; always pass SQLITE_OPEN_NOFOLLOW and SQLITE_OPEN_NO_MUTEX.
    let mut flags = OpenFlags::SQLITE_OPEN_NO_MUTEX | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    if write {
        flags |= OpenFlags::SQLITE_OPEN_READ_WRITE;
        if create {
            flags |= OpenFlags::SQLITE_OPEN_CREATE;
        }
    } else {
        flags |= OpenFlags::SQLITE_OPEN_READ_ONLY;
    }

    let mut conn = Connection::open_with_flags(db_path, flags).map_err(|e| format_sqlite_err(&e, db_path, label))?;
    let map_err = |e: rusqlite::Error| format_sqlite_err(&e, db_path, label);

    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true).map_err(map_err)?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false).map_err(map_err)?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_FTS3_TOKENIZER, false).map_err(map_err)?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_WRITABLE_SCHEMA, false).map_err(map_err)?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_RESET_DATABASE, false).map_err(map_err)?;

    // Disable loadable extensions (both C API and load_extension() SQL function).
    unsafe {
        let mut val: c_int = 0;
        let rc = ffi::sqlite3_db_config(conn.handle(), ffi::SQLITE_DBCONFIG_ENABLE_LOAD_EXTENSION, 0, &raw mut val);
        if rc != ffi::SQLITE_OK {
            return Err(t!("Couldn't configure the database.").into());
        }
    }

    conn.busy_timeout(BUSY_TIMEOUT).map_err(map_err)?;
    conn.set_limit(Limit::SQLITE_LIMIT_LENGTH, MAX_VALUE_LENGTH).map_err(map_err)?;
    conn.set_limit(Limit::SQLITE_LIMIT_SQL_LENGTH, MAX_SQL_LENGTH).map_err(map_err)?;
    conn.set_limit(Limit::SQLITE_LIMIT_ATTACHED, 0).map_err(map_err)?;
    conn.set_limit(Limit::SQLITE_LIMIT_WORKER_THREADS, 0).map_err(map_err)?;

    let vacuum_flag = in_step_vacuum.clone();
    conn.authorizer(Some(move |ctx: AuthContext<'_>| authorize(ctx, write, &vacuum_flag))).map_err(map_err)?;

    let progress_ref = progress.clone();
    conn.progress_handler(PROGRESS_OPS, Some(move || progress_ref.check())).map_err(map_err)?;

    Ok(conn)
}

fn authorize(ctx: AuthContext<'_>, write: bool, in_step_vacuum: &AtomicBool) -> Authorization {
    match ctx.action {
        AuthAction::Attach { filename } => {
            // Only the internal temp database of a plain `VACUUM` (never `VACUUM INTO`, never user `ATTACH`).
            if write && in_step_vacuum.load(Ordering::Acquire) && filename.is_empty() {
                Authorization::Allow
            } else {
                Authorization::Deny
            }
        }
        AuthAction::Detach { .. } => Authorization::Deny,
        AuthAction::Function { function_name } => {
            if function_name.eq_ignore_ascii_case("load_extension")
                || function_name.eq_ignore_ascii_case("fts3_tokenizer")
                || function_name.eq_ignore_ascii_case("sqlite_attach")
                || function_name.eq_ignore_ascii_case("sqlite_detach")
            {
                Authorization::Deny
            } else {
                Authorization::Allow
            }
        }
        AuthAction::Pragma { pragma_name, pragma_value } => allow_pragma(pragma_name, pragma_value),
        AuthAction::CreateVtable { module_name, .. } | AuthAction::DropVtable { module_name, .. } => {
            if ALLOWED_VTAB_MODULES.iter().any(|m| module_name.eq_ignore_ascii_case(m)) {
                Authorization::Allow
            } else {
                Authorization::Deny
            }
        }
        AuthAction::Read { table_name, .. } => {
            // Refuse table-valued pragma functions (such as `pragma_database_list`) unless the pragma is allowlisted.
            // The names of tables may have any characters.
            let pragma = table_name.get(..7).filter(|start| start.eq_ignore_ascii_case("pragma_")).map(|_| &table_name[7..]);
            if let Some(pragma) = pragma {
                if allow_pragma(pragma, None) == Authorization::Allow {
                    Authorization::Allow
                } else {
                    Authorization::Deny
                }
            } else {
                Authorization::Allow
            }
        }
        // Catches `ATTACH ?1` / `ATTACH expr` (where SQLite passes NULL for filename) and any unknown code.
        AuthAction::Unknown { .. } => Authorization::Deny,
        _ => Authorization::Allow,
    }
}

fn allow_pragma(name: &str, value: Option<&str>) -> Authorization {
    if name.eq_ignore_ascii_case("busy_timeout") {
        return match value {
            None => Authorization::Allow,
            Some(v) => match v.trim().parse::<i64>() {
                Ok(ms) if (0..=MAX_BUSY_TIMEOUT_PRAGMA_MS).contains(&ms) => Authorization::Allow,
                _ => Authorization::Deny,
            },
        };
    }
    if READONLY_PRAGMAS.iter().any(|p| name.eq_ignore_ascii_case(p)) {
        return if value.is_none() { Authorization::Allow } else { Authorization::Deny };
    }
    if ALLOWED_PRAGMAS.iter().any(|p| name.eq_ignore_ascii_case(p)) {
        Authorization::Allow
    } else {
        Authorization::Deny
    }
}

/// Temporarily permits plain `VACUUM`'s internal empty-filename temp database attachment
/// (`SQLITE_LIMIT_ATTACHED = 1` + `in_step_vacuum = true`) for the duration of stepping a plain `VACUUM`,
/// always restoring `SQLITE_LIMIT_ATTACHED = 0` on drop.
struct VacuumGuard<'a> {
    conn: &'a Connection,
    flag: &'a AtomicBool,
    active: bool,
}

impl<'a> VacuumGuard<'a> {
    fn enter(conn: &'a Connection, write: bool, flag: &'a AtomicBool, sql: &str) -> Self {
        let active = write && is_plain_vacuum(sql);
        if active {
            let _ = conn.set_limit(Limit::SQLITE_LIMIT_ATTACHED, 1);
            flag.store(true, Ordering::Release);
        }
        Self { conn, flag, active }
    }
}

impl Drop for VacuumGuard<'_> {
    fn drop(&mut self) {
        if self.active {
            self.flag.store(false, Ordering::Release);
            let _ = self.conn.set_limit(Limit::SQLITE_LIMIT_ATTACHED, 0);
        }
    }
}

/// True only for `VACUUM` or `VACUUM <schema>` (without `INTO`), ignoring comments, whitespace, and trailing `;`.
fn is_plain_vacuum(sql: &str) -> bool {
    let rest = skip_ws_and_comments(sql);
    let Some((word, rest)) = take_ident(rest) else { return false };
    if !word.eq_ignore_ascii_case("vacuum") {
        return false;
    }
    let rest = skip_ws_and_comments(rest);
    if rest.is_empty() || rest.starts_with(';') {
        return true;
    }
    // Optional schema name (e.g., `VACUUM main;`), but never `VACUUM INTO ...`.
    let Some((next, rest)) = take_ident_or_quoted(rest) else { return false };
    if next.eq_ignore_ascii_case("into") {
        return false;
    }
    let rest = skip_ws_and_comments(rest);
    rest.is_empty() || rest.starts_with(';')
}

fn skip_ws_and_comments(mut s: &str) -> &str {
    loop {
        s = s.trim_start();
        if let Some(after) = s.strip_prefix("--") {
            s = match after.find('\n') {
                Some(idx) => &after[idx + 1..],
                None => "",
            };
        } else if let Some(after) = s.strip_prefix("/*") {
            s = match after.find("*/") {
                Some(idx) => &after[idx + 2..],
                None => "",
            };
        } else {
            return s;
        }
    }
}

fn take_ident(s: &str) -> Option<(&str, &str)> {
    let bytes = s.as_bytes();
    if bytes.is_empty() || !(bytes[0].is_ascii_alphabetic() || bytes[0] == b'_') {
        return None;
    }
    let mut end = 1;
    while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
        end += 1;
    }
    Some((&s[..end], &s[end..]))
}

fn take_ident_or_quoted(s: &str) -> Option<(&str, &str)> {
    if let Some(rest) = s.strip_prefix('"') {
        let end = rest.find('"')?;
        return Some((&rest[..end], &rest[end + 1..]));
    }
    take_ident(s)
}

// ---------- raw prepared statement wrapper ----------

struct RawStmt<'conn> {
    conn: &'conn Connection,
    ptr: *mut ffi::sqlite3_stmt,
}

#[derive(PartialEq, Eq)]
enum StepOutcome {
    Row,
    Done,
}

impl<'conn> RawStmt<'conn> {
    /// Prepares the first statement in `sql` and returns `(Option<RawStmt>, tail_slice)`.
    fn prepare_one(
        conn: &'conn Connection,
        sql: &str,
        db_path: &Path,
        label: &str,
        progress: &Progress,
    ) -> Result<(Option<Self>, usize), String> {
        let Ok(len) = c_int::try_from(sql.len()) else {
            return Err(t!("The SQL statement is too long (limit is 1 MB).").into());
        };
        let mut stmt_ptr: *mut ffi::sqlite3_stmt = ptr::null_mut();
        let mut tail_ptr: *const c_char = ptr::null();
        let c_sql = sql.as_bytes().as_ptr().cast::<c_char>();
        let rc = unsafe { ffi::sqlite3_prepare_v3(conn.handle(), c_sql, len, 0, &raw mut stmt_ptr, &raw mut tail_ptr) };
        if rc != ffi::SQLITE_OK {
            if !stmt_ptr.is_null() {
                unsafe { ffi::sqlite3_finalize(stmt_ptr) };
            }
            return Err(handle_sqlite_rc(conn, rc, db_path, label, progress));
        }
        let consumed = if tail_ptr.is_null() {
            sql.len()
        } else {
            let off = (tail_ptr as isize) - (c_sql as isize);
            if off <= 0 { sql.len() } else { (off as usize).min(sql.len()) }
        };
        let stmt = if stmt_ptr.is_null() { None } else { Some(Self { conn, ptr: stmt_ptr }) };
        Ok((stmt, consumed))
    }

    fn sql_text(&self) -> &str {
        unsafe {
            let ptr = ffi::sqlite3_sql(self.ptr);
            if ptr.is_null() {
                ""
            } else {
                CStr::from_ptr(ptr).to_str().unwrap_or("")
            }
        }
    }

    fn readonly(&self) -> bool {
        unsafe { ffi::sqlite3_stmt_readonly(self.ptr) != 0 }
    }

    fn column_count(&self) -> usize {
        unsafe { ffi::sqlite3_column_count(self.ptr).max(0) as usize }
    }

    fn column_name(&self, idx: usize) -> String {
        unsafe {
            let ptr = ffi::sqlite3_column_name(self.ptr, idx as c_int);
            if ptr.is_null() {
                String::new()
            } else {
                CStr::from_ptr(ptr).to_string_lossy().into_owned()
            }
        }
    }

    fn column_decltype(&self, idx: usize) -> Option<String> {
        unsafe {
            let ptr = ffi::sqlite3_column_decltype(self.ptr, idx as c_int);
            if ptr.is_null() {
                None
            } else {
                Some(CStr::from_ptr(ptr).to_string_lossy().into_owned())
            }
        }
    }

    fn parameter_count(&self) -> usize {
        unsafe { ffi::sqlite3_bind_parameter_count(self.ptr).max(0) as usize }
    }

    fn parameter_name(&self, one_based: usize) -> Option<String> {
        unsafe {
            let ptr = ffi::sqlite3_bind_parameter_name(self.ptr, one_based as c_int);
            if ptr.is_null() {
                None
            } else {
                Some(CStr::from_ptr(ptr).to_string_lossy().into_owned())
            }
        }
    }

    fn parameter_index(&self, name: &str) -> Option<usize> {
        let c_name = CString::new(name).ok()?;
        let idx = unsafe { ffi::sqlite3_bind_parameter_index(self.ptr, c_name.as_ptr()) };
        (idx > 0).then_some(idx as usize)
    }

    fn bind(&self, one_based: usize, value: &SqlParam, db_path: &Path, label: &str, progress: &Progress) -> Result<(), String> {
        let idx = one_based as c_int;
        let rc = unsafe {
            match value {
                SqlParam::Null => ffi::sqlite3_bind_null(self.ptr, idx),
                SqlParam::Integer(i) => ffi::sqlite3_bind_int64(self.ptr, idx, *i),
                SqlParam::Real(f) => ffi::sqlite3_bind_double(self.ptr, idx, *f),
                SqlParam::Text(s) => {
                    if s.is_empty() {
                        ffi::sqlite3_bind_text64(self.ptr, idx, c"".as_ptr(), 0, ffi::SQLITE_STATIC(), ffi::SQLITE_UTF8 as u8)
                    } else {
                        ffi::sqlite3_bind_text64(
                            self.ptr,
                            idx,
                            s.as_ptr().cast::<c_char>(),
                            s.len() as ffi::sqlite3_uint64,
                            ffi::SQLITE_TRANSIENT(),
                            ffi::SQLITE_UTF8 as u8,
                        )
                    }
                }
                SqlParam::Blob(b) => {
                    if b.is_empty() {
                        ffi::sqlite3_bind_zeroblob64(self.ptr, idx, 0)
                    } else {
                        ffi::sqlite3_bind_blob64(
                            self.ptr,
                            idx,
                            b.as_ptr().cast::<c_void>(),
                            b.len() as ffi::sqlite3_uint64,
                            ffi::SQLITE_TRANSIENT(),
                        )
                    }
                }
            }
        };
        if rc == ffi::SQLITE_OK {
            Ok(())
        } else {
            Err(handle_sqlite_rc(self.conn, rc, db_path, label, progress))
        }
    }

    fn step(&self, db_path: &Path, label: &str, progress: &Progress) -> Result<StepOutcome, String> {
        let rc = unsafe { ffi::sqlite3_step(self.ptr) };
        match rc {
            ffi::SQLITE_ROW => Ok(StepOutcome::Row),
            ffi::SQLITE_DONE => Ok(StepOutcome::Done),
            other => Err(handle_sqlite_rc(self.conn, other, db_path, label, progress)),
        }
    }

    /// The length of a text or blob.
    fn cell_bytes(&self, idx: usize) -> usize {
        let col = idx as c_int;
        unsafe {
            match ffi::sqlite3_column_type(self.ptr, col) {
                ffi::SQLITE_TEXT | ffi::SQLITE_BLOB => ffi::sqlite3_column_bytes(self.ptr, col).max(0) as usize,
                _ => 0,
            }
        }
    }

    /// Reads column `idx` into our compact JSON wire form plus its approximate JSON byte length.
    fn read_cell(&self, idx: usize) -> (Value, usize) {
        let col = idx as c_int;
        unsafe {
            match ffi::sqlite3_column_type(self.ptr, col) {
                ffi::SQLITE_NULL => (Value::Null, 4),
                ffi::SQLITE_INTEGER => {
                    let i = ffi::sqlite3_column_int64(self.ptr, col);
                    encode_i64(i)
                }
                ffi::SQLITE_FLOAT => {
                    let f = ffi::sqlite3_column_double(self.ptr, col);
                    encode_f64(f)
                }
                ffi::SQLITE_TEXT => {
                    let ptr = ffi::sqlite3_column_text(self.ptr, col);
                    let len = ffi::sqlite3_column_bytes(self.ptr, col).max(0) as usize;
                    let bytes = if len == 0 || ptr.is_null() { &[] } else { std::slice::from_raw_parts(ptr, len) };
                    let text = String::from_utf8_lossy(bytes).into_owned();
                    let size = json_string_bytes(&text);
                    (Value::String(text), size)
                }
                ffi::SQLITE_BLOB => {
                    let ptr = ffi::sqlite3_column_blob(self.ptr, col);
                    let len = ffi::sqlite3_column_bytes(self.ptr, col).max(0) as usize;
                    let bytes = if len == 0 || ptr.is_null() {
                        &[]
                    } else {
                        std::slice::from_raw_parts(ptr.cast::<u8>(), len)
                    };
                    let b64 = STANDARD.encode(bytes);
                    let size = 8 + b64.len();
                    (json!({ "b": b64 }), size)
                }
                _ => (Value::Null, 4),
            }
        }
    }
}

impl Drop for RawStmt<'_> {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe { ffi::sqlite3_finalize(self.ptr) };
            self.ptr = ptr::null_mut();
        }
    }
}

// ---------- query & exec execution ----------

#[allow(clippy::too_many_arguments)]
fn run_query(
    conn: &Connection,
    db_path: &Path,
    label: &str,
    write: bool,
    in_step_vacuum: &AtomicBool,
    progress: &Progress,
    sql: &str,
    params: &BindParams,
    limit: usize,
    timeout: Duration,
) -> Result<Value, String> {
    if timeout < BUSY_TIMEOUT {
        let _ = conn.busy_timeout(timeout);
    }

    let stmt = prepare_single(conn, sql, db_path, label, progress)?;
    bind_all(&stmt, params, db_path, label, progress)?;

    let col_count = stmt.column_count();
    let mut columns = Vec::with_capacity(col_count);
    let mut bytes: usize = 256;
    for i in 0..col_count {
        let name = stmt.column_name(i);
        let decl_type = stmt.column_decltype(i);
        bytes += 24 + json_string_bytes(&name) + decl_type.as_deref().map_or(4, json_string_bytes);
        columns.push(json!({ "name": name, "type": decl_type }));
    }
    if bytes > MAX_REPLY_BYTES {
        return Err(t!("The columns are too large to return.").into());
    }

    let readonly = stmt.readonly();
    let total_before = conn.total_changes();
    let mut rows: Vec<Value> = Vec::new();
    let mut more = false;
    let mut stopped_collecting = false;

    let _vacuum = VacuumGuard::enter(conn, write, in_step_vacuum, stmt.sql_text());

    if col_count == 0 {
        while stmt.step(db_path, label, progress)? == StepOutcome::Row {}
    } else {
        while stmt.step(db_path, label, progress)? == StepOutcome::Row {
            if stopped_collecting {
                continue;
            }
            if rows.len() >= limit {
                more = true;
                if readonly {
                    break;
                }
                stopped_collecting = true;
                continue;
            }
            let (row_val, row_bytes) = read_row(&stmt, col_count);
            if bytes + row_bytes > MAX_REPLY_BYTES {
                if rows.is_empty() {
                    return Err(
                        t!("The first row is too large to return (limit is 4 MB). Use substr() or select fewer columns.")
                            .into(),
                    );
                }
                more = true;
                if readonly {
                    break;
                }
                stopped_collecting = true;
                continue;
            }
            bytes += row_bytes;
            rows.push(row_val);
        }
    }

    let (changes, last_rowid) = if readonly || conn.total_changes() == total_before {
        (0_u64, Value::from(0))
    } else {
        (conn.changes(), encode_i64(conn.last_insert_rowid()).0)
    };

    Ok(json!({
        "columns": columns,
        "rows": rows,
        "more": more,
        "changes": changes,
        "lastInsertRowid": last_rowid,
    }))
}

#[allow(clippy::too_many_arguments)]
fn run_exec(
    conn: &Connection,
    db_path: &Path,
    label: &str,
    write: bool,
    in_step_vacuum: &AtomicBool,
    progress: &Progress,
    sql: &str,
    timeout: Duration,
) -> Result<Value, String> {
    if timeout < BUSY_TIMEOUT {
        let _ = conn.busy_timeout(timeout);
    }

    let mut rest = sql;
    while !rest.is_empty() {
        if progress.check() {
            return Err(interrupt_error(progress));
        }
        let (stmt, consumed) = RawStmt::prepare_one(conn, rest, db_path, label, progress)?;
        if let Some(stmt) = stmt {
            let _vacuum = VacuumGuard::enter(conn, write, in_step_vacuum, stmt.sql_text());
            while stmt.step(db_path, label, progress)? == StepOutcome::Row {}
        }
        if consumed == 0 || consumed >= rest.len() {
            break;
        }
        rest = &rest[consumed..];
    }
    Ok(Value::Null)
}

/// Prepares exactly one non-empty SQL statement. Trailing comments, whitespace and `;` are allowed;
/// a second statement or empty SQL is an error.
fn prepare_single<'conn>(
    conn: &'conn Connection,
    sql: &str,
    db_path: &Path,
    label: &str,
    progress: &Progress,
) -> Result<RawStmt<'conn>, String> {
    let mut rest = sql;
    let mut first: Option<RawStmt<'conn>> = None;
    while !rest.is_empty() {
        let (stmt, consumed) = RawStmt::prepare_one(conn, rest, db_path, label, progress)?;
        if let Some(stmt) = stmt {
            if first.is_some() {
                drop(stmt);
                return Err(t!("query accepts only one SQL statement. Use exec to run several statements.").into());
            }
            first = Some(stmt);
        }
        if consumed == 0 || consumed >= rest.len() {
            break;
        }
        rest = &rest[consumed..];
    }
    first.ok_or_else(|| t!("The SQL statement is empty.").into())
}

fn bind_all(stmt: &RawStmt<'_>, params: &BindParams, db_path: &Path, label: &str, progress: &Progress) -> Result<(), String> {
    let expected = stmt.parameter_count();
    match params {
        BindParams::None => {
            if expected != 0 {
                return Err(t!("Expected {expected} parameters, got 0.", expected));
            }
            Ok(())
        }
        BindParams::Positional(values) => {
            if values.len() != expected {
                let got = values.len();
                return Err(t!("Expected {expected} parameters, got {got}.", expected, got));
            }
            for (i, val) in values.iter().enumerate() {
                stmt.bind(i + 1, val, db_path, label, progress)?;
            }
            Ok(())
        }
        BindParams::Named(entries) => {
            let mut bound = vec![false; expected];
            for (key, val) in entries {
                let idx = resolve_named_param(stmt, key)?;
                if bound[idx - 1] {
                    return Err(t!("The parameter {key} was given more than once.", key));
                }
                bound[idx - 1] = true;
                stmt.bind(idx, val, db_path, label, progress)?;
            }
            for (i, is_bound) in bound.iter().enumerate() {
                if !is_bound {
                    if let Some(name) = stmt.parameter_name(i + 1) {
                        return Err(t!("Missing value for parameter {name}.", name));
                    }
                    let pos = i + 1;
                    return Err(t!("Missing value for parameter ?{pos}.", pos));
                }
            }
            Ok(())
        }
    }
}

fn resolve_named_param(stmt: &RawStmt<'_>, key: &str) -> Result<usize, String> {
    if key.starts_with([':', '@', '$']) {
        return stmt
            .parameter_index(key)
            .ok_or_else(|| t!("Unknown parameter: {key}", key));
    }
    let mut found: Option<usize> = None;
    for prefix in [':', '@', '$'] {
        let mut candidate = String::with_capacity(key.len() + 1);
        candidate.push(prefix);
        candidate.push_str(key);
        if let Some(idx) = stmt.parameter_index(&candidate) {
            if found.is_some() {
                return Err(t!("The parameter {key} matches more than one prefix. Write :, @ or $ in front of it.", key));
            }
            found = Some(idx);
        }
    }
    found.ok_or_else(|| t!("Unknown parameter: {key}", key))
}

fn read_row(stmt: &RawStmt<'_>, col_count: usize) -> (Value, usize) {
    let mut cells = Vec::with_capacity(col_count);
    let mut bytes: usize = 3; // `[` + `]` + `,`
    for i in 0..col_count {
        // Not even copied when it is too much.
        if bytes + stmt.cell_bytes(i) > MAX_REPLY_BYTES {
            return (Value::Null, MAX_REPLY_BYTES + 1);
        }
        let (cell, cell_bytes) = stmt.read_cell(i);
        bytes += cell_bytes + 1;
        cells.push(cell);
    }
    (Value::Array(cells), bytes)
}

// ---------- wire encoding & decoding ----------

fn encode_i64(i: i64) -> (Value, usize) {
    if (-MAX_SAFE_INT..=MAX_SAFE_INT).contains(&i) {
        (Value::Number(Number::from(i)), 21)
    } else {
        let s = i.to_string();
        let size = 8 + s.len();
        (json!({ "i": s }), size)
    }
}

fn encode_f64(f: f64) -> (Value, usize) {
    if f.is_finite() {
        match Number::from_f64(f) {
            Some(n) => (Value::Number(n), 24),
            None => (Value::Null, 4),
        }
    } else if f.is_infinite() {
        let tag = if f.is_sign_positive() { "inf" } else { "-inf" };
        (json!({ "f": tag }), 12)
    } else {
        (json!({ "f": "nan" }), 12)
    }
}

fn json_string_bytes(s: &str) -> usize {
    let mut len = 2; // quotes
    for &b in s.as_bytes() {
        len += match b {
            b'"' | b'\\' | b'\x08' | b'\x0c' | b'\n' | b'\r' | b'\t' => 2,
            0..=0x1f => 6,
            _ => 1,
        };
    }
    len
}

fn parse_bind_params(val: Option<&Value>) -> Result<BindParams, String> {
    match val {
        None | Some(Value::Null) => Ok(BindParams::None),
        Some(Value::Array(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(decode_param(item)?);
            }
            Ok(BindParams::Positional(out))
        }
        Some(Value::Object(map)) => {
            let mut out = Vec::with_capacity(map.len());
            for (k, v) in map {
                out.push((k.clone(), decode_param(v)?));
            }
            Ok(BindParams::Named(out))
        }
        Some(_) => Err(t!("Parameters must be an array or an object.").into()),
    }
}

fn decode_param(val: &Value) -> Result<SqlParam, String> {
    match val {
        Value::Null => Ok(SqlParam::Null),
        Value::Bool(b) => Ok(SqlParam::Integer(i64::from(*b))),
        Value::Number(n) => {
            // A safe integer binds as INTEGER; any other finite number binds as REAL.
            if let Some(i) = n.as_i64()
                && (-MAX_SAFE_INT..=MAX_SAFE_INT).contains(&i)
            {
                return Ok(SqlParam::Integer(i));
            }
            if let Some(f) = n.as_f64().filter(|f| f.is_finite()) {
                return Ok(SqlParam::Real(f));
            }
            Err(t!("A parameter number isn't valid.").into())
        }
        Value::String(s) => Ok(SqlParam::Text(s.clone())),
        Value::Object(map) => decode_tagged_param(map),
        Value::Array(_) => Err(t!("Unsupported parameter value.").into()),
    }
}

fn decode_tagged_param(map: &Map<String, Value>) -> Result<SqlParam, String> {
    if map.len() != 1 {
        return Err(t!("Unsupported parameter value.").into());
    }
    if let Some(Value::String(s)) = map.get("i") {
        let i = s
            .parse::<i64>()
            .map_err(|_| t!("Integer parameter must fit in a 64-bit signed integer."))?;
        return Ok(SqlParam::Integer(i));
    }
    if let Some(Value::String(b64)) = map.get("b") {
        let bytes = STANDARD.decode(b64).map_err(|_| t!("The binary parameter isn't valid."))?;
        if bytes.len() > MAX_VALUE_LENGTH as usize {
            return Err(t!("A parameter is too large.").into());
        }
        return Ok(SqlParam::Blob(bytes));
    }
    if let Some(Value::String(tag)) = map.get("f") {
        return match tag.as_str() {
            "inf" => Ok(SqlParam::Real(f64::INFINITY)),
            "-inf" => Ok(SqlParam::Real(f64::NEG_INFINITY)),
            "nan" => Ok(SqlParam::Null),
            _ => Err(t!("Unsupported parameter value.").into()),
        };
    }
    Err(t!("Unsupported parameter value.").into())
}

fn opt_bool(val: Option<&Value>) -> Result<bool, String> {
    match val {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(baton_i18n::text(FORMAT_ERROR).into()),
    }
}

fn parse_limit(val: Option<&Value>) -> Result<usize, String> {
    match val {
        None | Some(Value::Null) => Ok(DEFAULT_LIMIT),
        Some(Value::Number(n)) => {
            let num = n
                .as_f64()
                .filter(|f| f.is_finite())
                .ok_or_else(|| t!("The limit value isn't valid."))?;
            Ok(num.clamp(MIN_LIMIT as f64, MAX_LIMIT as f64) as usize)
        }
        Some(_) => Err(t!("The limit value isn't valid.").into()),
    }
}

fn parse_timeout(val: Option<&Value>) -> Result<Duration, String> {
    let ms = match val {
        None | Some(Value::Null) => DEFAULT_TIMEOUT_MS,
        Some(Value::Number(n)) => {
            if let Some(u) = n.as_u64() {
                u.clamp(MIN_TIMEOUT_MS, MAX_TIMEOUT_MS)
            } else if let Some(i) = n.as_i64() {
                i.clamp(MIN_TIMEOUT_MS as i64, MAX_TIMEOUT_MS as i64) as u64
            } else if let Some(f) = n.as_f64().filter(|f| f.is_finite()) {
                (f.round() as i64).clamp(MIN_TIMEOUT_MS as i64, MAX_TIMEOUT_MS as i64) as u64
            } else {
                return Err(t!("The timeout value isn't valid.").into());
            }
        }
        Some(_) => return Err(t!("The timeout value isn't valid.").into()),
    };
    Ok(Duration::from_millis(ms))
}

// ---------- error handling & path scrubbing ----------

fn interrupt_error(progress: &Progress) -> String {
    if progress.closed.load(Ordering::Acquire) {
        baton_i18n::text(CLOSED_ERROR).into()
    } else if progress.cancelled.load(Ordering::Acquire) {
        baton_i18n::text(CANCELLED_ERROR).into()
    } else if progress.timed_out.load(Ordering::Acquire) {
        baton_i18n::text(TIMEOUT_ERROR).into()
    } else {
        let limit = progress.deadline_ms.load(Ordering::Acquire);
        if limit != 0 && progress.start.elapsed().as_millis() as u64 >= limit {
            baton_i18n::text(TIMEOUT_ERROR).into()
        } else {
            baton_i18n::text(CANCELLED_ERROR).into()
        }
    }
}

fn handle_sqlite_rc(conn: &Connection, rc: c_int, db_path: &Path, label: &str, progress: &Progress) -> String {
    let base = rc & 0xff;
    if base == ffi::SQLITE_INTERRUPT {
        return interrupt_error(progress);
    }
    if base == ffi::SQLITE_BUSY && progress.check() {
        return interrupt_error(progress);
    }
    let raw = unsafe {
        let ptr = ffi::sqlite3_errmsg(conn.handle());
        if ptr.is_null() {
            format!("SQLite error ({rc})")
        } else {
            CStr::from_ptr(ptr).to_string_lossy().into_owned()
        }
    };
    scrub_paths(raw, db_path, label)
}

fn format_sqlite_err(err: &rusqlite::Error, db_path: &Path, label: &str) -> String {
    let msg = match err {
        rusqlite::Error::SqliteFailure(_, Some(msg)) => msg.clone(),
        other => other.to_string(),
    };
    scrub_paths(msg, db_path, label)
}

/// Keeps SQLite's own message while removing any absolute path of this computer.
fn scrub_paths(mut message: String, db_path: &Path, label: &str) -> String {
    let full = db_path.to_string_lossy().into_owned();
    let mut full_variants = vec![full.clone()];
    if let Some(stripped) = full.strip_prefix(r"\\?\") {
        full_variants.push(stripped.to_owned());
    }
    for v in full_variants.clone() {
        if v.contains('\\') {
            full_variants.push(v.replace('\\', "/"));
        }
    }
    for variant in &full_variants {
        if !variant.is_empty() && message.contains(variant.as_str()) {
            message = message.replace(variant.as_str(), label);
        }
    }

    if let Some(parent) = db_path.parent() {
        let p = parent.to_string_lossy().into_owned();
        let mut parent_variants = vec![p.clone()];
        if let Some(stripped) = p.strip_prefix(r"\\?\") {
            parent_variants.push(stripped.to_owned());
        }
        for v in parent_variants.clone() {
            if v.contains('\\') {
                parent_variants.push(v.replace('\\', "/"));
            }
        }
        for variant in &parent_variants {
            if !variant.is_empty() && message.contains(variant.as_str()) {
                let with_sep_slash = format!("{variant}/");
                let with_sep_back = format!("{variant}\\");
                message = message.replace(&with_sep_slash, "");
                message = message.replace(&with_sep_back, "");
                message = message.replace(variant.as_str(), "");
            }
        }
    }
    message
}

#[cfg(test)]
#[path = "ext_sqlite_tests.rs"]
mod tests;
