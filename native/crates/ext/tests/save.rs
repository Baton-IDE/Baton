//! `baton.files.saveAs` of the real helper process: what is asked of Baton, and what a script gets.

mod common;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use common::Host;
use serde_json::{Value, json};

const HELPERS: &str = r##"
const why = (promise) => promise.then(() => "done", (e) => `${e.name}: ${e.message}`);
"##;

const MB: usize = 1024 * 1024;

fn start(body: &str) -> Host {
    Host::start(&format!("{HELPERS}{body}"))
}

fn expect(host: &Host, method: &str) -> (u64, Value) {
    let (id, asked, params) = host.request();
    assert_eq!(asked, method, "{params}");
    (id, params)
}

fn accept(host: &mut Host, method: &str, reply: Value) -> Value {
    let (id, params) = expect(host, method);
    host.answer(id, Ok(reply));
    params
}

fn bytes(params: &Value) -> Vec<u8> {
    STANDARD.decode(params["base64"].as_str().unwrap()).unwrap()
}

#[test]
fn save_as_sends_what_the_contract_says() {
    let mut host = start(
        r##"
        const canceled = await baton.files.saveAs({ name: "nope.csv" });
        const file = await baton.files.saveAs({ name: "report\ud800.csv" });
        await file.write("가\ud800");
        await file.write(new Uint8Array([9, 0, 255, 9]).subarray(1, 3));
        await file.write(new Uint16Array([1]).buffer);
        await file.write(new DataView(new Uint8Array([7, 8, 9]).buffer, 1));
        const beforeClose = file.closed;
        await file.close();
        const afterClose = file.closed;
        // abort after close is a safe no-op; further writes/close reject.
        await file.abort();
        const late = [await why(file.write("x")), await why(file.close())];
        const shape = [Object.isFrozen(file), Object.keys(file)];
        return [canceled, file.name, beforeClose, afterClose, late, shape];
        "##,
    );
    let p1 = accept(&mut host, "files.saveAs", Value::Null);
    assert_eq!(p1["name"], "nope.csv");
    let p2 = accept(&mut host, "files.saveAs", json!({ "name": "chosen.csv" }));
    assert_eq!(p2["name"], "report\u{FFFD}.csv");
    let id = p2["id"].as_u64().unwrap();
    assert!(id > p1["id"].as_u64().unwrap());

    for sent in ["가\u{FFFD}".as_bytes(), &[0, 255], &[1, 0], &[8, 9]] {
        assert_eq!(accept(&mut host, "files.saveWrite", Value::Null), json!({ "id": id, "base64": STANDARD.encode(sent) }));
    }
    assert_eq!(accept(&mut host, "files.saveClose", Value::Null), json!({ "id": id }));
    let expected = json!([
        null,
        "chosen.csv",
        false,
        true,
        ["Error: The file is already closed.", "Error: The file is already closed."],
        [true, ["name", "write", "close", "abort", "closed"]],
    ]);
    assert_eq!(host.result(), expected);
}

#[test]
fn wrong_arguments_reject_and_send_nothing() {
    let mut host = start(
        r##"
        const wrong = [];
        for (const opts of [undefined, null, "a.csv", {}, { name: "" }, { name: 1 }]) {
            const ended = await why(baton.files.saveAs(opts));
            if (!ended.startsWith("TypeError: ")) wrong.push([opts, ended]);
        }
        const file = await baton.files.saveAs({ name: "a.csv" });
        for (const data of [undefined, null, 1, {}, [1]]) {
            wrong.push((await why(file.write(data))).split(":")[0]);
        }
        await file.abort();
        return wrong;
        "##,
    );
    accept(&mut host, "files.saveAs", json!({ "name": "a.csv" }));
    accept(&mut host, "files.saveAbort", Value::Null);
    assert_eq!(host.result(), json!(vec!["TypeError"; 5]));
}

