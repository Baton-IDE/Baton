//! `baton.socket` of the real helper process: what is asked of Baton, and what a script gets.

mod common;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use baton_ext::host::FLOOD_ERROR;
use baton_ext::protocol::ToApp;
use common::Host;
use serde_json::{Value, json};

/// `why(promise)` is how it ended; `open()` connects to a server that the test answers for.
const HELPERS: &str = r##"
const why = (promise) => promise.then(() => "done", (e) => `${e.name}: ${e.message}`);
const open = (options) => baton.socket.connect({ host: "a.test", port: 1, ...options });
"##;

const CLOSED: &str = "Error: The socket is closed.";

fn start(body: &str) -> Host {
    Host::start(&format!("{HELPERS}{body}"))
}

/// The next request, which must be this one: the number to answer it with and its params.
fn expect(host: &Host, method: &str) -> (u64, Value) {
    let (id, asked, params) = host.request();
    assert_eq!(asked, method, "{params}");
    (id, params)
}

/// Answers the next request with `null`; gives its params.
fn accept(host: &mut Host, method: &str) -> Value {
    let (id, params) = expect(host, method);
    host.answer(id, Ok(Value::Null));
    params
}

/// A `toast` of the script, to make sure what it did before is over.
fn told(host: &mut Host, text: &str) {
    assert_eq!(accept(host, "ui.toast")["text"], text);
}

fn chunk(bytes: &[u8]) -> Value {
    json!({ "base64": STANDARD.encode(bytes) })
}

fn bytes(params: &Value) -> Vec<u8> {
    STANDARD.decode(params["base64"].as_str().unwrap()).unwrap()
}

#[test]
fn a_socket_sends_what_the_contract_says() {
    let mut host = start(
        r##"
        const { socket } = baton;
        const plain = await socket.connect({ host: "localhost", port: 5432 });
        await socket.connect({ host: "a.test", port: 65535, tls: false, timeout: 1500.7, signal: null });
        await socket.connect({ host: "a.test", port: 1, tls: true, timeout: 0 });
        await socket.connect({ host: "a.test", port: 2, tls: {} });
        const alpn = ["tds/8.0"];
        const connectTls = socket.connect({
            host: "10.0.0.1",
            port: 3,
            tls: { servername: "db.test", verify: false, ca: "PEM", cert: { file: "cid" }, key: { file: "kid" }, alpn },
        });
        // Mutating the array afterwards must not change what was sent.
        alpn.push("mutated");
        await connectTls;
        const picked = await socket.pickPem();
        await plain.write("가\ud800");
        await plain.write(new Uint8Array([9, 0, 255, 9]).subarray(1, 3));
        await plain.write(new Uint16Array([1]).buffer);
        await plain.write(new DataView(new Uint8Array([7, 8, 9]).buffer, 1));
        const first = await plain.read();
        await plain.startTls();
        await plain.startTls({ servername: "b.test", verify: true, ca: { file: "caid" }, cert: "C", key: "K", alpn: ["h2"], wrap: "tds" });
        await plain.end();
        const last = [await plain.read(), await plain.read()];
        const closed = [plain.closed, plain.close(), plain.close(), plain.closed];
        const shape = [Object.isFrozen(socket), Object.keys(socket), Object.isFrozen(plain), Object.keys(plain), typeof globalThis.Socket];
        return [[first instanceof Uint8Array, [...first]], last, closed, shape, picked];
        "##,
    );
    let tls = |servername: Value, verify: bool, ca: Value, cert: Value, key: Value, alpn: Value| {
        json!({ "servername": servername, "verify": verify, "ca": ca, "cert": cert, "key": key, "alpn": alpn })
    };
    let mut numbers = Vec::new();
    for (name, port, secure, timeout) in [
        ("localhost", 5432, Value::Null, Value::Null),
        ("a.test", 65535, Value::Null, json!(1500)),
        ("a.test", 1, tls(Value::Null, true, Value::Null, Value::Null, Value::Null, Value::Null), json!(0)),
        ("a.test", 2, tls(Value::Null, true, Value::Null, Value::Null, Value::Null, Value::Null), Value::Null),
        (
            "10.0.0.1",
            3,
            tls(json!("db.test"), false, json!("PEM"), json!({ "file": "cid" }), json!({ "file": "kid" }), json!(["tds/8.0"])),
            Value::Null,
        ),
    ] {
        let mut params = accept(&mut host, "socket.connect");
        numbers.push(params.as_object_mut().unwrap().remove("id").unwrap().as_u64().unwrap());
        assert_eq!(params, json!({ "host": name, "port": port, "tls": secure, "timeout": timeout }));
    }
    assert!(numbers.windows(2).all(|pair| pair[0] < pair[1]), "{numbers:?}");
    let (pick_req, pick_params) = expect(&host, "socket.pickPem");
    assert_eq!(pick_params, json!({}));
    host.answer(pick_req, Ok(json!({ "id": "p1", "name": "client.pem" })));
    let id = numbers[0];
    for sent in ["가\u{FFFD}".as_bytes(), &[0, 255], &[1, 0], &[8, 9]] {
        assert_eq!(accept(&mut host, "socket.write"), json!({ "id": id, "base64": STANDARD.encode(sent) }));
    }
    let (request, params) = expect(&host, "socket.read");
    assert_eq!(params, json!({ "id": id }));
    host.answer(request, Ok(chunk(&[1, 2, 255])));
    assert_eq!(
        accept(&mut host, "socket.startTls"),
        json!({ "id": id, "servername": null, "verify": true, "ca": null, "cert": null, "key": null, "alpn": null, "wrap": null })
    );
    assert_eq!(
        accept(&mut host, "socket.startTls"),
        json!({ "id": id, "servername": "b.test", "verify": true, "ca": { "file": "caid" }, "cert": "C", "key": "K", "alpn": ["h2"], "wrap": "tds" })
    );
    assert_eq!(accept(&mut host, "socket.end"), json!({ "id": id }));
    // Only the first `read` after the end is asked.
    assert_eq!(accept(&mut host, "socket.read"), json!({ "id": id }));
    assert_eq!(accept(&mut host, "socket.close"), json!({ "id": id }));
    let expected = json!([
        [true, [1, 2, 255]],
        [null, null],
        [false, null, null, true],
        [true, ["connect", "pickPem"], true, ["read", "write", "startTls", "end", "close", "closed"], "undefined"],
        { "id": "p1", "name": "client.pem" },
    ]);
    assert_eq!(host.result(), expected);
}

