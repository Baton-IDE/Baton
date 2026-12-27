//! `baton.server` and `baton.ui.openUrl` of the real helper process: what is asked of Baton, how requests that
//! came in are answered, and what a script gets.

mod common;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use baton_ext::protocol::{Level, ToApp, ToHost};
use common::Host;
use serde_json::{Value, json};

/// `why(promise)` is how it ended.
const HELPERS: &str = r##"
const why = (promise) => promise.then(() => "done", (e) => `${e.name}: ${e.message}`);
const { server: servers, ui } = baton;
"##;

const FULL: &str = "Error: Up to 4 servers can be open at a time.";
const MB: usize = 1024 * 1024;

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

/// Answers the next `server.start`; gives the number the helper gave the server.
fn open(host: &mut Host, port: u16) -> u64 {
    let (id, params) = expect(host, "server.start");
    host.answer(id, Ok(json!({ "port": port })));
    params["id"].as_u64().unwrap()
}

/// Sends the event `server.request`.
fn send(host: &mut Host, server: u64, request: u64, method: &str, path: &str, headers: Value, body: Value) {
    let url = format!("http://127.0.0.1:3000{path}");
    let data = json!({
        "server": server, "request": request, "method": method, "url": url, "headers": headers, "body": body,
    });
    host.send(&ToHost::Event { ext: "web".into(), name: "server.request".into(), data });
}

fn get(host: &mut Host, server: u64, request: u64, path: &str) {
    send(host, server, request, "GET", path, json!([]), Value::Null);
}

/// The `server.respond` for a request, and the errors logged before it.
fn answered(host: &mut Host, request: u64) -> (Value, Vec<String>) {
    let mut errors = Vec::new();
    loop {
        match host.next() {
            ToApp::Log { level, text, .. } => {
                assert_eq!(level, Level::Error, "{text}");
                errors.push(text);
            }
            ToApp::Request { id, method, mut params, .. } => {
                assert_eq!(method, "server.respond", "{params}");
                assert_eq!(params.as_object_mut().unwrap().remove("request"), Some(json!(request)), "{params}");
                host.answer(id, Ok(Value::Null));
                return (params, errors);
            }
            other => panic!("expected an answer: {other:?} {errors:?}"),
        }
    }
}

/// The `response` of a request that must succeed.
fn response(host: &mut Host, request: u64) -> Value {
    let (params, errors) = answered(host, request);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(params.as_object().unwrap().keys().collect::<Vec<_>>(), ["response"], "{params}");
    params["response"].clone()
}

fn text(status: u16, body: &str) -> Value {
    let headers = json!([["content-type", "text/plain;charset=UTF-8"]]);
    json!({ "status": status, "statusText": "", "headers": headers, "body": { "text": body } })
}

#[test]
fn a_server_is_asked_for_as_the_contract_says() {
    let mut host = start(
        r##"
        const fetch = () => null;
        const given = [
            { fetch },
            { port: 1024, files: "dist" },
            { port: 65535, files: { dir: "" , fallback: "index.html" }, fetch },
            { port: null, files: { dir: "a\ud800", fallback: null }, fetch: undefined },
        ];
        const seen = [];
        for (const options of given) {
            const server = await servers.start(options);
            seen.push([server.url, server.port, server.closed]);
            if (seen.length === 1) {
                const frozen = Object.isFrozen(servers) && Object.isFrozen(server);
                seen.push([frozen, Object.keys(servers), Object.keys(server)]);
            }
            const closing = [server.close(), server.close()];
            seen.push([server.closed, closing[0] === closing[1], await closing[0], await server.close()]);
        }
        return seen;
        "##,
    );
    let wanted = [
        (json!(null), json!(null), true),
        (json!(1024), json!({ "dir": "dist", "fallback": null }), false),
        (json!(65535), json!({ "dir": "", "fallback": "index.html" }), true),
        (json!(null), json!({ "dir": "a\u{FFFD}", "fallback": null }), false),
    ];
    let mut numbers = Vec::new();
    for (i, (port, files, fetch)) in wanted.into_iter().enumerate() {
        let (id, mut params) = expect(&host, "server.start");
        numbers.push(params.as_object_mut().unwrap().remove("id").unwrap().as_u64().unwrap());
        assert_eq!(params, json!({ "port": port, "files": files, "fetch": fetch }));
        host.answer(id, Ok(json!({ "port": 3000 + i })));
        assert_eq!(accept(&mut host, "server.close"), json!({ "id": numbers[i] }));
    }
    assert!(numbers.windows(2).all(|pair| pair[0] < pair[1]), "{numbers:?}");
    let result = host.result();
    assert_eq!(result[0], json!(["http://127.0.0.1:3000", 3000, false]));
    assert_eq!(result[1], json!([true, ["start"], ["url", "port", "close", "closed"]]));
    assert_eq!(result[2], json!([true, true, null, null]));
    assert_eq!(result[3], json!(["http://127.0.0.1:3001", 3001, false]));
}

