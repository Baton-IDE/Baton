//! End-to-end integration tests for [`baton_bridge::Backend::extensions`] running the real
//! QuickJS helper via `current_exe() --extension-host` (identical to `native/src/main.rs`).

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use baton_bridge::{Answer, Ask, Backend, Dirs, ExtEvent};
use baton_ext::protocol::Call;
use serde_json::json;

/// Where each helper adds its process id. It starts in the system's temp folder but without the variables that name it
/// (on Windows `temp_dir()` is another folder there), so it goes by its current folder.
fn pid_file_path() -> PathBuf {
    pid_file_in(&std::env::temp_dir())
}

fn pid_file_in(dir: &Path) -> PathBuf {
    let exe = std::env::current_exe().unwrap_or_default();
    let mut hash: u64 = 14695981039346656037;
    for b in exe.to_string_lossy().as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(1099511628211);
    }
    dir.join(format!("baton-ext-bridge-host-{hash:016x}.pid"))
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--extension-host") {
        let path = pid_file_in(&std::env::current_dir().unwrap_or_default());
        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(file, "{}", std::process::id());
        }
        baton_ext::host::install_language();
        baton_ext::host::run();
    }

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    rt.block_on(async {
        test_storage_ui_and_disabled_refusal().await;
        test_process_killed_emits_stopped_and_restarts().await;
        test_files_and_events_with_permission().await;
        test_language_of_the_helper().await;
        test_settings_of_a_script().await;
        test_completion_and_closed_tabs().await;
        test_windows_are_apart_but_share_what_is_saved().await;
        test_windows_share_the_key_the_passwords_and_the_origins().await;
        test_save_as_end_to_end().await;
        test_sqlite_end_to_end().await;
    });

    let _ = std::fs::remove_file(pid_file_path());
    println!("ext_bridge integration tests: all passed");
}

