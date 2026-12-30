//! `baton.sqlite` of the real helper process: wire encoding/decoding, AbortSignal, limits and tampering resilience.

mod common;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use common::Host;
use serde_json::{Value, json};

const HELPERS: &str = r##"
const why = (promise) => promise.then(() => "done", (e) => `${e.name}: ${e.message}`);
"##;

fn start(body: &str) -> Host {
    Host::start(&format!("{HELPERS}{body}"))
}

fn expect(host: &Host, method: &str) -> (u64, Value) {
    let (id, asked, params) = host.request();
    assert_eq!(asked, method, "{params}");
    (id, params)
}

fn accept(host: &mut Host, method: &str) -> Value {
    let (id, params) = expect(host, method);
    host.answer(id, Ok(Value::Null));
    params
}

#[test]
fn sqlite_wire_contract_and_types() {
    let mut host = start(
        r##"
        const db = await baton.sqlite.open({ path: "data/app.db", write: true, create: true });
        const q1 = await db.query(
            "SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11",
            [
                null,
                true,
                false,
                42,
                1.5,
                Infinity,
                -Infinity,
                9223372036854775807n,
                -9223372036854775808n,
                "가\ud800",
                new Uint8Array([9, 1, 2, 9]).subarray(1, 3),
            ],
            { limit: 50.9, timeout: 1500.7 }
        );
        const q2 = await db.query(
            "SELECT :a, $b",
            { a: new ArrayBuffer(2), b: new DataView(new Uint8Array([5, 6, 7]).buffer, 1, 2) }
        );
        await db.exec("CREATE TABLE t(x INT);", { timeout: 2500 });
        const closedBefore = db.closed;
        const p1 = db.close();
        const p2 = db.close();
        const closedDuring = db.closed;
        await Promise.all([p1, p2]);
        const afterClose = await why(db.query("SELECT 1"));
        const shape = [
            Object.isFrozen(baton.sqlite),
            Object.keys(baton.sqlite),
            Object.isFrozen(db),
            Object.keys(db),
        ];
        const row = q1.rows[0];
        return {
            cols: q1.columns,
            more: q1.more,
            changes: q1.changes,
            rowidBig: typeof q1.lastInsertRowid === "bigint" && q1.lastInsertRowid === 9007199254740993n,
            decoded: [
                row[0],
                row[1],
                row[2] === Infinity,
                row[3] === -Infinity,
                typeof row[4] === "bigint" && row[4] === 9223372036854775807n,
                row[5] instanceof Uint8Array && row[5].length === 2 && row[5][0] === 1 && row[5][1] === 2,
            ],
            q2Rowid: q2.lastInsertRowid,
            closed: [closedBefore, closedDuring, db.closed, afterClose],
            shape,
        };
        "##,
    );

    let open = accept(&mut host, "sqlite.open");
    let db_id = open["id"].as_u64().unwrap();
    assert_eq!(open["path"], "data/app.db");
    assert_eq!(open["write"], true);
    assert_eq!(open["create"], true);

    let (req1, p1) = expect(&host, "sqlite.query");
    assert_eq!(p1["id"], db_id);
    assert_eq!(p1["limit"], 50);
    assert_eq!(p1["timeout"], 1500);
    assert_eq!(
        p1["params"],
        json!([
            null,
            1,
            0,
            42,
            1.5,
            { "f": "inf" },
            { "f": "-inf" },
            { "i": "9223372036854775807" },
            { "i": "-9223372036854775808" },
            "가\u{FFFD}",
            { "b": STANDARD.encode([1, 2]) },
        ])
    );
    host.answer(
        req1,
        Ok(json!({
            "columns": [{ "name": "a", "type": "INTEGER" }, { "name": "b", "type": null }],
            "rows": [[null, 42, { "f": "inf" }, { "f": "-inf" }, { "i": "9223372036854775807" }, { "b": STANDARD.encode([1, 2]) }]],
            "more": true,
            "changes": 3,
            "lastInsertRowid": { "i": "9007199254740993" },
        })),
    );

    let (req2, p2) = expect(&host, "sqlite.query");
    assert_eq!(p2["id"], db_id);
    assert_eq!(
        p2["params"],
        json!({ "a": { "b": STANDARD.encode([0, 0]) }, "b": { "b": STANDARD.encode([6, 7]) } })
    );
    host.answer(
        req2,
        Ok(json!({ "columns": [], "rows": [], "more": false, "changes": 0, "lastInsertRowid": 7 })),
    );

    let exec_p = accept(&mut host, "sqlite.exec");
    assert_eq!(exec_p["id"], db_id);
    assert_eq!(exec_p["sql"], "CREATE TABLE t(x INT);");
    assert_eq!(exec_p["timeout"], 2500);

    let close_p = accept(&mut host, "sqlite.close");
    assert_eq!(close_p, json!({ "id": db_id }));

    let out = host.result();
    assert_eq!(out["cols"], json!([{ "name": "a", "type": "INTEGER" }, { "name": "b", "type": null }]));
    assert_eq!(out["more"], true);
    assert_eq!(out["changes"], 3);
    assert_eq!(out["rowidBig"], true);
    assert_eq!(out["decoded"], json!([null, 42, true, true, true, true]));
    assert_eq!(out["q2Rowid"], 7);
    assert_eq!(out["closed"], json!([false, true, true, "Error: The database is closed."]));
    assert_eq!(out["shape"], json!([true, ["open", "pick"], true, ["query", "exec", "close", "closed"]]));
}