#[test]
fn wrong_arguments_reject_and_send_nothing() {
    let mut host = start(
        r##"
        const { connect } = baton.socket;
        const cases = [
            undefined, null, "a.test:1", {}, { host: "a" }, { port: 1 }, { host: "", port: 1 }, { host: 1, port: 1 },
            { host: "a", port: 0 }, { host: "a", port: 65536 }, { host: "a", port: 1.5 }, { host: "a", port: "1" }, { host: "a", port: NaN },
            { host: "a", port: 1, tls: 1 }, { host: "a", port: 1, tls: "yes" }, { host: "a", port: 1, tls: { verify: 0 } },
            { host: "a", port: 1, tls: { verify: null } }, { host: "a", port: 1, tls: { servername: 1 } }, { host: "a", port: 1, tls: { ca: new Uint8Array(1) } },
            { host: "a", port: 1, tls: { ca: {} } }, { host: "a", port: 1, tls: { ca: { file: "" } } },
            { host: "a", port: 1, tls: { cert: "C" } }, { host: "a", port: 1, tls: { key: "K" } },
            { host: "a", port: 1, tls: { alpn: "tds/8.0" } }, { host: "a", port: 1, tls: { alpn: [""] } },
            { host: "a", port: 1, tls: { alpn: ["가"] } }, { host: "a", port: 1, tls: { alpn: ["a".repeat(256)] } },
            { host: "a", port: 1, tls: { alpn: ["1","2","3","4","5","6","7","8","9"] } },
            { host: "a", port: 1, tls: { wrap: "tds" } },
            { host: "a", port: 1, timeout: "1" }, { host: "a", port: 1, timeout: -1 }, { host: "a", port: 1, timeout: Infinity },
            { host: "a", port: 1, signal: {} },
        ];
        const wrong = [];
        for (const options of cases) {
            const ended = await why(connect(options));
            if (!ended.startsWith("TypeError: ")) wrong.push([options, ended]);
        }
        const socket = await open();
        for (const data of [undefined, null, 1, {}, [1]]) wrong.push((await why(socket.write(data))).split(":")[0]);
        for (const options of [1, { verify: "no" }, { ca: 1 }, { cert: "C" }, { wrap: "other" }]) wrong.push((await why(socket.startTls(options))).split(":")[0]);
        return wrong;
        "##,
    );
    accept(&mut host, "socket.connect");
    assert_eq!(host.result(), json!(vec!["TypeError"; 10]));
}