#[test]
fn writes_split_multi_mb_binary_and_text_in_order() {
    let mut host = start(
        r##"
        const file = await baton.files.saveAs({ name: "big.bin" });
        const bin = new Uint8Array(2 * 1024 * 1024 + 3);
        for (let i = 0; i < 251; i++) bin[i] = i;
        for (let n = 251; n < bin.length; n *= 2) bin.copyWithin(n, 0, n);
        const bigText = "가".repeat(450_000); // 1.35 MB in UTF-8
        const done = [];
        const all = [
            file.write(bin).then(() => done.push("bin")),
            file.write("").then(() => done.push("empty")),
            file.write(bigText).then(() => done.push("text")),
            file.close().then(() => done.push("close")),
        ];
        // Buffer is copied immediately on write().
        bin.fill(0);
        const late = await why(file.write("late"));
        await Promise.all(all);
        return [late, done];
        "##,
    );
    accept(&mut host, "files.saveAs", json!({ "name": "big.bin" }));
    let bin: Vec<u8> = (0..2 * MB + 3).map(|i| (i % 251) as u8).collect();
    for piece in bin.chunks(MB) {
        assert_eq!(bytes(&accept(&mut host, "files.saveWrite", Value::Null)), piece);
    }
    let text = "가".repeat(450_000);
    for piece in text.as_bytes().chunks(MB) {
        assert_eq!(bytes(&accept(&mut host, "files.saveWrite", Value::Null)), piece);
    }
    accept(&mut host, "files.saveClose", Value::Null);
    assert_eq!(host.result(), json!(["Error: The file is already closed.", ["bin", "empty", "text", "close"]]));
}

#[test]
fn failed_write_poisons_later_writes_and_close_while_abort_succeeds() {
    let mut host = start(
        r##"
        const file = await baton.files.saveAs({ name: "fail.csv" });
        const queued = [file.write(new Uint8Array(2 * 1024 * 1024)), file.write("more"), file.close()].map(why);
        const ended = await Promise.all(queued);
        const later = await Promise.all([file.write("x"), file.close()].map(why));
        await file.abort();
        await file.abort();
        return [ended, later, file.closed];
        "##,
    );
    accept(&mut host, "files.saveAs", json!({ "name": "fail.csv" }));
    accept(&mut host, "files.saveWrite", Value::Null);
    let (id, _) = expect(&host, "files.saveWrite");
    host.answer(id, Err("A saved file can be up to 4 GB."));
    let err = "Error: A saved file can be up to 4 GB.";
    assert_eq!(host.result(), json!([[err, err, err], [err, err], true]));
}

#[test]
fn limit_of_four_and_tampered_globals() {
    let mut host = start(
        r##"
        Array.prototype.push = () => { throw new Error("push"); };
        Array.prototype.shift = () => { throw new Error("shift"); };
        Object.prototype.toJSON = () => "tampered";
        const files = [];
        for (let i = 0; i < 4; i++) {
            files[i] = await baton.files.saveAs({ name: `f${i}.csv` });
        }
        const fifth = await why(baton.files.saveAs({ name: "f4.csv" }));
        await files[0].abort();
        await files[0].abort();
        const sixth = await baton.files.saveAs({ name: "f5.csv" });
        await sixth.write("ok");
        await sixth.close();
        for (let i = 1; i < 4; i++) await files[i].abort();
        delete Object.prototype.toJSON;
        return [fifth, sixth.name, sixth.closed];
        "##,
    );
    for i in 0..4 {
        accept(&mut host, "files.saveAs", json!({ "name": format!("f{i}.csv") }));
    }
    accept(&mut host, "files.saveAbort", Value::Null);
    accept(&mut host, "files.saveAs", json!({ "name": "f5.csv" }));
    assert_eq!(bytes(&accept(&mut host, "files.saveWrite", Value::Null)), b"ok");
    accept(&mut host, "files.saveClose", Value::Null);
    for _ in 1..4 {
        accept(&mut host, "files.saveAbort", Value::Null);
    }
    assert_eq!(host.result(), json!(["Error: Up to 4 files can be saved at a time.", "f5.csv", true]));
}