#[test]
fn wrong_options_reject_and_send_nothing() {
    let host = start(
        r##"
        const fetch = () => null;
        const cases = [
            undefined, null, "dist", {}, { port: 3000 }, { files: null }, { fetch: null }, { files: 1 }, { files: {} },
            { files: { dir: 1 } }, { files: { dir: "", fallback: 1 } }, { fetch: 1 }, { files: "", fetch: {} },
            { fetch, port: 1023 }, { fetch, port: 65536 }, { fetch, port: 3000.5 }, { fetch, port: "3000" }, { fetch, port: NaN },
        ];
        const wrong = [];
        for (const options of cases) {
            const ended = await why(servers.start(options));
            if (!ended.startsWith("TypeError: ")) wrong.push([options, ended]);
        }
        return wrong;
        "##,
    );
    assert_eq!(host.result(), json!([]));
}

#[test]
fn four_servers_at_a_time() {
    let mut host = start(
        r##"
        const fetch = () => null;
        const open = () => servers.start({ fetch });
        const first = [open(), open(), open()];
        const failing = why(open());
        const full = await why(open());
        const opened = await Promise.all(first);
        // A failed and a closed one each make room for one.
        const failed = await failing;
        opened[0].close();
        opened[0].close();
        await Promise.all([open(), open()]);
        return [full, failed, await why(open())];
        "##,
    );
    for port in [1, 2, 3] {
        open(&mut host, port);
    }
    let (failing, _) = expect(&host, "server.start");
    host.answer(failing, Err("이미 쓰는 포트예요."));
    accept(&mut host, "server.close");
    open(&mut host, 4);
    open(&mut host, 5);
    assert_eq!(host.result(), json!([FULL, "Error: 이미 쓰는 포트예요.", FULL]));
}