const MB: usize = 1024 * 1024;

#[test]
fn writes_go_one_after_another_in_pieces() {
    let mut host = start(
        r##"
        const socket = await open();
        const data = new Uint8Array(2 * 1024 * 1024 + 3);
        // Doubled by the engine: a loop over every byte can go past the turn limit on a slow computer.
        for (let i = 0; i < 251; i++) data[i] = i;
        for (let n = 251; n < data.length; n *= 2) data.copyWithin(n, 0, n);
        const done = [];
        const all = [
            socket.write(data).then(() => done.push("big")),
            socket.write("").then(() => done.push("empty")),
            socket.write("next").then(() => done.push("next")),
            socket.end().then(() => done.push("end")),
            socket.end().then(() => done.push("again")),
        ];
        // What was given is copied at once.
        data.fill(0);
        const late = await why(socket.write("late"));
        await Promise.all(all);
        return [late, done];
        "##,
    );
    accept(&mut host, "socket.connect");
    let data: Vec<u8> = (0..2 * MB + 3).map(|i| (i % 251) as u8).collect();
    for piece in data.chunks(MB) {
        assert_eq!(bytes(&accept(&mut host, "socket.write")), piece);
    }
    assert_eq!(bytes(&accept(&mut host, "socket.write")), b"next");
    accept(&mut host, "socket.end");
    let expected = json!(["Error: Sending has ended on this socket.", ["big", "empty", "next", "end", "again"]]);
    assert_eq!(host.result(), expected);
}

#[test]
fn after_a_failed_write_nothing_more_is_sent() {
    let mut host = start(
        r##"
        const socket = await open();
        const all = [socket.write(new Uint8Array(3 * 1024 * 1024)), socket.write("b"), socket.end()].map(why);
        const ended = await Promise.all(all);
        const later = await Promise.all([socket.write("c"), socket.end(), socket.startTls()].map(why));
        socket.close();
        return [ended, later];
        "##,
    );
    accept(&mut host, "socket.connect");
    accept(&mut host, "socket.write");
    let (id, _) = expect(&host, "socket.write");
    host.answer(id, Err("연결이 끊겼어요."));
    accept(&mut host, "socket.close");
    assert_eq!(host.result(), json!(vec![vec!["Error: 연결이 끊겼어요."; 3]; 2]));
}

#[test]
fn one_read_at_a_time_and_no_tls_in_the_middle() {
    let mut host = start(
        r##"
        const socket = await open();
        const first = socket.read();
        const seen = [await why(socket.read()), await why(socket.startTls())];
        await baton.ui.toast("read");
        const got = [...await first];

        const writing = socket.write("a");
        seen.push(await why(socket.startTls()));
        await writing;

        const upgrading = socket.startTls();
        for (const call of [socket.read(), socket.write("b"), socket.end(), socket.startTls()]) seen.push(await why(call));
        seen.push(await why(upgrading));
        // Each can be asked again after a failure.
        seen.push(await why(socket.read()));
        seen.push(await why(socket.read()));
        return [seen, got];
        "##,
    );
    accept(&mut host, "socket.connect");
    let (read, _) = expect(&host, "socket.read");
    told(&mut host, "read");
    host.answer(read, Ok(chunk(&[5])));
    accept(&mut host, "socket.write");
    let (id, _) = expect(&host, "socket.startTls");
    host.answer(id, Err("인증서를 믿을 수 없어요."));
    let (id, _) = expect(&host, "socket.read");
    host.answer(id, Err("끊겼어요."));
    let (id, _) = expect(&host, "socket.read");
    host.answer(id, Ok(Value::Null));
    let busy = "Error: TLS can't be started while reading or sending.";
    let upgrading = "Error: TLS is starting.";
    let seen = [
        "Error: This socket is already being read.",
        busy,
        busy,
        upgrading,
        upgrading,
        upgrading,
        upgrading,
        "Error: 인증서를 믿을 수 없어요.",
        "Error: 끊겼어요.",
        "done",
    ];
    assert_eq!(host.result(), json!([seen, [5]]));
}