#[test]
fn sqlite_validation_abort_limits_and_prototype_tampering() {
    let mut host = start(
        r##"
        const bad = [];
        for (const call of [
            () => baton.sqlite.open(),
            () => baton.sqlite.open({ path: "" }),
            () => baton.sqlite.open({ path: "a.db", write: 1 }),
            () => baton.sqlite.open({ path: "a.db", create: true }),
        ]) {
            bad.push((await why(call())).split(":")[0]);
        }

        // Open 8 databases, 9th fails locally, closing one frees a slot.
        const dbs = [];
        for (let i = 0; i < 8; i++) dbs.push(await baton.sqlite.open({ path: "a.db" }));
        const ninth = await why(baton.sqlite.open({ path: "a.db" }));
        await dbs.pop().close();
        const db = await baton.sqlite.open({ path: "a.db" });

        // Parameter & option validation.
        const badOp = [];
        for (const call of [
            () => db.query(123),
            () => db.query("SELECT ?1", [9223372036854775808n]),
            () => db.query("SELECT ?1", [-9223372036854775809n]),
            () => db.query("SELECT ?1", [{}]),
            () => db.query("SELECT 1", "not-params"),
            () => db.query("SELECT 1", null, { timeout: -1 }),
            () => db.query("SELECT 1", null, { signal: {} }),
            () => db.exec(123),
        ]) {
            badOp.push((await why(call())).split(":")[0]);
        }

        // Pre-aborted signal rejects without sending.
        const pre = await why(db.query("SELECT 1", null, { signal: AbortSignal.abort(new Error("stop")) }));

        // Abort while running sends sqlite.cancel.
        const ac = new AbortController();
        const running = db.query("SELECT 1", null, { signal: ac.signal });
        ac.abort();
        const aborted = await why(running);

        // Tampering with built-in prototypes must not break baton.sqlite.
        Object.prototype.toJSON = () => "HIJACKED";
        Array.prototype.push = () => 999;
        const afterTamper = await db.query("SELECT ?1", [1n]);
        delete Object.prototype.toJSON;

        for (const d of dbs) await d.close();
        await db.close();
        return { bad, ninth, badOp, pre, aborted, row: afterTamper.rows };
        "##,
    );

    for _ in 0..8 {
        accept(&mut host, "sqlite.open");
    }
    accept(&mut host, "sqlite.close");
    let open = accept(&mut host, "sqlite.open");
    let db_id = open["id"].as_u64().unwrap();

    // Aborted running query -> query then cancel.
    let (q_id, q_params) = expect(&host, "sqlite.query");
    let cancel_params = accept(&mut host, "sqlite.cancel");
    assert_eq!(cancel_params, json!({ "id": db_id, "req": q_params["req"] }));
    host.answer(q_id, Err("The query was canceled."));

    // Query after prototype tampering sends real params, not "HIJACKED".
    let (t_id, t_params) = expect(&host, "sqlite.query");
    assert_eq!(t_params["params"], json!([{ "i": "1" }]));
    host.answer(t_id, Ok(json!({ "columns": [], "rows": [[1]], "more": false, "changes": 0, "lastInsertRowid": 0 })));

    for _ in 0..8 {
        accept(&mut host, "sqlite.close");
    }

    let out = host.result();
    assert_eq!(out["bad"], json!(["TypeError", "TypeError", "TypeError", "TypeError"]));
    assert!(out["ninth"].as_str().unwrap().contains("8"));
    assert_eq!(
        out["badOp"],
        json!(["TypeError", "RangeError", "RangeError", "TypeError", "TypeError", "TypeError", "TypeError", "TypeError"])
    );
    assert_eq!(out["pre"], "Error: stop");
    assert_eq!(out["aborted"], "AbortError: This operation was aborted");
    assert_eq!(out["row"], json!([[1]]));
}
