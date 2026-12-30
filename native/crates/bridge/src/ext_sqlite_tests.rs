use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use baton_ext::permissions::Permissions;
use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::*;

struct Temp(PathBuf);

impl Temp {
    fn new(name: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("baton-ext-sqlite-{name}-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn folder(&self) -> String {
        self.0.to_string_lossy().into_owned()
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.0.join(rel)
    }

    /// Creates a real SQLite file at `rel` and runs `setup` SQL on it.
    fn make_db(&self, rel: &str, setup: &str) -> PathBuf {
        let path = self.path(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        let conn = Connection::open(&path).unwrap();
        if !setup.is_empty() {
            conn.execute_batch(setup).unwrap();
        }
        path
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Demo {
    tmp: Temp,
    sqlites: Sqlites,
}

impl Demo {
    fn new(name: &str, allowed: Value) -> Self {
        let tmp = Temp::new(name);
        let perms = Permissions::read(allowed.as_object().unwrap()).unwrap();
        // It counts as denied whatever is asked, unless a test puts another one there.
        let sqlites = Sqlites::new(Arc::new(Access::new(perms)), Picked::databases(&tmp.0, "demo", "s"), Asker::fake(|_| Chosen::Deny));
        Self { tmp, sqlites }
    }

    fn ask(&mut self, method: &str, params: Value) -> oneshot::Receiver<Result<Value, String>> {
        let folder = self.tmp.folder();
        let (tx, rx) = oneshot::channel();
        self.sqlites.request(Some(&folder), method, &params, move |res| drop(tx.send(res)));
        rx
    }

    async fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let res = done(self.ask(method, params)).await;
        if let Err(err) = &res {
            assert!(!err.contains("baton-ext-sqlite-"), "{method} leaked absolute path: {err}");
        }
        res
    }

    async fn open(&mut self, id: u64, path: &str, write: bool, create: bool) -> Result<Value, String> {
        self.call("sqlite.open", json!({ "id": id, "path": path, "write": write, "create": create })).await
    }

    async fn query(&mut self, id: u64, sql: &str, params: Value) -> Result<Value, String> {
        self.call("sqlite.query", json!({ "id": id, "sql": sql, "params": params })).await
    }

    async fn exec(&mut self, id: u64, sql: &str) -> Result<Value, String> {
        self.call("sqlite.exec", json!({ "id": id, "sql": sql })).await
    }

    async fn close(&mut self, id: u64) -> Result<Value, String> {
        self.call("sqlite.close", json!({ "id": id })).await
    }
}

async fn done(rx: oneshot::Receiver<Result<Value, String>>) -> Result<Value, String> {
    tokio::time::timeout(Duration::from_secs(15), rx).await.expect("timed out waiting for reply").unwrap()
}

fn rw() -> Value {
    json!({ "files.read": ["**"], "files.write": ["**"] })
}

fn ro() -> Value {
    json!({ "files.read": ["**"] })
}

#[tokio::test]
async fn permissions_protected_paths_and_symlinks() {
    let mut demo = Demo::new("perms", json!({ "files.read": ["data/**"], "files.write": ["data/rw/**"] }));
    demo.tmp.make_db("data/ro.db", "CREATE TABLE t(x INT); INSERT INTO t VALUES (1);");
    demo.tmp.make_db("data/rw/w.db", "CREATE TABLE t(x INT);");
    demo.tmp.make_db("other.db", "");
    fs::create_dir_all(demo.tmp.path("data/sub")).unwrap();

    // Missing files.read or files.write.
    let mut none = Demo::new("none", json!({}));
    none.tmp.make_db("a.db", "");
    assert!(none.open(1, "a.db", false, false).await.unwrap_err().contains("files.read"));

    let mut only_write = Demo::new("only-write", json!({ "files.write": ["**"] }));
    only_write.tmp.make_db("a.db", "");
    assert!(only_write.open(1, "a.db", true, false).await.unwrap_err().contains("files.read"));

    let mut only_read = Demo::new("only-read", ro());
    only_read.tmp.make_db("a.db", "");
    assert!(only_read.open(1, "a.db", true, false).await.unwrap_err().contains("files.write"));

    // Glob matching: read allowed, write not allowed on data/ro.db.
    demo.open(1, "data/ro.db", false, false).await.unwrap();
    demo.close(1).await.unwrap();
    assert!(demo.open(2, "data/ro.db", true, false).await.unwrap_err().contains("not allowed").then_some(()).is_none());
    assert!(demo.open(3, "data/ro.db", true, false).await.unwrap_err().contains("isn't allowed"));
    assert!(demo.open(4, "other.db", false, false).await.unwrap_err().contains("isn't allowed"));
    demo.open(5, "data/rw/w.db", true, false).await.unwrap();
    demo.close(5).await.unwrap();

    // Protected files and malformed paths are always refused, even with ** permissions.
    let mut full = Demo::new("prot", rw());
    full.tmp.make_db(".env", "");
    full.tmp.make_db(".env.local", "");
    full.tmp.make_db(".git/index.db", "");
    full.tmp.make_db(".baton/state.db", "");
    full.tmp.make_db(".vscode/state.db", "");
    for (id, (path, write)) in [
        (".env", false),
        (".env.local", false),
        (".git/index.db", false),
        (".baton/state.db", false),
        (".vscode/state.db", true),
        ("../outside.db", false),
        ("a/../b.db", false),
        ("/etc/passwd", false),
        ("a\\b.db", false),
        ("C:/x.db", false),
    ]
    .into_iter()
    .enumerate()
    {
        assert!(full.open((id + 1) as u64, path, write, false).await.is_err(), "{path} write={write}");
    }

    // No folder open.
    let (tx, rx) = oneshot::channel();
    full.sqlites.request(None, "sqlite.open", &json!({ "id": 100, "path": "a.db" }), move |r| drop(tx.send(r)));
    assert!(done(rx).await.unwrap_err().contains("No folder"));

    // Symlink escaping the folder or pointing to a protected file.
    #[cfg(unix)]
    {
        let outside = Temp::new("outside");
        let ext_db = outside.make_db("secret.db", "CREATE TABLE s(x INT);");
        std::os::unix::fs::symlink(&ext_db, full.tmp.path("escape.db")).unwrap();
        std::os::unix::fs::symlink(full.tmp.path(".env"), full.tmp.path("link-env.db")).unwrap();
        assert!(full.open(200, "escape.db", false, false).await.is_err());
        assert!(full.open(201, "link-env.db", false, false).await.is_err());

        // Symlink inside the folder to an allowed target works.
        let real = full.tmp.make_db("real.db", "CREATE TABLE ok(x INT); INSERT INTO ok VALUES (7);");
        std::os::unix::fs::symlink(&real, full.tmp.path("alias.db")).unwrap();
        full.open(202, "alias.db", false, false).await.unwrap();
        let res = full.query(202, "SELECT x FROM ok", Value::Null).await.unwrap();
        assert_eq!(res["rows"], json!([[7]]));
        full.close(202).await.unwrap();
    }
}

#[tokio::test]
async fn readonly_create_and_approved_open() {
    let mut demo = Demo::new("ro-create", rw());
    demo.tmp.make_db("ro.db", "CREATE TABLE t(x INT); INSERT INTO t VALUES (1);");
    fs::create_dir_all(demo.tmp.path("dir")).unwrap();

    // Missing file without create, directory, create without write, missing parent dir.
    assert!(demo.open(1, "missing.db", false, false).await.unwrap_err().contains("not found"));
    assert!(demo.open(2, "missing.db", true, false).await.unwrap_err().contains("not found"));
    assert!(demo.open(3, "missing.db", false, true).await.unwrap_err().contains("write"));
    assert!(demo.open(4, "dir", false, false).await.unwrap_err().contains("Not a file"));
    assert!(demo.open(5, "no-parent/new.db", true, true).await.unwrap_err().contains("parent folder"));

    // Read-only cannot write.
    demo.open(6, "ro.db", false, false).await.unwrap();
    assert_eq!(demo.query(6, "SELECT x FROM t", Value::Null).await.unwrap()["rows"], json!([[1]]));
    assert!(demo.query(6, "INSERT INTO t VALUES (2)", Value::Null).await.unwrap_err().to_lowercase().contains("readonly"));
    assert!(demo.exec(6, "CREATE TABLE u(x INT)").await.unwrap_err().to_lowercase().contains("readonly"));
    assert!(demo.query(6, "VACUUM", Value::Null).await.is_err());
    demo.close(6).await.unwrap();

    // Create makes a new database when parent exists.
    demo.open(7, "dir/created.db", true, true).await.unwrap();
    demo.exec(7, "CREATE TABLE items(id INTEGER PRIMARY KEY, name TEXT);").await.unwrap();
    let ins = demo.query(7, "INSERT INTO items(name) VALUES (?1)", json!(["hi"])).await.unwrap();
    assert_eq!(ins["changes"], 1);
    assert_eq!(ins["lastInsertRowid"], 1);
    demo.close(7).await.unwrap();
    assert!(demo.tmp.path("dir/created.db").is_file());
}

#[tokio::test]
async fn value_types_round_trip_and_parameters() {
    let mut demo = Demo::new("types", rw());
    demo.open(1, "types.db", true, true).await.unwrap();
    demo.exec(
        1,
        "CREATE TABLE vals (
            id INTEGER PRIMARY KEY,
            i INTEGER,
            r REAL,
            t TEXT,
            b BLOB
        );",
    )
    .await
    .unwrap();

    let blob = vec![0_u8, 1, 2, 127, 128, 255];
    let blob_b64 = STANDARD.encode(&blob);
    let safe_max = MAX_SAFE_INT;
    let safe_min = -MAX_SAFE_INT;
    let big_pos = (MAX_SAFE_INT + 1).to_string();
    let big_neg = (-MAX_SAFE_INT - 1).to_string();

    // Safe ints, bigints, i64 MIN/MAX, booleans, finite reals, non-safe-int float as REAL, +/-Infinity, blobs, strings, NULL.
    let rows_in = vec![
        json!([1, 0, 1.5, "hello 🌍", { "b": blob_b64 }]),
        json!([2, safe_max, 9007199254740992_i64, "", { "b": "" }]),
        json!([3, safe_min, { "f": "inf" }, null, null]),
        json!([4, { "i": big_pos }, { "f": "-inf" }, "line\nbreak", { "b": blob_b64 }]),
        json!([5, { "i": big_neg }, -0.25, "a\"b\\c", null]),
        json!([6, { "i": i64::MAX.to_string() }, 0.0, null, null]),
        json!([7, { "i": i64::MIN.to_string() }, { "f": "nan" }, null, null]),
        json!([8, true, false, "bools", null]),
    ];
    for params in rows_in {
        let r = demo.query(1, "INSERT INTO vals(id, i, r, t, b) VALUES (?1, ?2, ?3, ?4, ?5)", params).await.unwrap();
        assert_eq!(r["columns"], json!([]));
        assert_eq!(r["rows"], json!([]));
        assert_eq!(r["changes"], 1);
    }

    // Verify 9007199254740992 (plain number outside safe int range) was bound as REAL, while {"i": ...} was bound as INTEGER.
    let typeof_res = demo
        .query(1, "SELECT id, typeof(i), typeof(r), typeof(t), typeof(b) FROM vals ORDER BY id", Value::Null)
        .await
        .unwrap();
    assert_eq!(
        typeof_res["columns"],
        json!([
            { "name": "id", "type": "INTEGER" },
            { "name": "typeof(i)", "type": null },
            { "name": "typeof(r)", "type": null },
            { "name": "typeof(t)", "type": null },
            { "name": "typeof(b)", "type": null },
        ])
    );
    assert_eq!(
        typeof_res["rows"],
        json!([
            [1, "integer", "real", "text", "blob"],
            [2, "integer", "real", "text", "blob"],
            [3, "integer", "real", "null", "null"],
            [4, "integer", "real", "text", "blob"],
            [5, "integer", "real", "text", "null"],
            [6, "integer", "real", "null", "null"],
            [7, "integer", "null", "null", "null"],
            [8, "integer", "real", "text", "null"],
        ])
    );
    // Verify raw parameter binding types without table column affinity:
    // true/false -> INTEGER 1/0, safe int -> INTEGER, non-safe int number -> REAL, tagged bigint -> INTEGER.
    let raw_types = demo
        .query(
            1,
            "SELECT typeof(?1), ?1, typeof(?2), ?2, typeof(?3), typeof(?4), typeof(?5)",
            json!([true, false, MAX_SAFE_INT, 9007199254740992_i64, { "i": "9007199254740992" }]),
        )
        .await
        .unwrap();
    assert_eq!(raw_types["rows"], json!([["integer", 1, "integer", 0, "integer", "real", "integer"]]));
    // Readonly SELECT resets changes/lastInsertRowid to 0.
    assert_eq!(typeof_res["changes"], 0);
    assert_eq!(typeof_res["lastInsertRowid"], 0);

    let got = demo.query(1, "SELECT id, i, r, t, b FROM vals ORDER BY id", Value::Null).await.unwrap();
    assert_eq!(got["rows"][0], json!([1, 0, 1.5, "hello 🌍", { "b": blob_b64 }]));
    assert_eq!(got["rows"][1], json!([2, safe_max, 9007199254740992.0_f64, "", { "b": "" }]));
    assert_eq!(got["rows"][2], json!([3, safe_min, { "f": "inf" }, null, null]));
    assert_eq!(got["rows"][3], json!([4, { "i": big_pos }, { "f": "-inf" }, "line\nbreak", { "b": blob_b64 }]));
    assert_eq!(got["rows"][4], json!([5, { "i": big_neg }, -0.25, "a\"b\\c", null]));
    assert_eq!(got["rows"][5], json!([6, { "i": i64::MAX.to_string() }, 0.0, null, null]));
    assert_eq!(got["rows"][6], json!([7, { "i": i64::MIN.to_string() }, null, null, null]));
    assert_eq!(got["rows"][7], json!([8, 1, 0.0, "bools", null]));

    // Big lastInsertRowid outside ±(2^53-1).
    let big_ins = demo
        .query(1, "INSERT INTO vals(id) VALUES (?1)", json!([{ "i": i64::MAX.to_string() }]))
        .await
        .unwrap();
    assert_eq!(big_ins["lastInsertRowid"], json!({ "i": i64::MAX.to_string() }));

    // Invalid UTF-8 text is read lossily without failing.
    let bad_utf8 = demo.query(1, "SELECT CAST(X'61ff62' AS TEXT) AS s", Value::Null).await.unwrap();
    assert_eq!(bad_utf8["rows"], json!([["a\u{FFFD}b"]]));

    // Out-of-64-bit bigint param fails.
    assert!(demo.query(1, "SELECT ?1", json!([{ "i": "9223372036854775808" }])).await.is_err());
    assert!(demo.query(1, "SELECT ?1", json!([{ "i": "-9223372036854775809" }])).await.is_err());

    // Named params (with and without leading :, @, $) and repeated param.
    let named = demo
        .query(1, "SELECT :a + :a, @b, $c", json!({ "a": 10, "@b": "hi", "c": 3 }))
        .await
        .unwrap();
    assert_eq!(named["rows"], json!([[20, "hi", 3]]));
    let prefixed = demo
        .query(1, "SELECT :a, @b, $c", json!({ ":a": 1, "b": 2, "$c": 3 }))
        .await
        .unwrap();
    assert_eq!(prefixed["rows"], json!([[1, 2, 3]]));

    // Wrong param counts & invalid named params.
    assert!(demo.query(1, "SELECT ?1, ?2", Value::Null).await.is_err());
    assert!(demo.query(1, "SELECT ?1, ?2", json!([1])).await.is_err());
    assert!(demo.query(1, "SELECT ?1", json!([1, 2])).await.is_err());
    assert!(demo.query(1, "SELECT 1", json!([1])).await.is_err());
    assert!(demo.query(1, "SELECT :a, :b", json!({ "a": 1 })).await.is_err());
    assert!(demo.query(1, "SELECT :a", json!({ "a": 1, "extra": 2 })).await.is_err());
    assert!(demo.query(1, "SELECT :a", json!({ "a": 1, ":a": 2 })).await.is_err());
    assert!(demo.query(1, "SELECT :a, $a", json!({ "a": 1 })).await.is_err());
    assert!(demo.query(1, "SELECT ?", json!({ "a": 1 })).await.is_err());

    demo.close(1).await.unwrap();
}

#[tokio::test]
async fn limit_more_big_reply_returning_statements_and_transactions() {
    let mut demo = Demo::new("limits", rw());
    demo.open(1, "limits.db", true, true).await.unwrap();
    demo.exec(1, "CREATE TABLE nums(n INTEGER PRIMARY KEY, body TEXT);").await.unwrap();

    // Multi-statement exec + transactions across several calls.
    demo.query(1, "BEGIN", Value::Null).await.unwrap();
    demo.exec(
        1,
        "WITH RECURSIVE c(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM c WHERE x < 50)
         INSERT INTO nums(n, body) SELECT x, 'v' || x FROM c;",
    )
    .await
    .unwrap();
    demo.query(1, "ROLLBACK", Value::Null).await.unwrap();
    assert_eq!(demo.query(1, "SELECT count(*) FROM nums", Value::Null).await.unwrap()["rows"], json!([[0]]));

    demo.query(1, "BEGIN", Value::Null).await.unwrap();
    demo.exec(
        1,
        "WITH RECURSIVE c(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM c WHERE x < 50)
         INSERT INTO nums(n, body) SELECT x, 'v' || x FROM c;",
    )
    .await
    .unwrap();
    demo.query(1, "COMMIT", Value::Null).await.unwrap();

    // Exact limit vs limit+1.
    let exact = demo
        .call("sqlite.query", json!({ "id": 1, "sql": "SELECT n FROM nums ORDER BY n", "limit": 50 }))
        .await
        .unwrap();
    assert_eq!(exact["rows"].as_array().unwrap().len(), 50);
    assert_eq!(exact["more"], false);

    let limited = demo
        .call("sqlite.query", json!({ "id": 1, "sql": "SELECT n FROM nums ORDER BY n", "limit": 10 }))
        .await
        .unwrap();
    assert_eq!(limited["rows"].as_array().unwrap().len(), 10);
    assert_eq!(limited["more"], true);

    // Non-readonly statement with RETURNING must still run all the way to completion past `limit`!
    demo.exec(1, "CREATE TABLE ret(n INTEGER);").await.unwrap();
    let ret = demo
        .call(
            "sqlite.query",
            json!({ "id": 1, "sql": "INSERT INTO ret(n) SELECT n FROM nums RETURNING n", "limit": 5 }),
        )
        .await
        .unwrap();
    assert_eq!(ret["rows"].as_array().unwrap().len(), 5);
    assert_eq!(ret["more"], true);
    assert_eq!(ret["changes"], 50);
    assert_eq!(demo.query(1, "SELECT count(*) FROM ret", Value::Null).await.unwrap()["rows"], json!([[50]]));

    // Trailing comments, whitespace and `;` are fine in query; two statements or empty SQL are errors.
    let trailing = demo
        .query(1, "  /* lead */ ; SELECT 42 ; -- comment\n ; /* end */ ", Value::Null)
        .await
        .unwrap();
    assert_eq!(trailing["rows"], json!([[42]]));
    assert!(demo.query(1, "SELECT 1; SELECT 2", Value::Null).await.is_err());
    assert!(demo.query(1, "SELECT 1; ; SELECT 2", Value::Null).await.is_err());
    assert!(demo.query(1, "   -- only comment\n ; ; ", Value::Null).await.is_err());

    // Big reply: stops around 4 MB (< 5 MB serialized) with more = true.
    demo.exec(1, "CREATE TABLE big(id INTEGER PRIMARY KEY, s TEXT);").await.unwrap();
    let chunk = "x".repeat(500_000);
    for i in 1..=12 {
        demo.query(1, "INSERT INTO big(id, s) VALUES (?1, ?2)", json!([i, chunk])).await.unwrap();
    }
    let big = demo.query(1, "SELECT id, s FROM big ORDER BY id", Value::Null).await.unwrap();
    assert_eq!(big["more"], true);
    let count = big["rows"].as_array().unwrap().len();
    assert!((6..=9).contains(&count), "unexpected row count: {count}");
    let wire_size = serde_json::to_vec(&big).unwrap().len();
    assert!(wire_size < 5 * 1024 * 1024, "reply wire size too big: {wire_size}");

    // First row alone > 4 MB fails and suggests substr().
    let huge = "y".repeat(4_500_000);
    demo.query(1, "INSERT INTO big(id, s) VALUES (99, ?1)", json!([huge])).await.unwrap();
    let err = demo.query(1, "SELECT s FROM big WHERE id = 99", Value::Null).await.unwrap_err();
    assert!(err.contains("substr()"), "expected substr() hint: {err}");

    demo.close(1).await.unwrap();
}

#[tokio::test]
async fn timeout_cancel_and_close_while_running() {
    let mut demo = Demo::new("interrupt", rw());
    demo.open(1, "int.db", true, true).await.unwrap();

    let endless = "WITH RECURSIVE r(x) AS (VALUES(1) UNION ALL SELECT x + 1 FROM r) SELECT max(x) FROM r";

    // Timeout on endless recursive CTE.
    let err_timeout = demo
        .call("sqlite.query", json!({ "id": 1, "req": 1, "sql": endless, "timeout": 80 }))
        .await
        .unwrap_err();
    assert_eq!(err_timeout, TIMEOUT_ERROR);
    // Connection remains usable after timeout.
    assert_eq!(demo.query(1, "SELECT 123", Value::Null).await.unwrap()["rows"], json!([[123]]));

    // Timeout also works in exec.
    let err_exec_timeout = demo
        .call("sqlite.exec", json!({ "id": 1, "req": 2, "sql": endless, "timeout": 80 }))
        .await
        .unwrap_err();
    assert_eq!(err_exec_timeout, TIMEOUT_ERROR);

    // Cancel running query via sqlite.cancel, plus cancel a queued query before it runs.
    let running = demo.ask("sqlite.query", json!({ "id": 1, "req": 10, "sql": endless, "timeout": 30_000 }));
    let queued_cancel = demo.ask("sqlite.query", json!({ "id": 1, "req": 11, "sql": "SELECT 11" }));
    let queued_keep = demo.ask("sqlite.query", json!({ "id": 1, "req": 12, "sql": "SELECT 12" }));
    tokio::time::sleep(Duration::from_millis(40)).await;
    // Cancel the queued one first, then the running one.
    demo.call("sqlite.cancel", json!({ "id": 1, "req": 11 })).await.unwrap();
    demo.call("sqlite.cancel", json!({ "id": 1, "req": 10 })).await.unwrap();

    let err_cancel = done(running).await.unwrap_err();
    assert_eq!(err_cancel, CANCELLED_ERROR);
    assert_ne!(err_timeout, err_cancel);
    assert_eq!(done(queued_cancel).await.unwrap_err(), CANCELLED_ERROR);
    assert_eq!(done(queued_keep).await.unwrap()["rows"], json!([[12]]));

    // Close while a query is running interrupts immediately and finishes closing.
    let running2 = demo.ask("sqlite.query", json!({ "id": 1, "req": 20, "sql": endless, "timeout": 30_000 }));
    tokio::time::sleep(Duration::from_millis(40)).await;
    let started = Instant::now();
    demo.close(1).await.unwrap();
    assert_eq!(done(running2).await.unwrap_err(), CLOSED_ERROR);
    assert!(started.elapsed() < Duration::from_secs(3));
    assert_eq!(demo.query(1, "SELECT 1", Value::Null).await.unwrap_err(), NOT_OPEN_ERROR);
}

#[tokio::test]
async fn hardening_blocks_attacks_and_allows_safe_pragmas_and_vacuum() {
    let mut demo = Demo::new("hardening", rw());
    demo.open(1, "h.db", true, true).await.unwrap();
    demo.exec(
        1,
        "CREATE TABLE items(id INTEGER PRIMARY KEY, name TEXT);
         CREATE INDEX idx_items_name ON items(name);
         INSERT INTO items(name) VALUES ('a'), ('b'), ('c');",
    )
    .await
    .unwrap();

    // Every refused ATTACH / DETACH / VACUUM INTO / load_extension / fts3_tokenizer / PRAGMA / vtab form.
    let refused: &[(&str, Value)] = &[
        ("ATTACH 'evil.db' AS evil", Value::Null),
        ("ATTACH '' AS empty_att", Value::Null),
        ("ATTACH ':memory:' AS mem_att", Value::Null),
        ("ATTACH 'file:evil.db?mode=rwc' AS uri_att", Value::Null),
        ("ATTACH ?1 AS param_att", json!(["evil.db"])),
        ("DETACH main", Value::Null),
        ("VACUUM INTO 'out.db'", Value::Null),
        ("VACUUM INTO ?1", json!(["out.db"])),
        ("VACUUM INTO ''", Value::Null),
        ("SELECT load_extension('evil')", Value::Null),
        ("SELECT fts3_tokenizer('simple')", Value::Null),
        ("PRAGMA database_list", Value::Null),
        ("SELECT * FROM pragma_database_list", Value::Null),
        ("SELECT count(*) FROM pragma_database_list", Value::Null),
        ("SELECT file FROM pragma_database_list WHERE 1=0", Value::Null),
        ("PRAGMA writable_schema = ON", Value::Null),
        ("PRAGMA writable_schema = 1", Value::Null),
        ("PRAGMA temp_store_directory = '/tmp'", Value::Null),
        ("PRAGMA data_store_directory = '/tmp'", Value::Null),
        ("PRAGMA mmap_size = 1048576", Value::Null),
        ("PRAGMA hard_heap_limit = 1048576", Value::Null),
        ("PRAGMA soft_heap_limit = 1048576", Value::Null),
        ("PRAGMA schema_version = 99", Value::Null),
        ("PRAGMA query_only = 0", Value::Null),
        ("PRAGMA query_only = 1", Value::Null),
        ("PRAGMA busy_timeout = 60001", Value::Null),
        ("PRAGMA busy_timeout = -1", Value::Null),
        ("PRAGMA threads = 4", Value::Null),
        ("PRAGMA trusted_schema = ON", Value::Null),
        ("CREATE VIRTUAL TABLE bad USING no_such_file_module", Value::Null),
    ];
    for (sql, params) in refused {
        let err = demo.query(1, sql, params.clone()).await.unwrap_err();
        assert!(!err.is_empty(), "expected error for: {sql}");
    }

    // Also refuse ATTACH / VACUUM INTO inside exec.
    assert!(demo.exec(1, "ATTACH 'evil2.db' AS e;").await.is_err());
    assert!(demo.exec(1, "VACUUM INTO 'out2.db';").await.is_err());
    assert!(!demo.tmp.path("evil.db").exists());
    assert!(!demo.tmp.path("out.db").exists());
    assert!(!demo.tmp.path("out2.db").exists());

    // Allowed harmless PRAGMAs and table-valued pragma functions work.
    for sql in [
        "PRAGMA table_info('items')",
        "PRAGMA table_xinfo('items')",
        "PRAGMA table_list",
        "PRAGMA index_list('items')",
        "PRAGMA index_info('idx_items_name')",
        "PRAGMA index_xinfo('idx_items_name')",
        "PRAGMA foreign_key_list('items')",
        "PRAGMA foreign_key_check",
        "PRAGMA collation_list",
        "PRAGMA function_list",
        "PRAGMA encoding",
        "PRAGMA page_count",
        "PRAGMA page_size",
        "PRAGMA freelist_count",
        "PRAGMA user_version",
        "PRAGMA user_version = 7",
        "PRAGMA application_id",
        "PRAGMA schema_version",
        "PRAGMA query_only",
        "PRAGMA integrity_check",
        "PRAGMA quick_check",
        "PRAGMA foreign_keys = ON",
        "PRAGMA journal_mode",
        "PRAGMA synchronous",
        "PRAGMA busy_timeout",
        "PRAGMA busy_timeout = 5000",
        "PRAGMA busy_timeout = 60000",
        "PRAGMA optimize",
        "PRAGMA auto_vacuum",
        "PRAGMA case_sensitive_like = OFF",
        "PRAGMA recursive_triggers = OFF",
        "PRAGMA defer_foreign_keys = OFF",
        "SELECT name FROM pragma_table_info('items')",
    ] {
        demo.query(1, sql, Value::Null).await.unwrap_or_else(|e| panic!("{sql} failed: {e}"));
    }

    // Plain VACUUM works via query and via exec, and ATTACH remains blocked afterwards.
    demo.query(1, "DELETE FROM items WHERE name = 'b'", Value::Null).await.unwrap();
    demo.query(1, "VACUUM", Value::Null).await.unwrap();
    demo.exec(1, "DELETE FROM items WHERE name = 'c'; VACUUM;").await.unwrap();
    assert_eq!(demo.query(1, "SELECT name FROM items", Value::Null).await.unwrap()["rows"], json!([["a"]]));
    assert!(demo.query(1, "ATTACH '' AS after_vac", Value::Null).await.is_err());

    // FTS5 virtual table (safe built-in) works.
    demo.exec(1, "CREATE VIRTUAL TABLE docs USING fts5(body); INSERT INTO docs VALUES ('hello world');").await.unwrap();
    assert_eq!(
        demo.query(1, "SELECT body FROM docs WHERE docs MATCH 'hello'", Value::Null).await.unwrap()["rows"],
        json!([["hello world"]])
    );

    demo.close(1).await.unwrap();
}

#[tokio::test]
async fn wal_database_opened_readonly() {
    let mut demo = Demo::new("wal", ro());
    let db_path = demo.tmp.make_db(
        "wal.db",
        "PRAGMA journal_mode = WAL;
         CREATE TABLE notes(id INTEGER PRIMARY KEY, text TEXT);
         INSERT INTO notes(text) VALUES ('committed');",
    );

    // Keep an active writer holding an uncheckpointed WAL frame, then read through read-only Sqlites.
    let writer = Connection::open(&db_path).unwrap();
    writer.execute("INSERT INTO notes(text) VALUES ('in-wal')", []).unwrap();

    demo.open(1, "wal.db", false, false).await.unwrap();
    let res = demo.query(1, "SELECT text FROM notes ORDER BY id", Value::Null).await.unwrap();
    assert_eq!(res["rows"], json!([["committed"], ["in-wal"]]));
    assert!(demo.query(1, "INSERT INTO notes(text) VALUES ('nope')", Value::Null).await.is_err());
    demo.close(1).await.unwrap();

    drop(writer);

    // Also works after the writer has cleanly closed.
    demo.open(2, "wal.db", false, false).await.unwrap();
    let res2 = demo.query(2, "SELECT count(*) FROM notes", Value::Null).await.unwrap();
    assert_eq!(res2["rows"], json!([[2]]));
    demo.close(2).await.unwrap();
}

#[tokio::test]
async fn open_database_limit_waiting_limit_and_nonblocking_drop() {
    let mut demo = Demo::new("db-limit", rw());
    demo.tmp.make_db("a.db", "CREATE TABLE t(x INT);");

    // Up to 8 open databases at once.
    for id in 1..=8 {
        demo.open(id, "a.db", false, false).await.unwrap();
    }
    // 9th fails.
    assert!(demo.open(9, "a.db", false, false).await.unwrap_err().contains("8"));
    // Reusing an old id fails even after closing one.
    demo.close(1).await.unwrap();
    assert!(demo.open(1, "a.db", false, false).await.unwrap_err().contains("already used"));
    // New id succeeds once a slot is free.
    demo.open(10, "a.db", false, false).await.unwrap();

    // At most 16 waiting requests per database (1 running + 16 waiting).
    let endless = "WITH RECURSIVE r(x) AS (VALUES(1) UNION ALL SELECT x + 1 FROM r) SELECT max(x) FROM r";
    let running = demo.ask("sqlite.query", json!({ "id": 10, "req": 1, "sql": endless, "timeout": 30_000 }));
    tokio::time::sleep(Duration::from_millis(30)).await;
    let mut waiting = Vec::new();
    for i in 2..=17 {
        waiting.push(demo.ask("sqlite.query", json!({ "id": 10, "req": i, "sql": "SELECT 1" })));
    }
    // The 17th waiting request is refused immediately.
    let overflow = demo.call("sqlite.query", json!({ "id": 10, "req": 99, "sql": "SELECT 1" })).await;
    assert!(overflow.unwrap_err().contains("Too many"));

    // Dropping Sqlites while a query is running does NOT block and interrupts/closes everything.
    let started = Instant::now();
    drop(demo);
    assert!(started.elapsed() < Duration::from_millis(500), "drop blocked for {:?}", started.elapsed());
    // Pending replies are answered with CLOSED_ERROR.
    assert_eq!(done(running).await.unwrap_err(), CLOSED_ERROR);
    for w in waiting {
        assert_eq!(done(w).await.unwrap_err(), CLOSED_ERROR);
    }
}

#[tokio::test]
async fn picked_files_need_no_permission_and_are_remembered() {
    let mut demo = Demo::new("picked", json!({}));
    let picked_db = demo.tmp.make_db("elsewhere.db", "CREATE TABLE p(v TEXT); INSERT INTO p VALUES ('ok');");
    let new_db = demo.tmp.path("new.db");
    assert!(demo.open(1, "elsewhere.db", false, false).await.unwrap_err().contains("files.read"));

    let (old, new) = (picked_db.clone(), new_db.clone());
    demo.sqlites.asker = Asker::fake(move |ask| match ask {
        Ask::OpenFile { create: true, write: true } => Chosen::Path(new.clone()),
        Ask::OpenFile { create: false, .. } => Chosen::Path(old.clone()),
        _ => Chosen::Deny,
    });
    let file = demo.call("sqlite.pick", json!({})).await.unwrap();
    assert_eq!((file["name"].as_str(), file.as_object().unwrap().len()), (Some("elsewhere.db"), 2));
    let id = file["id"].as_str().unwrap().to_owned();
    demo.call("sqlite.open", json!({ "id": 2, "file": id })).await.unwrap();
    assert_eq!(demo.query(2, "SELECT v FROM p", Value::Null).await.unwrap()["rows"], json!([["ok"]]));
    assert!(demo.query(2, "DELETE FROM p", Value::Null).await.is_err());

    // Only what the user agreed to, which stays with the same file.
    let refused = demo.call("sqlite.open", json!({ "id": 3, "file": id, "write": true })).await.unwrap_err();
    assert!(refused.contains("only allowed reading"), "{refused}");
    assert_eq!(demo.call("sqlite.pick", json!({ "write": true })).await.unwrap()["id"], json!(id));
    demo.call("sqlite.open", json!({ "id": 4, "file": id, "write": true })).await.unwrap();
    demo.query(4, "DELETE FROM p", Value::Null).await.unwrap();

    // A new one is there at once, and an empty file is a database.
    assert!(demo.call("sqlite.pick", json!({ "create": true })).await.is_err());
    let file = demo.call("sqlite.pick", json!({ "write": true, "create": true })).await.unwrap();
    demo.call("sqlite.open", json!({ "id": 5, "file": file["id"], "write": true })).await.unwrap();
    demo.exec(5, "CREATE TABLE a(b)").await.unwrap();
    demo.close(5).await.unwrap();

    // After a restart too, but not for another extension that took its place, and no made-up ids or paths.
    let again = Picked::databases(&demo.tmp.0, "demo", "s");
    assert_eq!(again.find(&id, true).unwrap().1, "elsewhere.db");
    assert!(Picked::databases(&demo.tmp.0, "demo", "other").find(&id, false).is_err());
    // An id from databases.json must not work as a certificate file.
    assert!(Picked::certificates(&demo.tmp.0, "demo", "s").find(&id, false).is_err());
    let path = picked_db.to_str().unwrap();
    for (n, wrong) in [json!({ "file": "x" }), json!({ "file": path }), json!({}), json!({ "file": id, "path": "a" })].into_iter().enumerate() {
        let mut params = wrong.clone();
        params["id"] = json!(20 + n);
        let error = demo.call("sqlite.open", params).await.unwrap_err();
        assert!(!error.contains(path), "{wrong}: {error}");
    }
    demo.close(4).await.unwrap();
    demo.close(2).await.unwrap();
    std::fs::remove_file(&picked_db).unwrap();
    let gone = demo.call("sqlite.open", json!({ "id": 30, "file": id })).await.unwrap_err();
    assert_eq!(gone, "File not found: elsewhere.db");
    demo.sqlites.asker = Asker::fake(|_| Chosen::Deny);
    assert_eq!(demo.call("sqlite.pick", json!({})).await.unwrap(), Value::Null);
}

#[tokio::test]
async fn names_of_any_language_and_huge_values() {
    let mut demo = Demo::new("names", rw());
    demo.open(1, "a.db", true, true).await.unwrap();
    for name in ["가나다라", "사용자_목록", "ab가나", "😀😀"] {
        demo.exec(1, &format!("CREATE TABLE \"{name}\"(\"값\" TEXT); INSERT INTO \"{name}\" VALUES ('하나');")).await.unwrap();
        let found = demo.query(1, &format!("SELECT \"값\" FROM \"{name}\""), Value::Null).await.unwrap();
        assert_eq!((&found["rows"], &found["columns"][0]["name"]), (&json!([["하나"]]), &json!("값")));
    }
    // More than all databases may take, in one row; the connection goes on afterwards.
    let columns = vec!["randomblob(60000000)"; 30].join(", ");
    assert!(demo.query(1, &format!("SELECT {columns}"), Value::Null).await.is_err());
    assert_eq!(demo.query(1, "SELECT 1", Value::Null).await.unwrap()["rows"], json!([[1]]));
}