#[test]
fn closing_rejects_all_that_waits_at_once() {
    let mut host = start(
        r##"
        const a = await open(), b = await open();
        const waiting = [a.read(), a.write(new Uint8Array(2 * 1024 * 1024)), a.write("b"), a.end(), b.startTls()].map(why);
        a.close();
        b.close();
        a.close();
        const ended = await Promise.all(waiting);
        const later = await Promise.all([a.read(), a.write("c"), a.end(), a.startTls(), b.read()].map(why));
        await baton.ui.toast("over");
        return [ended, later, a.closed];
        "##,
    );
    accept(&mut host, "socket.connect");
    accept(&mut host, "socket.connect");
    let (read, _) = expect(&host, "socket.read");
    let (write, _) = expect(&host, "socket.write");
    let (tls, _) = expect(&host, "socket.startTls");
    accept(&mut host, "socket.close");
    accept(&mut host, "socket.close");
    // Over before any answer; the answers that come late change nothing and send nothing more.
    let (toast, params) = expect(&host, "ui.toast");
    assert_eq!(params["text"], "over");
    host.answer(read, Ok(chunk(&[1])));
    host.answer(write, Ok(Value::Null));
    host.answer(tls, Err("닫혔어요."));
    host.answer(toast, Ok(Value::Null));
    assert_eq!(host.result(), json!([vec![CLOSED; 5], vec![CLOSED; 5], true]));
}

#[test]
fn aborting_a_connection_rejects_at_once() {
    let mut host = start(
        r##"
        const seen = [];
        const get = (signal) => open({ signal }).then(() => "connected", (e) => e?.name ?? e);
        seen.push(await get(AbortSignal.abort()), await get(AbortSignal.abort("why")));

        const controller = new AbortController();
        const pending = get(controller.signal);
        controller.abort();
        seen.push(await pending);
        await baton.ui.toast("aborted");

        seen.push(await get(AbortSignal.timeout(10)));

        const late = new AbortController();
        const socket = await open({ signal: late.signal });
        late.abort();
        const data = await socket.read();
        return [seen, data, socket.closed];
        "##,
    );
    let (connect, params) = expect(&host, "socket.connect");
    assert_eq!(accept(&mut host, "socket.close"), json!({ "id": params["id"] }));
    // The script goes on before the connection is answered.
    told(&mut host, "aborted");
    host.answer(connect, Ok(Value::Null));

    let (connect, params) = expect(&host, "socket.connect");
    assert_eq!(accept(&mut host, "socket.close"), json!({ "id": params["id"] }));
    host.answer(connect, Err("취소했어요."));

    accept(&mut host, "socket.connect");
    let (read, _) = expect(&host, "socket.read");
    host.answer(read, Ok(Value::Null));
    assert_eq!(host.result(), json!([["AbortError", "why", "AbortError", "TimeoutError"], null, false]));
}

