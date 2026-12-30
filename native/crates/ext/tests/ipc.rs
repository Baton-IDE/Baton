//! `baton.ipc` of the real helper process, and the guide's Discord example. The test answers for Baton: nothing here
//! connects to any app.

mod common;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use baton_ext::protocol::{Call, ToApp, ToHost};
use common::Host;
use serde_json::{Value, json};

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

fn chunk(bytes: &[u8]) -> Value {
    json!({ "base64": STANDARD.encode(bytes) })
}

fn bytes(params: &Value) -> Vec<u8> {
    STANDARD.decode(params["base64"].as_str().unwrap()).unwrap()
}

#[test]
fn a_connection_is_a_socket_without_tls() {
    let mut host = Host::start(
        r##"
        const { ipc } = baton;
        const app = await ipc.connect("discord");
        await ipc.connect("discord", { timeout: 1500.7, signal: null });
        await ipc.connect("unknown", null);
        await app.write("hi");
        const got = [...await app.read()];
        await app.end();
        const last = await app.read();
        const shape = [Object.isFrozen(ipc), Object.keys(ipc), Object.isFrozen(app), Object.keys(app), "startTls" in app];
        const closed = [app.closed, app.close(), app.closed];
        return [got, last, shape, closed];
        "##,
    );
    let mut numbers = Vec::new();
    // Which names there are is for Baton to say.
    for (app, timeout) in [("discord", Value::Null), ("discord", json!(1500)), ("unknown", Value::Null)] {
        let mut params = accept(&mut host, "ipc.connect");
        numbers.push(params.as_object_mut().unwrap().remove("id").unwrap().as_u64().unwrap());
        assert_eq!(params, json!({ "app": app, "timeout": timeout }));
    }
    assert!(numbers.windows(2).all(|pair| pair[0] < pair[1]), "{numbers:?}");
    let id = numbers[0];
    assert_eq!(accept(&mut host, "socket.write"), json!({ "id": id, "base64": STANDARD.encode("hi") }));
    let (read, params) = expect(&host, "socket.read");
    assert_eq!(params, json!({ "id": id }));
    host.answer(read, Ok(chunk(&[1, 255])));
    assert_eq!(accept(&mut host, "socket.end"), json!({ "id": id }));
    assert_eq!(accept(&mut host, "socket.read"), json!({ "id": id }));
    assert_eq!(accept(&mut host, "socket.close"), json!({ "id": id }));
    let shape = json!([true, ["connect"], true, ["read", "write", "end", "close", "closed"], false]);
    assert_eq!(host.result(), json!([[1, 255], null, shape, [false, null, true]]));
}

#[test]
fn wrong_arguments_reject_and_send_nothing() {
    let host = Host::start(
        r##"
        const cases = [
            [], [undefined], [null], [""], [1], [["discord"]], [{ app: "discord" }],
            ["discord", 1], ["discord", "soon"], ["discord", { timeout: "1" }], ["discord", { timeout: -1 }],
            ["discord", { timeout: Infinity }], ["discord", { signal: {} }],
        ];
        const wrong = [];
        for (const args of cases) {
            const ended = await baton.ipc.connect(...args).then(() => "done", (e) => e.name);
            if (ended !== "TypeError") wrong.push([args, ended]);
        }
        return wrong;
        "##,
    );
    assert_eq!(host.result(), json!([]));
}

#[test]
fn an_error_is_passed_on_and_abort_rejects_at_once() {
    let mut host = Host::start(
        r##"
        const get = (signal) => baton.ipc.connect("discord", { signal }).then(() => "connected", (e) => e.message ?? e);
        const seen = [await get(), await get(AbortSignal.abort("early"))];
        const controller = new AbortController();
        const pending = get(controller.signal);
        controller.abort("late");
        seen.push(await pending);
        await baton.ui.toast("aborted");
        return seen;
        "##,
    );
    let (id, _) = expect(&host, "ipc.connect");
    host.answer(id, Err("Discord isn't running."));
    let (connect, params) = expect(&host, "ipc.connect");
    assert_eq!(accept(&mut host, "socket.close"), json!({ "id": params["id"] }));
    // The script goes on before the connection is answered.
    accept(&mut host, "ui.toast");
    host.answer(connect, Ok(Value::Null));
    assert_eq!(host.result(), json!(["Discord isn't running.", "early", "late"]));
}

#[test]
fn sockets_and_connections_share_the_limit_and_the_numbers() {
    let mut host = Host::start(
        r##"
        const socket = () => baton.socket.connect({ host: "a.test", port: 1 });
        const app = () => baton.ipc.connect("discord");
        const why = (promise) => promise.then(() => "done", (e) => e.message);
        const open = await Promise.all(Array.from({ length: 16 }, (_, i) => (i % 2 ? app() : socket())));
        const full = [await why(socket()), await why(app())];
        open[1].close();
        const room = await why(socket());
        return [full, room, await why(app())];
        "##,
    );
    let mut numbers = Vec::new();
    for i in 0..16 {
        let method = if i % 2 == 1 { "ipc.connect" } else { "socket.connect" };
        numbers.push(accept(&mut host, method)["id"].as_u64().unwrap());
    }
    assert!(numbers.windows(2).all(|pair| pair[0] < pair[1]), "{numbers:?}");
    accept(&mut host, "socket.close");
    accept(&mut host, "socket.connect");
    let full = "Up to 16 sockets can be open at a time.";
    assert_eq!(host.result(), json!([[full, full], "done", full]));
}

const GUIDE: &str = include_str!("../GUIDE.md");

