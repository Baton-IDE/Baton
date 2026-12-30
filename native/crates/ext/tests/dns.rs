//! `baton.dns` of the real helper process: wire contract, lane queuing, aborting, and primordial safety.

mod common;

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

#[test]
fn dns_sends_what_the_contract_says_and_validates_arguments() {
    let mut host = start(
        r##"
        const { dns } = baton;
        const srv = await dns.resolveSrv("_mongodb._tcp.cluster0.abcde.mongodb.net");
        const txt = await dns.resolveTxt("cluster0.abcde.mongodb.net", { timeout: 2500.9, signal: null });
        const bad = [];
        for (const args of [
            [undefined], [null], [""], [123],
            ["example.com", "fast"], ["example.com", 5],
            ["example.com", { timeout: -1 }], ["example.com", { timeout: "1" }], ["example.com", { timeout: Infinity }],
            ["example.com", { signal: {} }],
        ]) {
            const ended = await why(dns.resolveSrv(...args));
            if (!ended.startsWith("TypeError: ")) bad.push([args, ended]);
        }
        const shape = [Object.isFrozen(dns), Object.keys(dns)];
        return [srv, txt, bad, shape];
        "##,
    );

    let (req1, mut params1) = expect(&host, "dns.resolve");
    let id1 = params1.as_object_mut().unwrap().remove("id").unwrap().as_u64().unwrap();
    assert_eq!(params1, json!({ "name": "_mongodb._tcp.cluster0.abcde.mongodb.net", "type": "SRV", "timeout": null }));
    host.answer(req1, Ok(json!([{ "name": "shard0.abcde.mongodb.net", "port": 27017, "priority": 0, "weight": 0 }])));

    let (req2, mut params2) = expect(&host, "dns.resolve");
    let id2 = params2.as_object_mut().unwrap().remove("id").unwrap().as_u64().unwrap();
    assert!(id2 > id1);
    assert_eq!(params2, json!({ "name": "cluster0.abcde.mongodb.net", "type": "TXT", "timeout": 2500 }));
    host.answer(req2, Ok(json!([["authSource=admin", "&replicaSet=rs0"]])));

    assert_eq!(
        host.result(),
        json!([
            [{ "name": "shard0.abcde.mongodb.net", "port": 27017, "priority": 0, "weight": 0 }],
            [["authSource=admin", "&replicaSet=rs0"]],
            [],
            [true, ["resolveSrv", "resolveTxt"]],
        ])
    );
}

#[test]
fn lane_runs_four_queues_up_to_64_and_aborts_cleanly() {
    let mut host = start(
        r##"
        const active = new AbortController();
        const queued = new AbortController();
        const pre = await why(baton.dns.resolveTxt("a.test", { signal: AbortSignal.abort("pre") }));

        const all = [];
        all.push(baton.dns.resolveTxt("run-0.test", { signal: active.signal }).then(() => "ok", (e) => e?.name ?? e));
        for (let i = 1; i < 4; i++) all.push(baton.dns.resolveTxt(`run-${i}.test`));
        all.push(baton.dns.resolveTxt("queued-0.test", { signal: queued.signal }).then(() => "ok", (e) => e?.name ?? e));
        for (let i = 1; i < 64; i++) all.push(baton.dns.resolveTxt(`queued-${i}.test`));

        // 4 running + 64 waiting: the 69th rejects at once.
        const overflow = await why(baton.dns.resolveTxt("overflow.test"));

        // Canceling a queued lookup frees a queue slot without sending dns.abort.
        queued.abort();
        all.push(baton.dns.resolveTxt("queued-64.test"));

        // Canceling a running lookup sends dns.abort.
        active.abort();

        const results = await Promise.all(all);
        return [pre, overflow, results[0], results[4], results.length];
        "##,
    );

    let mut inflight = Vec::new();
    for i in 0..4 {
        let (req, params) = expect(&host, "dns.resolve");
        assert_eq!(params["name"], format!("run-{i}.test"));
        inflight.push((req, params["id"].as_u64().unwrap()));
    }
    // Only the active abort sends dns.abort; the queued one was canceled locally.
    let (abort_req, abort_params) = expect(&host, "dns.abort");
    assert_eq!(abort_params, json!({ "id": inflight[0].1 }));
    host.answer(abort_req, Ok(Value::Null));

    // Answer the 4 initial lookups (including the aborted one) and then the 64 remaining queued ones.
    host.answer(inflight[0].0, Err("The request was canceled."));
    for (req, _) in inflight.into_iter().skip(1) {
        host.answer(req, Ok(json!([])));
    }
    let mut seen_names = Vec::new();
    for _ in 0..64 {
        let (req, params) = expect(&host, "dns.resolve");
        seen_names.push(params["name"].as_str().unwrap().to_owned());
        host.answer(req, Ok(json!([])));
    }
    assert!(!seen_names.iter().any(|n| n == "queued-0.test"));
    assert_eq!(seen_names.first().map(String::as_str), Some("queued-1.test"));
    assert_eq!(seen_names.last().map(String::as_str), Some("queued-64.test"));

    assert_eq!(
        host.result(),
        json!([
            "undefined: undefined",
            "Error: Too many DNS lookups are waiting. Try again after an earlier one finishes.",
            "AbortError",
            "AbortError",
            69,
        ])
    );
}

#[test]
fn sequential_dns_lookups_do_not_trip_flood_and_survive_tampered_builtins() {
    let mut host = start(
        r##"
        for (let i = 0; i < 1100; i++) await baton.dns.resolveTxt("example.com");

        const boom = () => { throw new Error("changed"); };
        Object.prototype.toJSON = boom;
        const { resolveSrv } = baton.dns;
        const { getOwnPropertyDescriptor } = Object;
        const all = [];
        for (const type of [Array, String, Map, WeakMap]) {
            for (const key of Reflect.ownKeys(type.prototype)) all.push([type.prototype, key]);
        }
        for (const holder of [JSON, Reflect, Math, Object, Promise, Number]) {
            for (const key of Reflect.ownKeys(holder)) all.push([holder, key]);
        }
        for (let i = 0; i < all.length; i++) {
            const desc = getOwnPropertyDescriptor(all[i][0], all[i][1]);
            if (desc && desc.writable && !desc.get && all[i][1] !== "length") all[i][0][all[i][1]] = boom;
        }
        const got = await resolveSrv("_mongodb._tcp.example.com", { timeout: 1000 });
        return got[0].name;
        "##,
    );

    for _ in 0..1100 {
        let (req, _) = expect(&host, "dns.resolve");
        host.answer(req, Ok(json!([])));
    }
    let (req, params) = expect(&host, "dns.resolve");
    assert_eq!(params["name"], "_mongodb._tcp.example.com");
    assert_eq!(params["type"], "SRV");
    assert_eq!(params["timeout"], 1000);
    host.answer(req, Ok(json!([{ "name": "db.example.com", "port": 27017, "priority": 0, "weight": 0 }])));
    assert_eq!(host.result(), json!("db.example.com"));
}