#[test]
fn leaving_the_loop_early_closes_the_socket() {
    let mut host = start(
        r##"
        const read = async (socket, leave) => {
            const got = [];
            for await (const chunk of socket) {
                got.push(chunk[0]);
                if (leave === "break") break;
                if (leave === "throw") throw new Error("enough");
            }
            return got;
        };
        const seen = [];
        for (const leave of ["never", "break", "throw", "error"]) {
            const socket = await open();
            seen.push(await read(socket, leave).catch((e) => e.message), socket.closed);
            await baton.ui.toast(leave);
        }
        return seen;
        "##,
    );
    for leave in ["never", "break", "throw", "error"] {
        accept(&mut host, "socket.connect");
        let (id, _) = expect(&host, "socket.read");
        host.answer(id, Ok(chunk(&[1])));
        if leave == "never" || leave == "error" {
            let (id, _) = expect(&host, "socket.read");
            host.answer(id, if leave == "never" { Ok(Value::Null) } else { Err("끊겼어요.") });
        }
        if leave != "never" {
            accept(&mut host, "socket.close");
        }
        told(&mut host, leave);
    }
    assert_eq!(host.result(), json!([[1], false, [1], true, "enough", true, "끊겼어요.", true]));
}

#[test]
fn sixteen_sockets_at_a_time() {
    let mut host = start(
        r##"
        const controller = new AbortController();
        const first = Array.from({ length: 14 }, () => open());
        const failing = why(open());
        const aborted = why(open({ signal: controller.signal }));
        const full = await why(open());
        const sockets = await Promise.all(first);

        // A failed, an aborted and a closed one each make room for one.
        const failed = await failing;
        controller.abort();
        await aborted;
        sockets[0].close();
        sockets[0].close();
        await Promise.all([open(), open(), open()]);
        return [full, failed, await why(open())];
        "##,
    );
    for _ in 0..14 {
        accept(&mut host, "socket.connect");
    }
    let (failing, _) = expect(&host, "socket.connect");
    expect(&host, "socket.connect");
    host.answer(failing, Err("연결할 수 없어요."));
    accept(&mut host, "socket.close");
    accept(&mut host, "socket.close");
    for _ in 0..3 {
        accept(&mut host, "socket.connect");
    }
    let full = "Error: Up to 16 sockets can be open at a time.";
    assert_eq!(host.result(), json!([full, "Error: 연결할 수 없어요.", full]));
}

#[test]
fn reads_and_writes_are_no_flood_but_opening_is() {
    let mut host = start(
        r##"
        const socket = await open();
        for (let i = 0; i < 1500; i++) {
            await socket.write("a");
            await socket.read();
        }
        socket.close();
        for (;;) (await open()).close();
        "##,
    );
    accept(&mut host, "socket.connect");
    for _ in 0..1500 {
        accept(&mut host, "socket.write");
        let (id, _) = expect(&host, "socket.read");
        host.answer(id, Ok(chunk(b"a")));
    }
    accept(&mut host, "socket.close");
    for sent in 0.. {
        assert!(sent <= 1100, "not stopped");
        match host.next() {
            ToApp::Request { id, method, .. } => {
                assert!(method == "socket.connect" || method == "socket.close", "{method}");
                host.answer(id, Ok(Value::Null));
            }
            ToApp::Stopped { error, .. } => {
                assert_eq!(error, FLOOD_ERROR);
                break;
            }
            other => panic!("unexpected: {other:?}"),
        }
    }
}

#[test]
fn twenty_megabytes_are_read_within_the_limits() {
    // With the ballast there is less room than what is read, so keeping it would go past 64 MB.
    let mut host = start(
        r##"
        const ballast = new Uint8Array(48 * 1024 * 1024);
        const socket = await open();
        let total = 0, sum = 0;
        for await (const chunk of socket) {
            total += chunk.length;
            sum += chunk[0] + chunk[chunk.length - 1];
        }
        return [total, sum, ballast.length];
        "##,
    );
    accept(&mut host, "socket.connect");
    let data = chunk(&vec![3; 64 * 1024]);
    for _ in 0..320 {
        let (id, _) = expect(&host, "socket.read");
        host.answer(id, Ok(data.clone()));
    }
    let (id, _) = expect(&host, "socket.read");
    host.answer(id, Ok(Value::Null));
    assert_eq!(host.result(), json!([20 * MB, 320 * 6, 48 * MB]));
}

