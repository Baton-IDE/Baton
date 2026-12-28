//! End-to-end integration tests for [`baton_bridge::Backend::extensions`] running the real
//! QuickJS helper via `current_exe() --extension-host` (identical to `native/src/main.rs`).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use baton_bridge::{Backend, Dirs, ExtEvent};
use baton_ext::protocol::Call;
use serde_json::json;

/// Where the helper writes its process id. It starts in the system's temp folder but without the variables that name it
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
        let _ = std::fs::write(pid_file_in(&std::env::current_dir().unwrap_or_default()), std::process::id().to_string());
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
    });

    let _ = std::fs::remove_file(pid_file_path());
    println!("ext_bridge integration tests: all passed");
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
    let command = |name: &str| Call::Command { command: name.into(), args: json!(null), values: Default::default(), selections: Default::default() };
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
        let run = Call::Command { command: "run".into(), args: json!(null), values: Default::default(), selections: Default::default() };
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
    let run = || ext.call("set", Call::Command { command: "run".into(), args: json!(null), values: Default::default(), selections: Default::default() });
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
    let run = |id: &'static str| ext.call(id, Call::Command { command: "run".into(), args: json!(null), values: Default::default(), selections: Default::default() });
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
        .call("ext-one", Call::Command { command: "storageTest".into(), args: json!(null), values: Default::default(), selections: Default::default() })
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
        .call("ext-one", Call::Command { command: "noFolderStorage".into(), args: json!(null), values: Default::default(), selections: Default::default() })
        .await
        .unwrap();
    assert!(err_res.as_str().unwrap().starts_with("err:"), "got {err_res}");

    // Window request (`ui.confirm`) arrives on ExtReceiver and resolves when replied.
    let call_fut = ext.call("ext-one", Call::Command { command: "askUi".into(), args: json!(null), values: Default::default(), selections: Default::default() });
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

    let pid_text = std::fs::read_to_string(pid_file_path()).expect("helper wrote pid");
    let first_pid: u32 = pid_text.trim().parse().unwrap();

    // Start an in-flight call so we verify pending calls fail when the process dies.
    let pending_call = ext.call("ext-live", Call::Command { command: "waitForever".into(), args: json!(null), values: Default::default(), selections: Default::default() });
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
    let second_pid: u32 = std::fs::read_to_string(pid_file_path()).unwrap().trim().parse().unwrap();
    assert_ne!(first_pid, second_pid, "expected a new helper process");

    let pong = ext
        .call("ext-live", Call::Command { command: "ping".into(), args: json!(null), values: Default::default(), selections: Default::default() })
        .await
        .unwrap();
    assert_eq!(pong, json!("pong"));

    backend.shutdown();
}
