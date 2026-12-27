//! The web names (`fetch`, `URL`, `TextDecoder`, …) and `baton.secrets` of the real helper process: what is asked of
//! Baton, and what the names do by the WHATWG standards.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use baton_ext::protocol::{Call, ToApp, ToHost};
use serde_json::{Value, json};

struct Host {
    child: Child,
    stdin: ChildStdin,
    messages: mpsc::Receiver<ToApp>,
}

impl Host {
    /// Starts an extension that runs `body`, an async function's, for the command `run`.
    fn start(body: &str) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_baton-ext-host"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("the helper starts");
        let (tx, messages) = mpsc::channel();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        std::thread::spawn(move || {
            for line in stdout.lines().map_while(Result::ok) {
                let _ = tx.send(serde_json::from_str(&line).expect("a message"));
            }
        });
        let stdin = child.stdin.take().unwrap();
        let mut host = Self { child, stdin, messages };
        let script = format!("baton.commands.on('run', async (arg) => {{\n{body}\n}});");
        host.send(&ToHost::Start { ext: "web".into(), script, folder: None });
        assert_eq!(host.next(), ToApp::Started { ext: "web".into() });
        let call = Call::Command { command: "run".into(), args: Value::Null, values: Default::default() };
        host.send(&ToHost::Call { id: 1, ext: "web".into(), call });
        host
    }

    fn send(&mut self, message: &ToHost) {
        writeln!(self.stdin, "{}", serde_json::to_string(message).unwrap()).unwrap();
        self.stdin.flush().unwrap();
    }

    fn next(&self) -> ToApp {
        self.messages.recv_timeout(Duration::from_secs(20)).expect("a message in time")
    }

    /// The next request: the number to answer it with, its method and its params.
    fn request(&self) -> (u64, String, Value) {
        match self.next() {
            ToApp::Request { id, method, params, .. } => (id, method, params),
            other => panic!("expected a request: {other:?}"),
        }
    }

    fn answer(&mut self, id: u64, result: Result<Value, &str>) {
        self.send(&ToHost::Reply { id, result: result.map_err(str::to_owned) });
    }

    /// What the command gives in the end; nothing else may come before.
    fn result(&self) -> Value {
        match self.next() {
            ToApp::Reply { id: 1, result } => result.expect("the command succeeds"),
            other => panic!("expected the result: {other:?}"),
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Runs checks that ask nothing of Baton: `is(actual, expected)` compares as JSON and `fails(fn)` gives the error's name.
fn check(body: &str) {
    let script = format!(
        r##"
        const wrong = [];
        let count = 0;
        const is = (actual, expected) => {{
            count++;
            const [a, b] = [JSON.stringify(actual), JSON.stringify(expected)];
            if (a !== b) wrong.push(`${{count}}: ${{a}} instead of ${{b}}`);
        }};
        const fails = (run) => {{ try {{ run(); }} catch (e) {{ return e.name; }} return "no error"; }};
        const rejects = (promise) => promise.then(() => "no error", (e) => e.name);
        {body}
        return {{ wrong, count }};
        "##
    );
    let result = Host::start(&script).result();
    assert_eq!(result["wrong"], json!([]));
    assert!(result["count"].as_u64() > Some(0));
}

fn page(body: Value) -> Value {
    json!({ "url": "https://a.test/", "status": 200, "statusText": "OK", "headers": [], "redirected": false, "body": body })
}

#[test]
fn fetch_sends_what_the_contract_says() {
    let mut host = Host::start(
        r##"
        await fetch("https://a.test");
        await fetch(new URL("/x?q=1", "https://a.test"), {
            method: "post",
            headers: { "X-B": " two ", Authorization: "Bearer {{secret:token}}" },
            body: "안녕 \ud800",
            redirect: "manual",
            timeout: 1500.7,
        });
        await fetch("https://a.test", { method: "PUT", body: new URLSearchParams({ a: "1 2", b: "&" }) });
        await fetch("https://a.test", { method: "patch", body: new Uint8Array([9, 0, 255, 9]).subarray(1, 3) });
        await fetch("https://a.test", { method: "PATCH", body: new Uint16Array([1]).buffer });
        const request = new Request("https://a.test/r", { method: "DELETE", headers: [["content-type", "a/b"]], body: "x" });
        await fetch(request, { headers: { "x-only": "1" } });
        return request.bodyUsed;
        "##,
    );
    let mut sent = Vec::new();
    for _ in 0..6 {
        let (id, method, params) = host.request();
        assert_eq!(method, "http.fetch");
        sent.push(params);
        host.answer(id, Ok(page(json!({ "text": "" }))));
    }
    assert_eq!(host.result(), json!(true));
    let ids: Vec<_> = sent.iter().map(|params| params["id"].as_u64().unwrap()).collect();
    assert!(ids.windows(2).all(|pair| pair[0] < pair[1]), "{ids:?}");
    let without_id = |mut params: Value| {
        params.as_object_mut().unwrap().remove("id");
        params
    };
    let expected = [
        json!({ "url": "https://a.test/", "method": "GET", "headers": [], "body": null, "redirect": "follow", "timeout": null }),
        json!({
            "url": "https://a.test/x?q=1", "method": "POST", "body": { "text": "안녕 \u{FFFD}" }, "redirect": "manual", "timeout": 1500,
            "headers": [["authorization", "Bearer {{secret:token}}"], ["content-type", "text/plain;charset=UTF-8"], ["x-b", "two"]],
        }),
        json!({
            "url": "https://a.test/", "method": "PUT", "body": { "text": "a=1+2&b=%26" }, "redirect": "follow", "timeout": null,
            "headers": [["content-type", "application/x-www-form-urlencoded;charset=UTF-8"]],
        }),
        // Only the standard methods are upper-cased.
        json!({ "url": "https://a.test/", "method": "patch", "headers": [], "body": { "base64": "AP8=" }, "redirect": "follow", "timeout": null }),
        json!({ "url": "https://a.test/", "method": "PATCH", "headers": [], "body": { "base64": "AQA=" }, "redirect": "follow", "timeout": null }),
        json!({ "url": "https://a.test/r", "method": "DELETE", "headers": [["x-only", "1"]], "body": { "text": "x" }, "redirect": "follow", "timeout": null }),
    ];
    assert_eq!(sent.into_iter().map(without_id).collect::<Vec<_>>(), expected);
}

#[test]
fn a_wrong_fetch_rejects_and_sends_nothing() {
    check(
        r##"
        const url = "https://a.test";
        const cases = [
            ["/relative"], ["https://"], ["https://user:pw@a.test"], [url, 1], [url, { method: "TRACE" }], [url, { method: "a b" }],
            [url, { body: "x" }], [url, { method: "HEAD", body: "x" }], [url, { method: "POST", body: {} }], [url, { method: "POST", body: 1 }],
            [url, { headers: { "a b": "1" } }], [url, { headers: { a: "가" } }], [url, { headers: { a: "1\n2" } }], [url, { redirect: "no" }],
            [url, { timeout: "1" }], [url, { timeout: -1 }], [url, { timeout: NaN }], [url, { signal: {} }],
        ];
        for (const args of cases) is([args, await rejects(fetch(...args))], [args, "TypeError"]);
        const used = new Request(url, { method: "POST", body: "x" });
        await used.text();
        is(await rejects(fetch(used)), "TypeError");
        "##,
    );
}

#[test]
fn a_response_has_what_was_answered() {
    let mut host = Host::start(
        r##"
        const r = await fetch("https://a.test");
        const about = [r.ok, r.status, r.statusText, r.url, r.redirected, r.type, r.body, r.bodyUsed, r instanceof Response];
        const headers = [[...r.headers], r.headers.get("X-A"), r.headers.getSetCookie()];
        let immutable;
        try { r.headers.set("a", "1"); } catch (e) { immutable = e.name; }
        const copy = r.clone();
        const read = [await r.json(), r.bodyUsed, copy.bodyUsed, await copy.text()];
        const again = [await r.text().catch((e) => e.name)];
        try { r.clone(); } catch (e) { again.push(e.name); }
        const binary = await fetch("https://a.test");
        const bytes = [[...await binary.clone().bytes()], (await binary.clone().arrayBuffer()).byteLength, await binary.text()];
        const failed = await fetch("https://a.test").catch((e) => [e instanceof TypeError, e.name, e.message]);
        return { about, headers, immutable, read, again, bytes, failed };
        "##,
    );
    let (id, ..) = host.request();
    host.answer(
        id,
        Ok(json!({
            "url": "https://a.test/end", "status": 404, "statusText": "Not Found", "redirected": true,
            "headers": [["X-A", "1"], ["Set-Cookie", "a=1"], ["x-a", "2"], ["set-cookie", "b=2"]],
            "body": { "text": "\u{FEFF}{\"안\":[1]}" },
        })),
    );
    let (id, ..) = host.request();
    host.answer(id, Ok(page(json!({ "base64": "/2E=" }))));
    let (id, ..) = host.request();
    host.answer(id, Err("연결할 수 없어요."));
    let expected = json!({
        "about": [false, 404, "Not Found", "https://a.test/end", true, "default", null, false, true],
        "headers": [[["set-cookie", "a=1"], ["set-cookie", "b=2"], ["x-a", "1, 2"]], "1, 2", ["a=1", "b=2"]],
        "immutable": "TypeError",
        "read": [{ "안": [1] }, true, false, "{\"안\":[1]}"],
        "again": ["TypeError", "TypeError"],
        "bytes": [[255, 97], 2, "\u{FFFD}a"],
        "failed": [true, "TypeError", "연결할 수 없어요."],
    });
    assert_eq!(host.result(), expected);
}

#[test]
fn six_requests_at_a_time_in_order_beside_the_files() {
    // More than the flood limit allows of other requests in a second.
    let mut host = Host::start(
        r##"
        const all = Array.from({ length: 1500 }, (_, i) => fetch("https://a.test/" + i).then((r) => r.text(), (e) => e.message));
        const files = Array.from({ length: 8 }, () => baton.files.read("a"));
        const texts = await Promise.all(all);
        await Promise.all(files);
        return texts.every((text, i) => text === String(i));
        "##,
    );
    let mut open = VecDeque::new();
    for i in 0..6 {
        let (id, _, params) = host.request();
        assert_eq!(params["url"], format!("https://a.test/{i}"));
        open.push_back((id, i));
    }
    for _ in 0..8 {
        let (id, method, _) = host.request();
        assert_eq!(method, "files.read");
        host.answer(id, Ok(json!("")));
    }
    for next in 6..1506 {
        // The last is answered first; a failed one makes room as well.
        let (id, i) = open.pop_back().unwrap();
        let text = i.to_string();
        host.answer(id, if i % 2 == 0 { Ok(page(json!({ "text": text }))) } else { Err(&text) });
        if next < 1500 {
            let (id, _, params) = host.request();
            assert_eq!(params["url"], format!("https://a.test/{next}"));
            open.push_back((id, next));
        }
    }
    assert_eq!(host.result(), json!(true));
}

#[test]
fn aborting_rejects_at_once_and_keeps_the_place_until_the_answer() {
    let mut host = Host::start(
        r##"
        const seen = [];
        const get = (name, signal) => fetch("https://a.test/" + name, { signal })
            .then(() => seen.push(name + " done"), (e) => seen.push(`${name} ${e?.name ?? e}`));
        await get("before", AbortSignal.abort());
        await get("reason", AbortSignal.abort("why"));

        const running = new AbortController(), queued = new AbortController();
        const first = get("running", running.signal);
        const rest = [1, 2, 3, 4, 5].map((i) => get(String(i)));
        const inQueue = get("queued", queued.signal);
        const last = get("last");
        queued.abort(new RangeError("no"));
        running.abort();
        running.abort("twice");
        await Promise.all([first, inQueue]);
        await baton.ui.toast(seen.join());
        await Promise.all([...rest, last]);

        // Only the time limit's own signal; nothing is left of it for the next one.
        await get("slow", AbortSignal.timeout(10));
        const late = new AbortController();
        await get("fine", late.signal);
        late.abort();
        return seen.slice(4);
        "##,
    );
    let mut open = Vec::new();
    for name in ["running", "1", "2", "3", "4", "5"] {
        let (id, method, params) = host.request();
        assert_eq!((method.as_str(), &params["url"]), ("http.fetch", &json!(format!("https://a.test/{name}"))));
        open.push((id, params["id"].clone()));
    }
    let (abort, method, params) = host.request();
    assert_eq!((method.as_str(), params), ("http.abort", json!({ "id": open[0].1 })));
    host.answer(abort, Ok(Value::Null));

    // Rejected before any answer, and `last` still waits for a place.
    let (toast, method, params) = host.request();
    assert_eq!(method, "ui.toast");
    assert_eq!(params["text"], "before AbortError,reason why,queued RangeError,running AbortError");
    host.answer(toast, Ok(Value::Null));
    host.answer(open[0].0, Err("취소했어요."));
    let (id, _, params) = host.request();
    assert_eq!(params["url"], "https://a.test/last");
    open.push((id, params["id"].clone()));
    for (id, _) in &open[1..] {
        host.answer(*id, Ok(page(json!({ "text": "" }))));
    }

    let (slow, _, params) = host.request();
    let (abort, method, aborted) = host.request();
    assert_eq!((method.as_str(), &aborted["id"]), ("http.abort", &params["id"]));
    host.answer(abort, Ok(Value::Null));
    host.answer(slow, Err("취소했어요."));
    let (fine, ..) = host.request();
    host.answer(fine, Ok(page(json!({ "text": "" }))));
    let done = json!(["1 done", "2 done", "3 done", "4 done", "5 done", "last done", "slow TimeoutError", "fine done"]);
    assert_eq!(host.result(), done);
}

#[test]
fn signals_follow_the_standard() {
    check(
        r##"
        const seen = [];
        const c = new AbortController(), { signal } = c;
        is([signal.aborted, signal.reason, signal === c.signal, fails(() => signal.throwIfAborted())], [false, undefined, true, "no error"]);
        const removed = () => seen.push("removed");
        signal.onabort = (e) => seen.push(["onabort", e.type, e.target === signal]);
        signal.addEventListener("abort", () => seen.push("listener"));
        signal.addEventListener("abort", { handleEvent() { seen.push("object"); } });
        signal.addEventListener("abort", removed);
        signal.removeEventListener("abort", removed);
        signal.addEventListener("other", removed);
        const any = AbortSignal.any([new AbortController().signal, signal]);
        any.addEventListener("abort", () => seen.push(["any", signal.aborted, any.reason === signal.reason]));
        c.abort();
        c.abort("again");
        is(seen, [["onabort", "abort", true], "listener", "object", ["any", true, true]]);
        is([signal.reason.name, signal.reason.code, signal.reason instanceof DOMException, signal.reason instanceof Error], ["AbortError", 20, true, true]);
        is(fails(() => signal.throwIfAborted()), "AbortError");
        is([AbortSignal.abort(0).reason, AbortSignal.any([AbortSignal.abort(1), signal]).reason], [0, 1]);
        is([fails(() => new AbortSignal()), fails(() => AbortSignal.any([{}])), fails(() => AbortSignal.timeout(-1))], ["TypeError", "TypeError", "TypeError"]);
        const timeout = AbortSignal.timeout(1);
        const reason = await new Promise((done) => { timeout.onabort = () => done(timeout.reason); });
        is([reason.name, reason.code], ["TimeoutError", 23]);
        const e = new DOMException("m");
        is([e.name, e.message, e.code, String(new DOMException("m", "X"))], ["Error", "m", 0, "X: m"]);
        "##,
    );
}

#[test]
fn headers_follow_the_standard() {
    check(
        r##"
        const h = new Headers({ b: "2", A: " \t1\r\n" });
        h.append("B", "3");
        is([...h], [["a", "1"], ["b", "2, 3"]]);
        is([h.get("B"), h.has("A"), h.get("none"), h.has("none")], ["2, 3", true, null, false]);
        h.set("b", "4");
        h.delete("A");
        is([[...h.keys()], [...h.values()], [...h.entries()]], [["b"], ["4"], [["b", "4"]]]);
        h.append("Set-Cookie", "x=1");
        h.append("set-cookie", "y=2");
        is([h.getSetCookie(), h.get("set-cookie"), [...h].length], [["x=1", "y=2"], "x=1, y=2", 3]);
        const seen = [];
        h.forEach(function (value, name, all) { seen.push([value, name, all === h, this.t]); }, { t: 1 });
        is(seen[0], ["4", "b", true, 1]);
        is([...new Headers([["a", "1"], ["a", "2"]])], [["a", "1, 2"]]);
        is([...new Headers(new Map([["a", 1]]))], [["a", "1"]]);
        const copy = new Headers(h);
        copy.delete("set-cookie");
        is([copy.getSetCookie(), h.getSetCookie().length], [[], 2]);
        const bad = [() => new Headers(null), () => new Headers("a"), () => new Headers([["a"]]), () => h.set("", "1"), () => h.set("a:", "1"),
            () => h.append("a", "1\u0000"), () => h.append("a", "가"), () => h.get("a b"), () => h.set("a"), () => h.set("a", Symbol())];
        for (const run of bad) is([String(run), fails(run)], [String(run), "TypeError"]);
        is(Object.prototype.toString.call(h), "[object Headers]");
        "##,
    );
}

#[test]
fn requests_and_responses_follow_the_standard() {
    check(
        r##"
        const r = new Response("안\ud800", { status: 201, statusText: "Made", headers: { a: "1" } });
        is([r.ok, r.status, r.statusText, r.url, r.type, [...r.headers]], [true, 201, "Made", "", "default", [["a", "1"], ["content-type", "text/plain;charset=UTF-8"]]]);
        is([[...await r.clone().bytes()], await r.text(), r.bodyUsed], [[236, 149, 136, 239, 191, 189], "안\ufffd", true]);
        is(await rejects(r.json()), "TypeError");
        const empty = new Response();
        is([await empty.text(), empty.bodyUsed, (await empty.arrayBuffer()).byteLength, await rejects(empty.json())], ["", false, 0, "SyntaxError"]);
        const bytes = new Uint8Array([1, 2]);
        const kept = new Response(bytes);
        bytes[0] = 9;
        const other = kept.clone();
        (await other.bytes())[1] = 9;
        is([[...await kept.bytes()], kept.headers.get("content-type")], [[1, 2], null]);
        const j = Response.json({ a: 1 }, { status: 400 });
        is([j.status, j.headers.get("content-type"), await j.json()], [400, "application/json", { a: 1 }]);
        const error = Response.error();
        is([error.type, error.status, error.ok], ["error", 0, false]);
        is([fails(() => new Response("", { status: 199 })), fails(() => new Response("x", { status: 204 })), fails(() => new Response({})),
            fails(() => new Response("", { statusText: "가" })), fails(() => Response.json())], ["RangeError", "TypeError", "TypeError", "TypeError", "TypeError"]);
        is(new Response(null, { status: 204 }).status, 204);

        const c = new AbortController();
        const q = new Request("https://a.test/a b", { method: "put", body: "x", signal: c.signal });
        is([q.url, q.method, q.redirect, q.headers.get("Content-Type"), q.body, q.bodyUsed], ["https://a.test/a%20b", "PUT", "follow", "text/plain;charset=UTF-8", null, false]);
        const copy = q.clone();
        const next = new Request(q, { method: "POST" });
        is([q.bodyUsed, next.method, await next.text(), await copy.text()], [true, "POST", "x", "x"]);
        c.abort("stop");
        is([q.signal.reason, copy.signal.reason, next.signal.reason], ["stop", "stop", "stop"]);
        is([fails(() => q.clone()), fails(() => new Request(q)), new Request(q, { body: "y" }).method], ["TypeError", "TypeError", "PUT"]);
        "##,
    );
}

#[test]
fn urls_follow_the_standard() {
    check(
        r##"
        const u = new URL("../b/./c?x=1#h", "HTTPS://User:P%40@Example.com:443/a/a/");
        is([u.href, u.origin, u.protocol, u.username, u.password, u.host, u.hostname, u.port, u.pathname, u.search, u.hash],
            ["https://User:P%40@example.com/a/b/c?x=1#h", "https://example.com", "https:", "User", "P%40", "example.com", "example.com", "", "/a/b/c", "?x=1", "#h"]);
        is([JSON.stringify({ u }), `${u}`], [`{"u":"${u.href}"}`, u.href]);
        const set = (href, name, value) => { const url = new URL(href); url[name] = value; return url.href; };
        for (const [href, name, value, expected] of [
            ["http://a.test/", "protocol", "https", "https://a.test/"],
            ["http://a.test/", "protocol", "ftps:", "http://a.test/"],
            ["http://a.test:443/", "protocol", "https:x", "https://a.test/"],
            ["http://a.test/", "username", "가:", "http://%EA%B0%80%3A@a.test/"],
            ["http://u:p@a.test/", "password", "", "http://u@a.test/"],
            ["http://a.test:1/", "host", "b.test:2/x", "http://b.test:2/"],
            ["http://a.test:1/", "host", "b.test", "http://b.test:1/"],
            ["http://a.test:1/", "hostname", "b.test:2", "http://a.test:1/"],
            ["http://a.test/", "hostname", "[::1]", "http://[::1]/"],
            ["http://a.test/", "hostname", "", "http://a.test/"],
            ["http://a.test/", "port", "80", "http://a.test/"],
            ["http://a.test/", "port", "8080x", "http://a.test:8080/"],
            ["http://a.test:1/", "port", "", "http://a.test/"],
            ["http://a.test:1/", "port", "99999", "http://a.test:1/"],
            ["http://a.test/", "pathname", "x/../가?#", "http://a.test/%EA%B0%80%3F%23"],
            ["mailto:a", "pathname", "b", "mailto:a"],
            ["http://a.test/?a", "search", "", "http://a.test/"],
            ["http://a.test/", "search", "b=가#", "http://a.test/?b=%EA%B0%80%23"],
            ["http://a.test/#a", "hash", "", "http://a.test/"],
            ["http://a.test/", "hash", "#b c", "http://a.test/#b%20c"],
            ["http://a.test/", "href", "http://b.test", "http://b.test/"],
        ]) is([href, name, value, set(href, name, value)], [href, name, value, expected]);
        is(fails(() => set("http://a.test/", "href", "no")), "TypeError");
        is([new URL("http://a.test/?").search, new URL("http://a.test/?").href], ["", "http://a.test/?"]);
        is(new URL("data:,x").origin, "null");
        is([URL.canParse("/a"), URL.canParse("/a", "http://a.test"), URL.parse("/a"), URL.parse("/a", "http://a.test").href], [false, true, null, "http://a.test/a"]);
        is([fails(() => new URL("a")), fails(() => new URL()), fails(() => URL("http://a.test"))], ["TypeError", "TypeError", "TypeError"]);

        const p = u.searchParams;
        is(p === u.searchParams, true);
        p.append("y", "a b&");
        is([u.search, u.href.endsWith("?x=1&y=a+b%26#h")], ["?x=1&y=a+b%26", true]);
        u.search = "?z=%41+b";
        is([[...p], p.size], [[["z", "A b"]], 1]);
        u.href = "http://b.test/?q=1";
        is([...p], [["q", "1"]]);
        p.delete("q");
        is(u.href, "http://b.test/");
        "##,
    );
}

#[test]
fn search_params_follow_the_standard() {
    check(
        r##"
        const p = new URLSearchParams("?a=1&b=%EA%B0%80&a=2&c&=d&&e=%zz+");
        is([...p], [["a", "1"], ["b", "가"], ["a", "2"], ["c", ""], ["", "d"], ["e", "%zz "]]);
        is(p.toString(), "a=1&b=%EA%B0%80&a=2&c=&=d&e=%25zz+");
        is([p.get("a"), p.getAll("a"), p.get("x"), p.has("a", "2"), p.has("a", "3"), p.size], ["1", ["1", "2"], null, true, false, 6]);
        p.delete("a", "1");
        p.set("b", 5);
        p.append("b", "6");
        p.set("b", "7");
        p.delete("");
        is(p.toString(), "b=7&a=2&c=&e=%25zz+");
        const s = new URLSearchParams([["z", "1"], ["\ufffd", "2"], ["\u{1f600}", "3"], ["a", "4"], ["z", "0"]]);
        s.sort();
        is([...s.values()], ["4", "1", "0", "3", "2"]);
        is([[...new URLSearchParams({ a: 1, b: "\ud800" })], String(new URLSearchParams(s)) === String(s)], [[["a", "1"], ["b", "\ufffd"]], true]);
        is([String(new URLSearchParams(null)), String(new URLSearchParams()), String(new URLSearchParams("a~!*'()b"))], ["null=", "", "a%7E%21*%27%28%29b="]);
        is([fails(() => new URLSearchParams([["a"]])), fails(() => p.append("a"))], ["TypeError", "TypeError"]);
        const seen = [];
        for (const [name] of p) { seen.push(name); p.delete(name); }
        is(seen, ["b", "c"]);
        "##,
    );
}

#[test]
fn text_and_base64_follow_the_standard() {
    check(
        r##"
        const e = new TextEncoder(), d = new TextDecoder();
        is([[...e.encode("a가😀\u0000")], [...e.encode("\ud83d")], e.encode().length, e.encoding], [[97, 234, 176, 128, 240, 159, 152, 128, 0], [239, 191, 189], 0, "utf-8"]);
        const into = new Uint8Array(6);
        is([e.encodeInto("a😀가", into), [...into]], [{ read: 3, written: 5 }, [97, 240, 159, 152, 128, 0]]);
        is([e.encodeInto("\ud800가", into.subarray(1, 5)), [...into]], [{ read: 1, written: 3 }, [97, 239, 191, 189, 128, 0]]);
        is(fails(() => e.encodeInto("a", new Uint16Array(1))), "TypeError");

        is([d.decode(e.encode("가😀\u0000")), d.decode(), d.decode(new Uint8Array([255, 97, 0xe2, 0x82]))], ["가😀\u0000", "", "\ufffda\ufffd"]);
        is(d.decode(new Uint8Array([0xf0, 0x80, 0x80, 0xed, 0xa0, 0x80])), "\ufffd".repeat(6));
        is([d.decode(new DataView(e.encode("xab").buffer, 1)), d.decode(e.encode("ab").buffer)], ["ab", "ab"]);
        const bom = new Uint8Array([0xef, 0xbb, 0xbf, 97]);
        is([d.decode(bom), new TextDecoder("utf-8", { ignoreBOM: true }).decode(bom)], ["a", "\ufeffa"]);
        const stream = new TextDecoder();
        const parts = [...bom, ...e.encode("😀"), ...bom].map((byte) => stream.decode(new Uint8Array([byte]), { stream: true }));
        is([parts.join("") + stream.decode(), stream.decode(bom)], ["a😀\ufeffa", "a"]);
        stream.decode(new Uint8Array([0xe2]), { stream: true });
        is([stream.decode(), stream.decode(new Uint8Array([97]))], ["\ufffd", "a"]);
        const fatal = new TextDecoder(" UTF8 ", { fatal: true });
        is([fatal.encoding, fatal.fatal, fatal.ignoreBOM, fails(() => fatal.decode(new Uint8Array([255]))), fatal.decode(new Uint8Array([97]))], ["utf-8", true, false, "TypeError", "a"]);
        is([fails(() => fatal.decode(new Uint8Array([0xe2]))), fails(() => new TextDecoder("euc-kr")), fails(() => d.decode("a"))], ["TypeError", "RangeError", "TypeError"]);

        is([btoa("\u0000ÿa"), btoa(""), btoa(null)], ["AP9h", "", "bnVsbA=="]);
        is([atob("AP9h"), atob(" Y\nQ = = "), atob("YQ"), atob("YR=="), atob("")], ["\u0000ÿa", "a", "a", "a", ""]);
        for (const bad of ["a", "ab=", "=", "abc==", "a-b_", "ab==="]) is([bad, fails(() => atob(bad))], [bad, "InvalidCharacterError"]);
        try { btoa("가"); } catch (error) { is([error.name, error.code], ["InvalidCharacterError", 5]); }
        "##,
    );
}

#[test]
fn changed_built_ins_break_nothing() {
    let mut host = Host::start(
        r##"
        const boom = () => { throw new Error("changed"); };
        const TypedArray = Object.getPrototypeOf(Uint8Array);
        const all = [];
        for (const type of [Array, String, Map, Set, WeakMap, RegExp, Uint8Array, TypedArray, ArrayBuffer, DataView, Headers, URLSearchParams, Request, Response])
            for (const key of Reflect.ownKeys(type.prototype)) all.push([type.prototype, key]);
        for (const holder of [JSON, Reflect, Math, Object, Promise, Number, Array]) for (const key of Reflect.ownKeys(holder)) all.push([holder, key]);
        for (const key of ["catch", "finally"]) all.push([Promise.prototype, key]);
        for (const key of ["Array", "Uint8Array", "ArrayBuffer", "Headers", "Request", "Response", "URL", "URLSearchParams", "AbortSignal", "setTimeout",
            "clearTimeout", "TypeError", "RangeError", "Error", "Promise", "WeakMap", "JSON", "String"]) all.push([globalThis, key]);
        const { getOwnPropertyDescriptor } = Object;
        const names = { Headers, URLSearchParams, URL, Request, AbortController, AbortSignal, TextEncoder, TextDecoder };
        const [get, toString] = [Headers.prototype.get, URLSearchParams.prototype.toString];
        const [text, bytes, clone] = [Response.prototype.text, Response.prototype.bytes, Response.prototype.clone];
        const run = Function.prototype.call.bind(Function.prototype.call);
        for (let i = 0; i < all.length; i++) {
            const { writable, get } = getOwnPropertyDescriptor(all[i][0], all[i][1]);
            if (writable && !get && all[i][1] !== "length") all[i][0][all[i][1]] = boom;
        }

        const query = new names.URLSearchParams({ b: "2", a: "1 " });
        const url = new names.URL("https://a.test/");
        url.searchParams.size;
        url.search = run(toString, query);
        const controller = new names.AbortController();
        const init = { method: "POST", headers: { "x-a": "1" }, body: new names.TextEncoder().encode("ab"), signal: controller.signal };
        const response = await fetch(new names.Request(url, init));
        const copy = run(clone, response);
        const wrong = [];
        try { new names.Headers({ "a b": "1" }); } catch (e) { wrong[0] = e.name; }
        try { await fetch("no"); } catch (e) { wrong[1] = e.name; }
        const aborted = fetch(url, { signal: controller.signal });
        controller.abort();
        try { await aborted; } catch (e) { wrong[2] = e.name; }
        return {
            url: url.href, wrong, text: await run(text, response), first: (await run(bytes, copy))[0], header: run(get, response.headers, "X-A"),
            decoded: new names.TextDecoder().decode(new names.TextEncoder().encode("가")), base64: atob(btoa("a")),
        };
        "##,
    );
    let (id, _, params) = host.request();
    assert_eq!((&params["url"], &params["body"]), (&json!("https://a.test/?b=2&a=1+"), &json!({ "base64": "YWI=" })));
    let mut answer = page(json!({ "base64": "Y2Q=" }));
    answer["headers"] = json!([["x-a", "1"], ["X-A", "2"]]);
    host.answer(id, Ok(answer));
    let (id, method, params) = host.request();
    assert_eq!(method, "http.fetch");
    let (abort, method, aborted) = host.request();
    assert_eq!((method.as_str(), &aborted["id"]), ("http.abort", &params["id"]));
    host.answer(abort, Ok(Value::Null));
    host.answer(id, Err("취소했어요."));
    let expected = json!({
        "url": "https://a.test/?b=2&a=1+", "wrong": ["TypeError", "TypeError", "AbortError"], "text": "cd", "first": 99, "header": "1, 2",
        "decoded": "가", "base64": "a",
    });
    assert_eq!(host.result(), expected);
}

const LARGE: usize = 5 * 1024 * 1024;

#[test]
fn texts_of_five_megabytes_stay_within_the_limits() {
    let mut host = Host::start(
        r##"
        const lengths = [];
        // Quotes and line breaks double in JSON, control characters grow sixfold.
        for (const unit of ["가나😀 ab", '"\n', "\u0001"]) {
            const body = unit.repeat(Math.floor(5 * 1024 * 1024 / new TextEncoder().encode(unit).length));
            const text = await (await fetch("https://a.test", { method: "POST", body })).text();
            lengths.push([text.length, text === body]);
        }
        return lengths;
        "##,
    );
    for text in ["가나😀 ab".repeat(LARGE / 13), "\"\n".repeat(LARGE / 2), "\u{1}".repeat(LARGE)] {
        let (id, _, params) = host.request();
        let sent = params["body"]["base64"].as_str().unwrap();
        assert_eq!(sent.len(), text.len().div_ceil(3) * 4);
        // As text, only the first fits a message.
        let body = if text.starts_with('가') { json!({ "text": text }) } else { json!({ "base64": sent }) };
        host.answer(id, Ok(page(body)));
    }
    assert_eq!(host.result(), json!([[LARGE / 13 * 7, true], [LARGE, true], [LARGE, true]]));
}

#[test]
fn bytes_of_five_megabytes_stay_within_the_limits() {
    let mut host = Host::start(
        r##"
        const send = (body) => fetch("https://a.test", { method: "POST", body });
        const error = await send(new Uint8Array(7 * 1024 * 1024)).catch((e) => [e.name, e.message]);
        const back = await (await send(new Uint8Array(5 * 1024 * 1024).fill(255))).bytes();
        return [error, back.length, back[0], back.at(-1)];
        "##,
    );
    let (id, _, params) = host.request();
    host.answer(id, Ok(page(params["body"].clone())));
    assert_eq!(host.result(), json!([["TypeError", "요청이 너무 커요."], LARGE, 255, 255]));
}

#[test]
fn many_large_answers_are_freed_even_if_nobody_reads_them() {
    let mut host = Host::start(
        r##"
        const { signal } = new AbortController();
        for (let i = 0; i < 15; i++) await fetch("https://a.test", { signal });
        const rows = await (await fetch("https://a.test")).json();
        return [rows.length, rows[1].name];
        "##,
    );
    let row = r#"{"id":1,"name":"abcdefghijklmnopqrstuvwxyz"}"#;
    let text = format!("[{}]", vec![row; 100_000].join(","));
    for _ in 0..16 {
        let (id, ..) = host.request();
        host.answer(id, Ok(page(json!({ "text": text }))));
    }
    assert_eq!(host.result(), json!([100_000, "abcdefghijklmnopqrstuvwxyz"]));
}

#[test]
fn large_conversions_stay_within_the_limits() {
    check(
        r##"
        const encoder = new TextEncoder(), decoder = new TextDecoder();
        is(decoder.decode(encoder.encode("é\ud800".repeat(1000000))) === "é\ufffd".repeat(1000000), true);
        is(atob(btoa("ÿ".repeat(5000000))) === "ÿ".repeat(5000000), true);
        is(decoder.decode(new Uint8Array(5000000).fill(255)).length, 5000000);
        is(new URLSearchParams("a=" + "가".repeat(1000000)).get("a").length, 1000000);
        "##,
    );
}

#[test]
fn secrets_ask_what_the_contract_says() {
    let mut host = Host::start(
        r##"
        const { secrets } = baton;
        const answers = [
            await secrets.ask({ name: "token" }),
            await secrets.ask({ name: "token", title: "GitHub 토큰", origin: "https://api.github.com" }),
            await secrets.set("token", "abc"),
            await secrets.set("token", "abc", { origin: "https://a.test" }),
            await secrets.has("token"),
            await secrets.delete("token"),
            await secrets.keys(),
            await secrets.get("token"),
        ];
        const wrong = [() => secrets.ask(), () => secrets.ask("token"), () => secrets.ask({ name: "a", origin: 1 }), () => secrets.ask({ name: "a", title: 1 }),
            () => secrets.set("a"), () => secrets.set("a", 1), () => secrets.set("a", "b", "https://a.test"), () => secrets.has(), () => secrets.delete(1), () => secrets.get(null)];
        const names = [];
        for (const run of wrong) await run().then(() => names.push("sent"), (e) => names.push(e.name));
        return [answers, new Set(names).size, names[0]];
        "##,
    );
    let name = || json!({ "name": "token" });
    for (method, params, answer) in [
        ("secrets.ask", json!({ "name": "token", "title": null, "origin": null }), json!(false)),
        ("secrets.ask", json!({ "name": "token", "title": "GitHub 토큰", "origin": "https://api.github.com" }), json!(true)),
        ("secrets.set", json!({ "name": "token", "value": "abc", "origin": null }), Value::Null),
        ("secrets.set", json!({ "name": "token", "value": "abc", "origin": "https://a.test" }), Value::Null),
        ("secrets.has", name(), json!(true)),
        ("secrets.delete", name(), Value::Null),
        ("secrets.keys", json!({}), json!(["token"])),
        ("secrets.get", name(), json!("abc")),
    ] {
        let (id, asked, sent) = host.request();
        assert_eq!((asked.as_str(), sent), (method, params));
        host.answer(id, Ok(answer));
    }
    assert_eq!(host.result(), json!([[false, true, null, null, true, null, ["token"], "abc"], 1, "TypeError"]));
}