#[test]
fn changed_built_ins_break_no_socket() {
    let mut host = start(
        r##"
        const boom = () => { throw new Error("changed"); };
        const TypedArray = Object.getPrototypeOf(Uint8Array);
        const all = [];
        for (const type of [Array, String, Map, WeakMap, Uint8Array, TypedArray, ArrayBuffer, DataView])
            for (const key of Reflect.ownKeys(type.prototype)) all.push([type.prototype, key]);
        for (const holder of [JSON, Reflect, Math, Object, Promise, Number]) for (const key of Reflect.ownKeys(holder)) all.push([holder, key]);
        for (const key of ["catch", "finally"]) all.push([Promise.prototype, key]);
        for (const key of ["Uint8Array", "ArrayBuffer", "TypeError", "Error", "Promise", "Object", "Symbol", "String", "JSON"]) all.push([globalThis, key]);
        const { connect, pickPem } = baton.socket;
        const { getOwnPropertyDescriptor } = Object;
        const run = Function.prototype.call.bind(Function.prototype.call);
        const bytes = new Uint8Array([1, 2]);
        for (let i = 0; i < all.length; i++) {
            const { writable, get } = getOwnPropertyDescriptor(all[i][0], all[i][1]);
            if (writable && !get && all[i][1] !== "length") all[i][0][all[i][1]] = boom;
        }

        const picked = await pickPem();
        const socket = await connect({ host: "a.test", port: 1, tls: { ca: { file: "a" }, cert: "c", key: "k", alpn: ["tds/8.0"] } });
        await socket.write(bytes);
        await socket.write("c");
        const got = await socket.read();
        await socket.startTls({ wrap: "tds" });
        let sum = 0;
        for await (const chunk of socket) sum += chunk[0];
        const waiting = socket.end();
        socket.close();
        let failed;
        try { await waiting; } catch (e) { failed = e.message; }
        return [got[0], got[1], sum, failed, socket.closed, picked];
        "##,
    );
    assert_eq!(accept(&mut host, "socket.pickPem"), json!({}));
    assert_eq!(accept(&mut host, "socket.connect")["host"], "a.test");
    assert_eq!(bytes(&accept(&mut host, "socket.write")), [1, 2]);
    assert_eq!(bytes(&accept(&mut host, "socket.write")), b"c");
    let (id, _) = expect(&host, "socket.read");
    host.answer(id, Ok(chunk(&[7, 8])));
    assert_eq!(accept(&mut host, "socket.startTls")["wrap"], "tds");
    let (id, _) = expect(&host, "socket.read");
    host.answer(id, Ok(chunk(&[9])));
    let (id, _) = expect(&host, "socket.read");
    host.answer(id, Ok(Value::Null));
    accept(&mut host, "socket.end");
    accept(&mut host, "socket.close");
    assert_eq!(host.result(), json!([7, 8, 9, "The socket is closed.", true, null]));
}

#[test]
fn tls_option_getters_are_read_once() {
    let mut host = start(
        r##"
        const counts = { servername: 0, verify: 0, ca: 0, caFile: 0, cert: 0, key: 0, alpn: 0, alpnItem: 0, wrap: 0 };
        const caObj = { get file() { counts.caFile++; return "ca1"; } };
        const alpnArr = [];
        Object.defineProperty(alpnArr, 0, { enumerable: true, get() { counts.alpnItem++; return "tds/8.0"; } });
        const tls = {
            get servername() { counts.servername++; return "db.test"; },
            get verify() { counts.verify++; return true; },
            get ca() { counts.ca++; return caObj; },
            get cert() { counts.cert++; return "CERT"; },
            get key() { counts.key++; return "KEY"; },
            get alpn() { counts.alpn++; return alpnArr; },
            get wrap() { counts.wrap++; return "tds"; },
        };
        const socket = await open();
        await socket.startTls(tls);
        return counts;
        "##,
    );
    accept(&mut host, "socket.connect");
    let params = accept(&mut host, "socket.startTls");
    assert_eq!(params["ca"], json!({ "file": "ca1" }));
    assert_eq!(params["alpn"], json!(["tds/8.0"]));
    assert_eq!(params["wrap"], json!("tds"));
    assert_eq!(
        host.result(),
        json!({ "servername": 1, "verify": 1, "ca": 1, "caFile": 1, "cert": 1, "key": 1, "alpn": 1, "alpnItem": 1, "wrap": 1 })
    );
}