#[test]
fn what_fetch_gives_is_answered() {
    let mut host = start(
        r##"
        const shared = new Response("once");
        const routes = {
            "/text": () => new Response("안녕\ud800", { status: 201, statusText: "Made", headers: { "X-A": "1" } }),
            "/bytes": async () => new Response(new Uint8Array([9, 0, 255, 9]).subarray(1, 3)),
            "/empty": () => new Response(null, { status: 204 }),
            "/cookies": () => new Response("", { headers: [["Set-Cookie", "b=2"], ["set-cookie", "a=1"], ["x", "1"], ["x", "2"]] }),
            "/null": () => null,
            "/undefined": async () => {},
            "/long": () => new Response("a".repeat(1000001)),
            "/full": () => new Response(new Uint8Array(5 * 1024 * 1024)),
            "/shared": () => shared,
            "/proxy": () => fetch("https://a.test/"),
        };
        await servers.start({ fetch: (request) => routes[new URL(request.url).pathname]() });
        "##,
    );
    let server = open(&mut host, 3000);
    assert_eq!(host.result(), Value::Null);
    let mut request = 10;
    let mut ask = |host: &mut Host, path: &str| {
        request += 1;
        get(host, server, request, path);
        request
    };

    let id = ask(&mut host, "/text");
    let headers = json!([["content-type", "text/plain;charset=UTF-8"], ["x-a", "1"]]);
    let body = json!({ "text": "안녕\u{FFFD}" });
    assert_eq!(
        response(&mut host, id),
        json!({ "status": 201, "statusText": "Made", "headers": headers, "body": body })
    );

    let id = ask(&mut host, "/bytes");
    let body = json!({ "base64": STANDARD.encode([0, 255]) });
    assert_eq!(response(&mut host, id), json!({ "status": 200, "statusText": "", "headers": [], "body": body }));

    let id = ask(&mut host, "/empty");
    assert_eq!(response(&mut host, id), json!({ "status": 204, "statusText": "", "headers": [], "body": null }));

    let id = ask(&mut host, "/cookies");
    let cookies = json!([
        ["content-type", "text/plain;charset=UTF-8"],
        ["set-cookie", "b=2"],
        ["set-cookie", "a=1"],
        ["x", "1, 2"],
    ]);
    assert_eq!(response(&mut host, id)["headers"], cookies);

    for path in ["/null", "/undefined"] {
        let id = ask(&mut host, path);
        assert_eq!(response(&mut host, id), Value::Null);
    }

    let id = ask(&mut host, "/long");
    assert_eq!(response(&mut host, id)["body"], json!({ "base64": STANDARD.encode("a".repeat(1_000_001)) }));

    let id = ask(&mut host, "/full");
    assert_eq!(response(&mut host, id)["body"]["base64"].as_str().unwrap().len(), (5 * MB).div_ceil(3) * 4);

    let id = ask(&mut host, "/shared");
    assert_eq!(response(&mut host, id), text(200, "once"));

    // What `fetch` got goes on as it is.
    for body in [json!({ "text": "가" }), json!({ "base64": "AP8=" })] {
        let id = ask(&mut host, "/proxy");
        let (fetched, _) = expect(&host, "http.fetch");
        let got = json!({
            "url": "https://a.test/", "status": 200, "statusText": "OK", "headers": [["x-b", "2"]],
            "redirected": false, "body": body,
        });
        host.answer(fetched, Ok(got));
        let wanted = json!({ "status": 200, "statusText": "OK", "headers": [["x-b", "2"]], "body": body });
        assert_eq!(response(&mut host, id), wanted);
    }
}

#[test]
fn what_cannot_be_answered_is_an_error_in_the_log() {
    let mut host = start(
        r##"
        const shared = new Response("once");
        const routes = {
            "/throw": () => { throw new Error("broken"); },
            "/reject": async () => { throw new Error("broken"); },
            "/string": () => "text",
            "/object": () => ({ status: 200, body: "" }),
            "/used": async () => { const used = new Response("x"); await used.text(); return used; },
            "/shared": () => shared,
            "/error": () => Response.error(),
            "/big": () => new Response(new Uint8Array(5 * 1024 * 1024 + 1)),
            "/wide": () => new Response("가".repeat(2 * 1024 * 1024)),
            "/headers": () => new Response("", { headers: { x: "a".repeat(65 * 1024) } }),
        };
        await servers.start({ fetch: (request) => routes[new URL(request.url).pathname]() });
        "##,
    );
    let server = open(&mut host, 3000);
    assert_eq!(host.result(), Value::Null);
    get(&mut host, server, 1, "/shared");
    assert_eq!(response(&mut host, 1), text(200, "once"));
    let cases = [
        ("/throw", "broken"),
        ("/reject", "broken"),
        ("/string", "a Response or null"),
        ("/object", "a Response or null"),
        ("/used", "body that was already used"),
        ("/shared", "body that was already used"),
        ("/error", "Response.error()"),
        ("/big", "5 MB"),
        ("/wide", "5 MB"),
        ("/headers", "headers are too large"),
    ];
    for (i, (path, why)) in cases.into_iter().enumerate() {
        let request = i as u64 + 2;
        get(&mut host, server, request, path);
        let (params, errors) = answered(&mut host, request);
        assert_eq!(params, json!({ "error": true }), "{path}");
        assert!(errors.len() == 1 && errors[0].contains(why), "{path}: {errors:?}");
    }
}