async fn test_save_as_end_to_end() {
    let tmp = TempDir::new("save-as");
    let dirs = tmp.dirs();
    let out_dir = tmp.0.join("exports");
    std::fs::create_dir_all(&out_dir).unwrap();
    let csv_path = out_dir.join("chosen.csv");
    let abort_path = out_dir.join("keep.csv");
    std::fs::write(&abort_path, "old-content").unwrap();

    // No permissions in manifest: saveAs requires none.
    let script = r#"
        baton.commands.on("export", async () => {
            const canceled = await baton.files.saveAs({ name: "skip.csv" });
            const file = await baton.files.saveAs({ name: "report.csv" });
            if (!file) return { canceled };
            await file.write("id,label\n");
            await file.write("가".repeat(400_000)); // > 1 MB UTF-8 text
            await file.write(new Uint8Array([10, 49, 44, 111, 107, 10]));
            await file.close();
            return { canceled, name: file.name, closed: file.closed };
        });
        baton.commands.on("abortExport", async () => {
            const file = await baton.files.saveAs({ name: "keep.csv" });
            await file.write("should-vanish");
            await file.abort();
            await file.abort();
            return { closed: file.closed };
        });
        baton.commands.on("leaveOpen", async () => {
            const file = await baton.files.saveAs({ name: "keep.csv" });
            await file.write("unfinished");
            return { name: file.name };
        });
    "#;
    install_code_ext(&dirs.data, "saver", script);

    let (backend, _events) = Backend::start(dirs, "0.3.7").unwrap();
    let (ext, rx) = backend.extensions();
    ext.start("saver".into(), "main.js".into(), None).await.unwrap();
    assert_eq!(recv_event(&rx).await, ExtEvent::Started { ext: "saver".into() });

    let cmd = |name: &str| Call::Command {
        command: name.into(),
        args: json!(null),
        values: Default::default(),
        selections: Default::default(), edit: None
    };

    // 1. Cancel + multi-chunk (>1 MB text + binary) save.
    let call_fut = ext.call("saver", cmd("export"));
    let (ext_c, rx_c, csv_c) = (ext.clone(), rx.clone(), csv_path.clone());
    let responder = tokio::spawn(async move {
        let ExtEvent::Ask { id, ask: Ask::SaveFile { name }, .. } = recv_event(&rx_c).await else { panic!("expected Ask::SaveFile") };
        assert_eq!(name, "skip.csv");
        ext_c.answer(id, Answer::Deny);

        let ExtEvent::Ask { id, ask: Ask::SaveFile { name }, .. } = recv_event(&rx_c).await else { panic!("expected Ask::SaveFile") };
        assert_eq!(name, "report.csv");
        ext_c.answer(id, Answer::Path(csv_c));
    });
    let res = call_fut.await.unwrap();
    responder.await.unwrap();
    assert_eq!(res, json!({ "canceled": null, "name": "chosen.csv", "closed": true }));
    let expected = format!("id,label\n{}\n1,ok\n", "가".repeat(400_000));
    assert_eq!(std::fs::read_to_string(&csv_path).unwrap(), expected);

    // 2. Abort keeps existing file and leaves no temp files.
    let call_fut = ext.call("saver", cmd("abortExport"));
    let (ext_c, rx_c, abort_c) = (ext.clone(), rx.clone(), abort_path.clone());
    let responder = tokio::spawn(async move {
        let ExtEvent::Ask { id, ask: Ask::SaveFile { .. }, .. } = recv_event(&rx_c).await else { panic!() };
        ext_c.answer(id, Answer::Path(abort_c));
    });
    assert_eq!(call_fut.await.unwrap(), json!({ "closed": true }));
    responder.await.unwrap();
    assert_eq!(std::fs::read_to_string(&abort_path).unwrap(), "old-content");

    // 3. Stopping the extension while a save is open removes its temp file.
    let call_fut = ext.call("saver", cmd("leaveOpen"));
    let (ext_c, rx_c, abort_c) = (ext.clone(), rx.clone(), abort_path.clone());
    let responder = tokio::spawn(async move {
        let ExtEvent::Ask { id, ask: Ask::SaveFile { .. }, .. } = recv_event(&rx_c).await else { panic!() };
        ext_c.answer(id, Answer::Path(abort_c));
    });
    call_fut.await.unwrap();
    responder.await.unwrap();
    ext.stop("saver");

    for _ in 0..100 {
        let has_tmp = std::fs::read_dir(&out_dir)
            .unwrap()
            .filter_map(Result::ok)
            .any(|e| e.file_name().to_string_lossy().starts_with(".baton-tmp-"));
        if !has_tmp {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let leftovers: Vec<_> = std::fs::read_dir(&out_dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with(".baton-tmp-"))
        .collect();
    assert!(leftovers.is_empty(), "leftover temp files after stop: {leftovers:?}");
    assert_eq!(std::fs::read_to_string(&abort_path).unwrap(), "old-content");

    backend.shutdown();
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("baton-ext-bridge-{name}-{}-{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn dirs(&self) -> Dirs {
        Dirs { config: self.0.join("config"), data: self.0.join("data") }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn install_code_ext(data_dir: &Path, id: &str, script: &str) {
    let dir = data_dir.join("extensions").join(id);
    std::fs::create_dir_all(&dir).unwrap();
    let manifest = json!({
        "id": id,
        "name": id,
        "version": "1.0.0",
        "contributes": {
            "code": { "api": 1, "main": "main.js" },
            "views": [{ "id": "main", "title": "Main" }],
            "commands": [{ "id": "run", "title": "Run" }],
        }
    });
    std::fs::write(dir.join("extension.json"), manifest.to_string()).unwrap();
    std::fs::write(dir.join("main.js"), script).unwrap();
}

#[cfg(unix)]
fn kill_pid(pid: u32) {
    unsafe {
        libc::kill(pid as libc::pid_t, libc::SIGKILL);
    }
}

#[cfg(windows)]
fn kill_pid(pid: u32) {
    use std::process::{Command, Stdio};
    let _ = Command::new("taskkill")
        .args(["/F", "/PID", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

async fn test_files_and_events_with_permission() {
    let tmp = TempDir::new("permission");
    let dirs = tmp.dirs();
    let script = r#"
        let changes = 0, editor = [];
        baton.files.onChange(() => { changes += 1; });
        baton.editor.onChange((file) => editor.push(file));
        const fails = (promise) => promise.then(() => "ok", (e) => e.message);
        baton.commands.on("files", async () => {
            const paths = await baton.files.list();
            const texts = await Promise.all(paths.map((path) => baton.files.read(path)));
            await baton.files.write("out/list.md", paths.join("\n"));
            return {
                count: paths.length,
                same: texts.every((text, i) => text === "TODO " + paths[i]),
                hits: await baton.files.search({ query: "TODO src/7." }),
                env: await fails(baton.files.read(".env")),
                other: await fails(baton.files.read("out/list.md")),
                agents: await fails(baton.files.write("AGENTS.md", "x")),
                git: await fails(baton.git.status()),
                history: await fails(baton.history.list()),
            };
        });
        baton.commands.on("events", () => ({ changes, editor }));
    "#;
    install_code_ext(&dirs.data, "perm", script);
    let manifest_path = dirs.data.join("extensions/perm/extension.json");
    let mut manifest: serde_json::Value = serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
    let asked = json!({ "files.read": ["src/**", ".env"], "files.write": ["**"], "git.read": true, "editor.active": true });
    manifest["contributes"]["code"]["permissions"] = asked.clone();
    std::fs::write(&manifest_path, manifest.to_string()).unwrap();

    let folder = tmp.0.join("project");
    std::fs::create_dir_all(folder.join("src")).unwrap();
    for i in 0..300 {
        std::fs::write(folder.join(format!("src/{i}.txt")), format!("TODO src/{i}.txt")).unwrap();
    }
    std::fs::write(folder.join(".env"), "SECRET").unwrap();

    let (backend, _events) = Backend::start(dirs.clone(), "0.0.1-test").unwrap();
    // All but `git.read` is granted; `history.read` isn't even asked for.
    let mut granted = asked.as_object().unwrap().clone();
    granted.remove("git.read");
    let granted = baton_ext::permissions::Permissions::read_granted(&granted);
    backend.admin().enable_extension("perm".into(), true).await.unwrap();
    backend.admin().grant_extension("perm".into(), &granted).await.unwrap();

    let (ext, _rx) = backend.extensions();
    ext.start("perm".into(), "main.js".into(), Some(folder.to_string_lossy().into_owned())).await.unwrap();
    let command = |name: &str| Call::Command { command: name.into(), args: json!(null), values: Default::default(), selections: Default::default(), edit: None };
    let got = ext.call("perm", command("files")).await.unwrap();
    assert_eq!((&got["count"], &got["same"]), (&json!(300), &json!(true)));
    assert_eq!(got["hits"], json!([{ "path": "src/7.txt", "line": 1, "text": "TODO src/7.txt" }]));
    for (what, error) in [
        ("env", "file is protected"),
        ("other", "path isn't allowed"),
        ("agents", "file is protected"),
        ("git", "git.read permission is required"),
        ("history", "history.read permission is required"),
    ] {
        assert!(got[what].as_str().unwrap().contains(error), "{what}: {}", got[what]);
    }
    assert!(folder.join("out/list.md").exists() && !folder.join("AGENTS.md").exists());

    let file = json!({ "path": "src/1.txt", "language": null });
    ext.event("files.changed", json!(null));
    ext.event("editor.changed", file.clone());
    assert_eq!(ext.call("perm", command("events")).await.unwrap(), json!({ "changes": 1, "editor": [file] }));

    backend.shutdown();
}

async fn test_language_of_the_helper() {
    let tmp = TempDir::new("language");
    let dirs = tmp.dirs();
    install_code_ext(&dirs.data, "lang", r#"baton.commands.on("run", () => baton.language);"#);
    let pack = tmp.0.join("ko.json");
    for (file, language) in [(Some(r#"{ "language": "ko", "texts": {} }"#), "ko"), (Some("{"), "en"), (None, "en")] {
        let _ = std::fs::remove_file(&pack);
        if let Some(file) = file {
            std::fs::write(&pack, file).unwrap();
        }
        let (backend, _events) = Backend::start(dirs.clone(), "0.0.1-test").unwrap();
        let (ext, _rx) = backend.extensions();
        ext.set_language_pack(pack.clone());
        ext.start("lang".into(), "main.js".into(), None).await.unwrap();
        let run = Call::Command { command: "run".into(), args: json!(null), values: Default::default(), selections: Default::default(), edit: None };
        assert_eq!(ext.call("lang", run).await.unwrap(), json!(language), "{file:?}");
        backend.shutdown();
    }
}

async fn test_settings_of_a_script() {
    let tmp = TempDir::new("settings");
    let dirs = tmp.dirs();
    // Changed while it starts: the new value is there when the answer comes.
    let script = r#"
        const seen = [baton.settings.get("size")];
        baton.settings.onChange(() => seen.push("changed"));
        const first = baton.settings.set("size", 5).then(() => seen.push(baton.settings.get("size")));
        baton.commands.on("run", async () => {
            await first;
            await baton.settings.set("size", 9).catch((e) => seen.push(e.message));
            return [...seen, await baton.storage.keys()];
        });
    "#;
    install_code_ext(&dirs.data, "set", script);
    let manifest_path = dirs.data.join("extensions/set/extension.json");
    let mut manifest: serde_json::Value = serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
    manifest["contributes"]["settings"] = json!([{ "id": "size", "title": "Size", "type": "number", "default": 4, "max": 8 }]);
    std::fs::write(&manifest_path, manifest.to_string()).unwrap();

    let (backend, _events) = Backend::start(dirs, "0.3.4").unwrap();
    let (ext, rx) = backend.extensions();
    let run = || ext.call("set", Call::Command { command: "run".into(), args: json!(null), values: Default::default(), selections: Default::default(), edit: None });
    ext.start("set".into(), "main.js".into(), None).await.unwrap();
    assert_eq!(run().await.unwrap(), json!([4, "changed", 5, "“Size” can't have this value.", []]));
    let mut events = [recv_event(&rx).await, recv_event(&rx).await];
    events.sort_by_key(|event| matches!(event, ExtEvent::Settings { .. }));
    let values = json!({ "size": 5 }).as_object().unwrap().clone();
    assert_eq!(events, [ExtEvent::Started { ext: "set".into() }, ExtEvent::Settings { ext: "set".into(), values }]);

    // Of the user, and at the next start.
    ext.set_setting("set".into(), "size".into(), Some(json!(6))).await.unwrap();
    assert_eq!(run().await.unwrap()[4], "changed");
    ext.start("set".into(), "main.js".into(), None).await.unwrap();
    assert_eq!(run().await.unwrap()[0], 6);
    backend.shutdown();
}

async fn test_completion_and_closed_tabs() {
    let tmp = TempDir::new("closed");
    let dirs = tmp.dirs();
    let script = r#"
        const closed = [];
        baton.views.onClose((tab, context) => closed.push([tab, context]));
        baton.views.complete("sql", (code) => [code.text.slice(0, code.offset), { label: code.key, kind: "table" }]);
        baton.commands.on("run", () => closed);
    "#;
    install_code_ext(&dirs.data, "tabs", script);
    install_code_ext(&dirs.data, "idle", script);

    let (backend, _events) = Backend::start(dirs, "0.3.7").unwrap();
    let (ext, rx) = backend.extensions();
    let run = |id: &'static str| ext.call(id, Call::Command { command: "run".into(), args: json!(null), values: Default::default(), selections: Default::default(), edit: None });
    let data = json!({ "view": "main", "key": "k", "params": { "table": "users" }, "values": { "sql": "select 1" } });

    // Nothing is started to be told, not even the helper.
    let _ = std::fs::remove_file(pid_file_path());
    ext.view_closed("tabs", data.clone());
    ext.view_closed("missing", data.clone());
    assert!(run("tabs").await.is_err());
    assert!(!pid_file_path().exists());

    ext.start("tabs".into(), "main.js".into(), None).await.unwrap();
    assert_eq!(recv_event(&rx).await, ExtEvent::Started { ext: "tabs".into() });
    // What was closed before it ran is not kept for it.
    assert_eq!(run("tabs").await.unwrap(), json!([]));

    ext.view_closed("idle", data.clone());
    ext.view_closed("tabs", data);
    let told = json!([{ "view": "main", "key": "k", "params": { "table": "users" } }, { "values": { "sql": "select 1" } }]);
    assert_eq!(run("tabs").await.unwrap(), json!([told]));
    assert!(run("idle").await.is_err());

    let code = json!({ "view": "main", "key": "k", "params": null, "id": "q", "text": "가 se", "offset": 4 });
    let complete = Call::Complete { completer: "sql".into(), code: serde_json::from_value(code).unwrap() };
    assert_eq!(ext.call("tabs", complete).await.unwrap(), json!(["가 se", { "label": "k", "kind": "table" }]));

    // No other event: the one that does not run was never started.
    backend.shutdown();
    assert_eq!(tokio::time::timeout(Duration::from_secs(2), rx.recv()).await.unwrap(), None);
}

async fn recv_event(rx: &baton_bridge::ExtReceiver) -> ExtEvent {
    tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("timed out waiting for ExtEvent")
        .expect("ExtReceiver closed unexpectedly")
}

async fn test_storage_ui_and_disabled_refusal() {
    let tmp = TempDir::new("storage-ui");
    let dirs = tmp.dirs();
    let script = r#"
        let folderLog = [];
        baton.workspace.onChange((name) => folderLog.push(name));

        baton.commands.on("storageTest", async () => {
            await baton.storage.set("gkey", { v: 1 });
            const gval = await baton.storage.get("gkey");
            const gkeys = await baton.storage.keys();
            await baton.storage.workspace.set("wkey", "hello-ws");
            const wval = await baton.storage.workspace.get("wkey");
            return { gval, gkeys, wval, folder: baton.workspace.name, folderLog };
        });

        baton.commands.on("noFolderStorage", async () => {
            try {
                await baton.storage.workspace.get("wkey");
                return "unexpected";
            } catch (e) {
                return "err:" + e.message;
            }
        });

        baton.commands.on("askUi", async () => {
            const ok = await baton.ui.confirm({ title: "확인", text: "진행할까요?", ok: "예", danger: false });
            return { ok };
        });
    "#;
    install_code_ext(&dirs.data, "ext-one", script);

    let (backend, _events) = Backend::start(dirs.clone(), "0.3.4").unwrap();
    let (ext, rx) = backend.extensions();
    let ws = tmp.0.join("my-project");
    std::fs::create_dir_all(&ws).unwrap();
    let ws_str = ws.display().to_string();

    ext.start("ext-one".into(), "main.js".into(), Some(ws_str.clone())).await.unwrap();
    assert_eq!(recv_event(&rx).await, ExtEvent::Started { ext: "ext-one".into() });

    // Storage round-trips are handled in the bridge and NEVER appear on ExtReceiver.
    let res = ext
        .call("ext-one", Call::Command { command: "storageTest".into(), args: json!(null), values: Default::default(), selections: Default::default(), edit: None })
        .await
        .unwrap();
    assert_eq!(res["gval"], json!({ "v": 1 }));
    assert_eq!(res["gkeys"], json!(["gkey"]));
    assert_eq!(res["wval"], json!("hello-ws"));
    assert_eq!(res["folder"], json!("my-project"));
    assert!(dirs.data.join("extension-storage/ext-one/global.json").is_file());

    // Clearing folder updates workspace.name and makes workspace storage fail cleanly.
    ext.set_folder(None);
    let err_res = ext
        .call("ext-one", Call::Command { command: "noFolderStorage".into(), args: json!(null), values: Default::default(), selections: Default::default(), edit: None })
        .await
        .unwrap();
    assert!(err_res.as_str().unwrap().starts_with("err:"), "got {err_res}");

    // Window request (`ui.confirm`) arrives on ExtReceiver and resolves when replied.
    let call_fut = ext.call("ext-one", Call::Command { command: "askUi".into(), args: json!(null), values: Default::default(), selections: Default::default(), edit: None });
    let ext_clone = ext.clone();
    let rx_clone = rx.clone();
    let responder = tokio::spawn(async move {
        let ev = recv_event(&rx_clone).await;
        match ev {
            ExtEvent::Request { id, ext, method, params } => {
                assert_eq!(ext, "ext-one");
                assert_eq!(method, "ui.confirm");
                assert_eq!(params["title"], "확인");
                ext_clone.reply(id, Ok(json!(true)));
            }
            other => panic!("expected ExtEvent::Request, got {other:?}"),
        }
    });
    let ui_res = call_fut.await.unwrap();
    responder.await.unwrap();
    assert_eq!(ui_res, json!({ "ok": true }));

    // Disabling an extension prevents starting it.
    backend.admin().enable_extension("ext-one".into(), false).await.unwrap();
    ext.stop("ext-one");
    let err = ext.start("ext-one".into(), "main.js".into(), None).await.unwrap_err();
    assert!(err.contains("disabled"), "err: {err}");

    backend.shutdown();
    assert_eq!(tokio::time::timeout(Duration::from_secs(2), rx.recv()).await.unwrap(), None);
}

async fn test_process_killed_emits_stopped_and_restarts() {
    let tmp = TempDir::new("kill-restart");
    let dirs = tmp.dirs();
    let script = r#"
        baton.commands.on("waitForever", async () => {
            return await baton.ui.input({ title: "hold" });
        });
        baton.commands.on("ping", () => "pong");
    "#;
    install_code_ext(&dirs.data, "ext-live", script);

    let (backend, _events) = Backend::start(dirs, "0.3.4").unwrap();
    let (ext, rx) = backend.extensions();

    let _ = std::fs::remove_file(pid_file_path());
    ext.start("ext-live".into(), "main.js".into(), None).await.unwrap();
    assert_eq!(recv_event(&rx).await, ExtEvent::Started { ext: "ext-live".into() });

    let first_pid = *pids().last().expect("helper wrote pid");

    // Start an in-flight call so we verify pending calls fail when the process dies.
    let pending_call = ext.call("ext-live", Call::Command { command: "waitForever".into(), args: json!(null), values: Default::default(), selections: Default::default(), edit: None });
    // Wait until the request arrives so we know the call reached the helper.
    assert!(matches!(recv_event(&rx).await, ExtEvent::Request { method, .. } if method == "ui.input"));

    kill_pid(first_pid);

    let call_err = tokio::time::timeout(Duration::from_secs(5), pending_call)
        .await
        .expect("pending call did not fail on process death")
        .unwrap_err();
    assert_eq!(call_err, "The extension host exited.");

    let stopped = recv_event(&rx).await;
    assert_eq!(
        stopped,
        ExtEvent::Stopped { ext: "ext-live".into(), error: "The extension host exited.".into() }
    );

    // Next start spawns a fresh helper process and works normally.
    ext.start("ext-live".into(), "main.js".into(), None).await.unwrap();
    assert_eq!(recv_event(&rx).await, ExtEvent::Started { ext: "ext-live".into() });
    let second_pid = *pids().last().unwrap();
    assert_ne!(first_pid, second_pid, "expected a new helper process");

    let pong = ext
        .call("ext-live", Call::Command { command: "ping".into(), args: json!(null), values: Default::default(), selections: Default::default(), edit: None })
        .await
        .unwrap();
    assert_eq!(pong, json!("pong"));

    backend.shutdown();
}

/// Of the helpers started since the file was last removed, in that order.
fn pids() -> Vec<u32> {
    let text = std::fs::read_to_string(pid_file_path()).unwrap_or_default();
    text.lines().filter_map(|line| line.parse().ok()).collect()
}

#[cfg(unix)]
fn assert_ended(pid: u32) {
    assert_eq!(unsafe { libc::kill(pid as libc::pid_t, 0) }, -1, "helper {pid} still runs");
}

#[cfg(not(unix))]
fn assert_ended(_pid: u32) {}

fn command(name: &str) -> Call {
    Call::Command { command: name.into(), args: json!(null), values: Default::default(), selections: Default::default(), edit: None }
}

/// Nothing comes for a moment.
async fn assert_quiet(rx: &baton_bridge::ExtReceiver) {
    if let Ok(event) = tokio::time::timeout(Duration::from_millis(300), rx.recv()).await {
        panic!("expected no event, got {event:?}");
    }
}

async fn assert_events_ended(rx: &baton_bridge::ExtReceiver) {
    tokio::time::timeout(Duration::from_secs(5), async { while rx.recv().await.is_some() {} })
        .await
        .expect("events didn't end");
}

async fn recv_ask(rx: &baton_bridge::ExtReceiver) -> (u64, Ask) {
    loop {
        if let ExtEvent::Ask { id, ask, .. } = recv_event(rx).await {
            return (id, ask);
        }
    }
}

async fn test_windows_are_apart_but_share_what_is_saved() {
    let tmp = TempDir::new("windows");
    let dirs = tmp.dirs();
    let script = r#"
        const sizes = [], folders = [];
        baton.settings.onChange(() => sizes.push(baton.settings.get("size")));
        baton.workspace.onChange((name) => folders.push(name));
        baton.commands.on("state", () => ({ folder: baton.workspace.name, sizes, folders }));
        baton.commands.on("fill", async () => {
            const name = baton.workspace.name;
            await Promise.all(Array.from({ length: 40 }, (_, i) => baton.storage.set(name + i, i)));
            await baton.storage.workspace.set("own", name);
        });
        baton.commands.on("saved", async () => [(await baton.storage.keys()).length, await baton.storage.workspace.get("own")]);
        baton.commands.on("resize", () => baton.settings.set("size", 7));
        baton.commands.on("toast", () => baton.ui.toast("hi"));
    "#;
    install_code_ext(&dirs.data, "win", script);
    let manifest_path = dirs.data.join("extensions/win/extension.json");
    let mut manifest: serde_json::Value = serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
    manifest["contributes"]["settings"] = json!([{ "id": "size", "title": "Size", "type": "number", "default": 4 }]);
    std::fs::write(&manifest_path, manifest.to_string()).unwrap();
    let folder = |name: &str| Some(tmp.0.join(name).display().to_string());

    let _ = std::fs::remove_file(pid_file_path());
    let (backend, _events) = Backend::start(dirs, "0.3.7").unwrap();
    let (a, rx_a) = backend.extensions();
    let (b, rx_b) = backend.extensions_for_window();
    a.start("win".into(), "main.js".into(), folder("one")).await.unwrap();
    // A stop in one window doesn't end a start in another.
    let starting = b.start("win".into(), "main.js".into(), folder("two"));
    a.stop("missing");
    a.stop("win");
    starting.await.unwrap();
    a.start("win".into(), "main.js".into(), folder("one")).await.unwrap();
    let started = ExtEvent::Started { ext: "win".into() };
    assert_eq!([recv_event(&rx_a).await, recv_event(&rx_a).await], [started.clone(), started.clone()]);
    assert_eq!(recv_event(&rx_b).await, started);
    let helpers = pids();
    assert_eq!(helpers.len(), 2);

    // Each has its folder, and what its script asks of the window goes there.
    a.set_folder(folder("three"));
    assert_eq!(a.call("win", command("state")).await.unwrap(), json!({ "folder": "three", "sizes": [], "folders": ["three"] }));
    assert_eq!(b.call("win", command("state")).await.unwrap(), json!({ "folder": "two", "sizes": [], "folders": [] }));
    let toast = b.call("win", command("toast"));
    let ExtEvent::Request { id, method, .. } = recv_event(&rx_b).await else { panic!("expected a request") };
    assert_eq!(method, "ui.toast");
    b.reply(id, Ok(json!(null)));
    toast.await.unwrap();
    assert_quiet(&rx_a).await;

    // Writes of both at once: none is lost.
    let (one, two) = (a.call("win", command("fill")), b.call("win", command("fill")));
    one.await.unwrap();
    two.await.unwrap();
    assert_eq!(a.call("win", command("saved")).await.unwrap(), json!([80, "three"]));
    assert_eq!(b.call("win", command("saved")).await.unwrap(), json!([80, "two"]));

    // A setting changed by the user in one window, then by a script in the other.
    let told = |size: i64| ExtEvent::Settings { ext: "win".into(), values: json!({ "size": size }).as_object().unwrap().clone() };
    a.set_setting("win".into(), "size".into(), Some(json!(5))).await.unwrap();
    assert_eq!(recv_event(&rx_a).await, told(5));
    assert_eq!(recv_event(&rx_b).await, told(5));
    assert_eq!(b.call("win", command("state")).await.unwrap()["sizes"], json!([5]));
    b.call("win", command("resize")).await.unwrap();
    assert_eq!(recv_event(&rx_b).await, told(7));
    assert_eq!(recv_event(&rx_a).await, told(7));
    assert_eq!(a.call("win", command("state")).await.unwrap()["sizes"], json!([5, 7]));
    assert_eq!(a.settings("win".into()).await, b.settings("win".into()).await);

    // Stopped in one window, it runs on in the other; that window still hears of settings.
    a.stop("win");
    assert!(a.call("win", command("state")).await.is_err());
    assert_eq!(b.call("win", command("state")).await.unwrap()["folder"], json!("two"));
    b.set_setting("win".into(), "size".into(), None).await.unwrap();
    assert_eq!(recv_event(&rx_a).await, told(4));
    assert_eq!(recv_event(&rx_b).await, told(4));

    // A closed window ends only its own.
    b.close();
    assert_events_ended(&rx_b).await;
    assert_ended(helpers[1]);
    assert!(b.call("win", command("state")).await.is_err());
    assert!(b.start("win".into(), "main.js".into(), None).await.is_err());
    a.start("win".into(), "main.js".into(), folder("one")).await.unwrap();
    assert_eq!(a.call("win", command("state")).await.unwrap()["folder"], json!("three"));
    a.set_setting("win".into(), "size".into(), Some(json!(6))).await.unwrap();

    let (c, rx_c) = backend.extensions_for_window();
    c.start("win".into(), "main.js".into(), folder("four")).await.unwrap();
    let helpers = pids();
    backend.shutdown();
    assert_events_ended(&rx_a).await;
    assert_events_ended(&rx_c).await;
    helpers.into_iter().for_each(assert_ended);
    let (late, rx_late) = backend.extensions_for_window();
    assert!(late.start("win".into(), "main.js".into(), None).await.is_err());
    assert_events_ended(&rx_late).await;
}

async fn test_windows_share_the_key_the_passwords_and_the_origins() {
    let tmp = TempDir::new("windows-secrets");
    let dirs = tmp.dirs();
    let script = r#"
        baton.commands.on("save", async () => {
            await baton.secrets.set(baton.workspace.name, "pw");
            return await baton.secrets.keys();
        });
        baton.commands.on("fetch", () => fetch("http://127.0.0.1:9/").then(() => "ok", () => "failed"));
    "#;
    install_code_ext(&dirs.data, "sec", script);
    let manifest_path = dirs.data.join("extensions/sec/extension.json");
    let mut manifest: serde_json::Value = serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
    let asked = json!({ "secrets": true, "http": ["ask"] });
    manifest["contributes"]["code"]["permissions"] = asked.clone();
    std::fs::write(&manifest_path, manifest.to_string()).unwrap();
    let file = dirs.data.join("extension-storage/sec/secrets.json");

    let start = async |backend: &Backend| {
        let windows = [backend.extensions(), backend.extensions_for_window()];
        for ((ext, rx), name) in windows.iter().zip(["one", "two"]) {
            let folder = Some(tmp.0.join(name).display().to_string());
            ext.start("sec".into(), "main.js".into(), folder).await.unwrap();
            assert_eq!(recv_event(rx).await, ExtEvent::Started { ext: "sec".into() });
        }
        windows
    };

    let (backend, _events) = Backend::start(dirs.clone(), "0.3.7").unwrap();
    let granted = baton_ext::permissions::Permissions::read_granted(asked.as_object().unwrap());
    backend.admin().enable_extension("sec".into(), true).await.unwrap();
    backend.admin().grant_extension("sec".into(), &granted).await.unwrap();

    // Both need the key: one question, and its answer serves both.
    let [(a, rx_a), (b, rx_b)] = start(&backend).await;
    let first = a.call("sec", command("save"));
    let (id, Ask::Key { new }) = recv_ask(&rx_a).await else { panic!("expected the key") };
    let second = b.call("sec", command("save"));
    assert_quiet(&rx_b).await;
    a.answer(id, Answer::Key(new));
    first.await.unwrap();
    second.await.unwrap();
    assert_quiet(&rx_b).await;
    assert_eq!(a.call("sec", command("save")).await.unwrap(), json!(["one", "two"]));

    // Always allowed in one window: the other, which started before, doesn't ask. Taken back: it does.
    let fetching = a.call("sec", command("fetch"));
    let (id, Ask::Origin { origin, .. }) = recv_ask(&rx_a).await else { panic!("expected the origin") };
    a.answer(id, Answer::Always);
    assert_eq!(fetching.await.unwrap(), json!("failed"));
    assert_eq!(b.call("sec", command("fetch")).await.unwrap(), json!("failed"));
    assert_quiet(&rx_b).await;
    backend.admin().forget_origin("sec".into(), origin).await.unwrap();
    let fetching = b.call("sec", command("fetch"));
    let (id, Ask::Origin { .. }) = recv_ask(&rx_b).await else { panic!("expected the origin") };
    b.answer(id, Answer::Deny);
    fetching.await.unwrap();

    // Uninstalled while a window still runs it: no password comes back.
    assert!(file.is_file());
    backend.admin().uninstall_extension("sec".into()).await.unwrap();
    let error = b.call("sec", command("save")).await.unwrap_err();
    assert!(error.contains("installed extension"), "{error}");
    assert!(!file.exists());
    backend.shutdown();

    // A window closed while its question is open: the other one asks its own.
    install_code_ext(&dirs.data, "sec", script);
    std::fs::write(&manifest_path, manifest.to_string()).unwrap();
    let (backend, _events) = Backend::start(dirs.clone(), "0.3.7").unwrap();
    backend.admin().enable_extension("sec".into(), true).await.unwrap();
    backend.admin().grant_extension("sec".into(), &granted).await.unwrap();
    let [(a, rx_a), (b, rx_b)] = start(&backend).await;
    let first = a.call("sec", command("save"));
    let (_, Ask::Key { .. }) = recv_ask(&rx_a).await else { panic!("expected the key") };
    let second = b.call("sec", command("save"));
    assert_quiet(&rx_b).await;
    a.close();
    assert!(first.await.is_err());
    let (id, Ask::Key { new }) = recv_ask(&rx_b).await else { panic!("expected the key") };
    b.answer(id, Answer::Key(new));
    assert_eq!(second.await.unwrap(), json!(["two"]));
    backend.shutdown();
}

async fn test_sqlite_end_to_end() {
    let tmp = TempDir::new("sqlite-e2e");
    let dirs = tmp.dirs();
    let script = r#"
        const fails = (p) => p.then(() => "ok", (e) => `${e.name}: ${e.message}`);
        baton.commands.on("run", async () => {
            const db = await baton.sqlite.open({ path: "data/app.db", write: true, create: true });
            await db.exec("CREATE TABLE items(id INTEGER PRIMARY KEY, n INTEGER, f REAL, t TEXT, b BLOB);");
            const ins = await db.query(
                "INSERT INTO items(id, n, f, t, b) VALUES (:id, :n, @f, $t, :b)",
                { id: 9007199254740993n, n: -9223372036854775808n, f: Infinity, t: "hello", b: new Uint8Array([7, 8, 9]) },
            );
            const sel = await db.query("SELECT id, n, f, t, b FROM items");
            const row = sel.rows[0];
            const ac = new AbortController();
            const endless = "WITH RECURSIVE r(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM r) SELECT max(x) FROM r";
            const timeoutErr = await fails(db.query(endless, null, { timeout: 60 }));
            setTimeout(() => ac.abort(), 30);
            const cancelErr = await fails(db.query(endless, null, { signal: ac.signal }));
            const afterInterrupt = (await db.query("SELECT 42")).rows[0][0];
            const attachErr = await fails(db.query("ATTACH 'other.db' AS o"));
            const dbListErr = await fails(db.query("SELECT * FROM pragma_database_list"));
            await db.query("VACUUM");
            await db.close();
            return {
                changes: ins.changes,
                rowidBig: typeof ins.lastInsertRowid === "bigint" && ins.lastInsertRowid === 9007199254740993n,
                cols: sel.columns,
                rowChecks: [
                    typeof row[0] === "bigint" && row[0] === 9007199254740993n,
                    typeof row[1] === "bigint" && row[1] === -9223372036854775808n,
                    row[2] === Infinity,
                    row[3] === "hello",
                    row[4] instanceof Uint8Array && row[4].length === 3 && row[4][0] === 7 && row[4][2] === 9,
                ],
                timeoutErr,
                cancelErr,
                afterInterrupt,
                attachBlocked: attachErr !== "ok",
                dbListBlocked: dbListErr !== "ok",
                closed: db.closed,
            };
        });
    "#;
    install_code_ext(&dirs.data, "sq", script);
    let manifest_path = dirs.data.join("extensions/sq/extension.json");
    let mut manifest: serde_json::Value = serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
    let asked = json!({ "files.read": ["data/**"], "files.write": ["data/**"] });
    manifest["contributes"]["code"]["permissions"] = asked.clone();
    std::fs::write(&manifest_path, manifest.to_string()).unwrap();

    let folder = tmp.0.join("project");
    std::fs::create_dir_all(folder.join("data")).unwrap();

    let (backend, _events) = Backend::start(dirs.clone(), "0.3.8").unwrap();
    let granted = baton_ext::permissions::Permissions::read_granted(asked.as_object().unwrap());
    backend.admin().enable_extension("sq".into(), true).await.unwrap();
    backend.admin().grant_extension("sq".into(), &granted).await.unwrap();

    let (ext, _rx) = backend.extensions();
    ext.start("sq".into(), "main.js".into(), Some(folder.to_string_lossy().into_owned())).await.unwrap();
    let run = Call::Command { command: "run".into(), args: json!(null), values: Default::default(), selections: Default::default(), edit: None };
    let got = ext.call("sq", run).await.unwrap();
    assert_eq!(got["changes"], 1);
    assert_eq!(got["rowidBig"], true);
    assert_eq!(got["rowChecks"], json!([true, true, true, true, true]));
    assert_eq!(got["afterInterrupt"], 42);
    assert!(got["timeoutErr"].as_str().unwrap().contains("timed out"), "{}", got["timeoutErr"]);
    assert!(got["cancelErr"].as_str().unwrap().contains("AbortError"), "{}", got["cancelErr"]);
    assert_eq!(got["attachBlocked"], true);
    assert_eq!(got["dbListBlocked"], true);
    assert_eq!(got["closed"], true);
    assert!(folder.join("data/app.db").is_file());
    backend.shutdown();
}