/// The script of the guide's Discord example.
fn example() -> &'static str {
    let section = &GUIDE[GUIDE.find("### Example: Discord activity status").expect("the example")..];
    // The manifest's block comes first, and `json` starts with `js` too.
    let script = section.split("```js").find(|part| part.starts_with(['\r', '\n'])).expect("its script");
    &script[..script.find("```").unwrap()]
}

/// A frame of Discord's RPC.
fn frame(op: u32, body: &str) -> Vec<u8> {
    let mut all = [op.to_le_bytes(), (body.len() as u32).to_le_bytes()].concat();
    all.extend_from_slice(body.as_bytes());
    all
}

#[test]
fn the_guides_reader_puts_split_and_joined_frames_together() {
    let script = example();
    let reader = &script[script.find("const MAX_BODY").unwrap()..script.find("const send =").unwrap()];
    let mut host = Host::start(&format!(
        r##"{reader}
        const app = await baton.ipc.connect("discord");
        await app.write(frame(1, new TextEncoder().encode("가")));
        const got = [];
        try {{
            for await (const {{ op, body }} of frames(app)) got.push([op, new TextDecoder().decode(body)]);
        }} catch (error) {{
            got.push(error.message);
        }}
        return [got, app.closed];
        "##
    ));
    accept(&mut host, "ipc.connect");
    assert_eq!(bytes(&accept(&mut host, "socket.write")), frame(1, "가"));
    let all = [frame(1, "{\"name\":\"한글\"}"), frame(3, ""), frame(2, "끝")].concat();
    // Within the first header, within a character, and two ends with a beginning in one piece.
    let within = frame(1, "{\"name\":\"").len() + 1;
    let mut pieces =
        vec![all[..3].to_vec(), all[3..within].to_vec(), all[within..all.len() - 2].to_vec(), all[all.len() - 2..].to_vec()];
    // A length that nobody should wait for.
    pieces.push([1u32.to_le_bytes(), (64 * 1024 + 1u32).to_le_bytes()].concat());
    for piece in pieces {
        let (id, _) = expect(&host, "socket.read");
        host.answer(id, Ok(chunk(&piece)));
    }
    accept(&mut host, "socket.close");
    let got = json!([[1, "{\"name\":\"한글\"}"], [3, ""], [2, "끝"], "Discord's answer is too big."]);
    assert_eq!(host.result(), json!([got, true]));
}

/// The next request of the example, past the replies to commands; a log would be a failure of it.
fn asked(host: &Host, method: &str) -> (u64, Value) {
    loop {
        match host.next() {
            ToApp::Request { id, method: asked, params, .. } => {
                assert_eq!(asked, method, "{params}");
                return (id, params);
            }
            ToApp::Reply { result, .. } => assert!(result.is_ok(), "{result:?}"),
            other => panic!("expected {method}: {other:?}"),
        }
    }
}

fn done(host: &mut Host, method: &str) -> Value {
    let (id, params) = asked(host, method);
    host.answer(id, Ok(Value::Null));
    params
}

fn choose(host: &mut Host, id: u64, on: bool) {
    let values = serde_json::from_value(json!({ "share": on, "showFile": on })).unwrap();
    let call = Call::Command { command: "choose".into(), args: Value::Null, values, selections: Default::default(), edit: None };
    host.send(&ToHost::Call { id, ext: "web".into(), call });
    assert_eq!(done(host, "storage.set")["value"], on);
    assert_eq!(done(host, "storage.set")["value"], on);
}

/// What a `socket.write` of the example says.
fn message(params: &Value) -> (u32, Value) {
    let all = bytes(params);
    let op = u32::from_le_bytes(all[..4].try_into().unwrap());
    assert_eq!(u32::from_le_bytes(all[4..8].try_into().unwrap()) as usize, all.len() - 8);
    (op, serde_json::from_slice(&all[8..]).unwrap())
}

#[test]
fn the_guides_example_shows_and_clears_the_activity() {
    let mut host = Host::start(example());
    done(&mut host, "storage.get");
    done(&mut host, "storage.get");
    let (id, _) = asked(&host, "editor.active");
    host.answer(id, Ok(json!({ "path": "src/main.rs", "language": "rust" })));

    choose(&mut host, 2, true);
    done(&mut host, "ipc.connect");
    let (op, hello) = message(&done(&mut host, "socket.write"));
    assert_eq!((op, hello), (0, json!({ "v": 1, "client_id": "123456789012345678" })));
    let (read, _) = asked(&host, "socket.read");
    host.answer(read, Ok(chunk(&frame(1, r#"{"cmd":"DISPATCH","evt":"READY","data":{}}"#))));
    let (read, _) = asked(&host, "socket.read");
    let (op, shown) = message(&done(&mut host, "socket.write"));
    assert_eq!((op, &shown["cmd"]), (1, &json!("SET_ACTIVITY")));
    assert_eq!(shown["args"]["activity"]["state"], "main.rs");
    assert!(shown["args"]["activity"]["timestamps"]["start"].is_u64(), "{shown}");

    host.answer(read, Ok(chunk(&frame(3, r#"{"n":1}"#))));
    let (op, pong) = message(&done(&mut host, "socket.write"));
    assert_eq!((op, pong), (4, json!({ "n": 1 })));
    asked(&host, "socket.read");

    choose(&mut host, 3, false);
    let (op, cleared) = message(&done(&mut host, "socket.write"));
    assert_eq!((op, &cleared["args"]), (1, &json!({ "pid": 1 })));
    done(&mut host, "socket.close");
}