#[test]
fn a_request_is_given_as_it_came() {
    let mut host = start(
        r##"
        await servers.start({
            async fetch(request) {
                const copy = request.clone();
                const seen = {
                    kind: [request instanceof Request, request.signal.aborted, request.bodyUsed],
                    line: [request.method, request.url],
                    headers: [...request.headers],
                    cookie: request.headers.get("Cookie"),
                    bytes: [...await request.bytes()],
                    text: await copy.text(),
                    again: await why(request.text()),
                };
                return Response.json(seen);
            },
        });
        "##,
    );
    let server = open(&mut host, 3000);
    assert_eq!(host.result(), Value::Null);
    let headers = json!([["host", "127.0.0.1:3000"], ["Cookie", "a=1"], ["x-a", "1"], ["x-a", "2"]]);
    let cases = [
        ("POST", json!({ "text": "가" }), "가".as_bytes().to_vec(), "가"),
        ("PUT", json!({ "base64": STANDARD.encode([0, 65, 255]) }), vec![0, 65, 255], "\0A\u{FFFD}"),
        // What the constructor refuses a script can still come over the network.
        ("GET", json!({ "text": "body" }), b"body".to_vec(), "body"),
        ("TRACE", Value::Null, Vec::new(), ""),
        ("propfind", Value::Null, Vec::new(), ""),
    ];
    for (i, (method, body, bytes, decoded)) in cases.into_iter().enumerate() {
        let request = i as u64 + 1;
        send(&mut host, server, request, method, "/a%20b?q=1", headers.clone(), body.clone());
        let answer = response(&mut host, request);
        let seen: Value = serde_json::from_str(answer["body"]["text"].as_str().unwrap()).unwrap();
        assert_eq!(seen["kind"], json!([true, false, false]));
        assert_eq!(seen["line"], json!([method, "http://127.0.0.1:3000/a%20b?q=1"]));
        assert_eq!(seen["headers"], json!([["cookie", "a=1"], ["host", "127.0.0.1:3000"], ["x-a", "1, 2"]]));
        assert_eq!(seen["cookie"], "a=1");
        assert_eq!(seen["bytes"], json!(bytes), "{method}");
        assert_eq!(seen["text"], decoded, "{method}");
        let again = if body.is_null() { "done" } else { "TypeError: Body has already been consumed." };
        assert_eq!(seen["again"], again, "{method}");
    }
}

#[test]
fn a_request_may_come_before_the_server_is_told_of() {
    let mut host = start(
        r##"
        const server = await servers.start({ fetch: () => new Response("early") });
        return server.port;
        "##,
    );
    let (id, params) = expect(&host, "server.start");
    get(&mut host, params["id"].as_u64().unwrap(), 1, "/");
    assert_eq!(response(&mut host, 1), text(200, "early"));
    host.answer(id, Ok(json!({ "port": 3000 })));
    assert_eq!(host.result(), json!(3000));
}

#[test]
fn a_closed_or_unknown_server_still_answers() {
    let mut host = start(
        r##"
        let release;
        const server = await servers.start({
            fetch: async () => {
                await new Promise((resolve) => (release = resolve));
                return new Response("late");
            },
        });
        await baton.ui.toast("open");
        await server.close();
        await baton.ui.toast("closed");
        release();
        "##,
    );
    let server = open(&mut host, 3000);
    let (toast, _) = expect(&host, "ui.toast");
    get(&mut host, server, 1, "/");
    host.answer(toast, Ok(Value::Null));
    accept(&mut host, "server.close");
    let (toast, _) = expect(&host, "ui.toast");
    for (request, number) in [(2, server), (3, server + 100)] {
        get(&mut host, number, request, "/");
        assert_eq!(response(&mut host, request), Value::Null);
    }
    host.answer(toast, Ok(Value::Null));
    // The one that was under way is answered too.
    let mut late = None;
    let mut done = false;
    while late.is_none() || !done {
        match host.next() {
            ToApp::Request { id, method, params, .. } => {
                assert_eq!(method, "server.respond");
                host.answer(id, Ok(Value::Null));
                late = Some(params);
            }
            ToApp::Reply { id: 1, result } => done = result.is_ok(),
            other => panic!("unexpected: {other:?}"),
        }
    }
    assert_eq!(late, Some(json!({ "request": 1, "response": text(200, "late") })));
}

#[test]
fn answers_are_no_flood() {
    let mut host = start(r##"await servers.start({ fetch: () => null });"##);
    let server = open(&mut host, 3000);
    assert_eq!(host.result(), Value::Null);
    for request in 1..=1500 {
        get(&mut host, server, request, "/");
        assert_eq!(response(&mut host, request), Value::Null);
    }
}

#[test]
fn changed_built_ins_break_no_server() {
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
        const { start } = servers;
        const Waited = Promise;
        const objects = Object.prototype, arrays = Array.prototype;
        const { getOwnPropertyDescriptor } = Object;
        const run = Function.prototype.call.bind(Function.prototype.call);
        const bytes = new Uint8Array([1, 2]);
        for (let i = 0; i < all.length; i++) {
            const { writable, get } = getOwnPropertyDescriptor(all[i][0], all[i][1]);
            if (writable && !get && all[i][1] !== "length") all[i][0][all[i][1]] = boom;
        }

        let done;
        const over = new Waited((resolve) => (done = resolve));
        const server = await start({
            files: { dir: "d" },
            fetch: async (request) => {
                const headers = { "x-method": request.method, "x-cookie": request.headers.get("cookie") };
                const got = await request.bytes();
                return new Response(got.length === 0 ? bytes : got, { headers });
            },
        });
        await baton.ui.toast("open");
        // Nothing a script adds to the prototypes may get into an answer.
        objects.toJSON = () => "changed";
        arrays.toJSON = () => "changed";
        objects.text = "leaked";
        await over;
        "##,
    );
    let (id, params) = expect(&host, "server.start");
    assert_eq!(params["files"], json!({ "dir": "d", "fallback": null }));
    let server = params["id"].as_u64().unwrap();
    host.answer(id, Ok(json!({ "port": 3000 })));
    told(&mut host, "open");
    let cookie = json!([["cookie", "c"]]);
    for (request, body, wanted) in
        [(1, Value::Null, json!({ "base64": "AQI=" })), (2, json!({ "base64": "AP8=" }), json!({ "base64": "AP8=" }))]
    {
        send(&mut host, server, request, "POST", "/", cookie.clone(), body);
        let answer = response(&mut host, request);
        assert_eq!(answer["body"], wanted);
        let headers = answer["headers"].as_array().unwrap();
        assert!(
            headers.contains(&json!(["x-method", "POST"])) && headers.contains(&json!(["x-cookie", "c"])),
            "{answer}"
        );
    }
}

#[test]
fn open_url_gives_what_the_window_says() {
    let mut host = start(
        r##"
        const url = new URL("https://a.test/x y");
        URL.prototype.toString = () => "changed";
        const seen = [await ui.openUrl("http://127.0.0.1:3000"), await ui.openUrl(url)];
        for (const wrong of [undefined, null, 1, {}, { href: "https://a.test" }]) seen.push((await why(ui.openUrl(wrong))).split(":")[0]);
        seen.push(await why(ui.openUrl("file:///etc")));
        return seen;
        "##,
    );
    for (wanted, answer) in [("http://127.0.0.1:3000", true), ("https://a.test/x%20y", false)] {
        let (id, params) = expect(&host, "ui.openUrl");
        assert_eq!(params, json!({ "url": wanted }));
        host.answer(id, Ok(json!(answer)));
    }
    let (id, _) = expect(&host, "ui.openUrl");
    host.answer(id, Err("열 수 없는 주소예요."));
    let wrong = "TypeError";
    assert_eq!(host.result(), json!([true, false, wrong, wrong, wrong, wrong, wrong, "Error: 열 수 없는 주소예요."]));
}
