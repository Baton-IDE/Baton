use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tokio::sync::mpsc;

use super::*;
use crate::ext::HostMsg;
use crate::ext_ask::{Answer, Ask, Question};

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("baton-bridge-save-{name}-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Demo {
    saves: Saves,
}

impl Demo {
    fn new(answer: impl FnMut(Ask) -> Answer + Send + 'static) -> Self {
        Self { saves: Saves::new(Asker::fake(answer)) }
    }

    fn with_limit(max_bytes: u64, answer: impl FnMut(Ask) -> Answer + Send + 'static) -> Self {
        Self { saves: Saves::with_limit(Asker::fake(answer), max_bytes) }
    }

    fn ask(&mut self, method: &str, params: Value) -> oneshot::Receiver<Result<Value, String>> {
        let (reply, answer) = oneshot::channel();
        self.saves.request(method, &params, move |result| drop(reply.send(result)));
        answer
    }

    async fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        done(self.ask(method, params)).await
    }

    async fn save_as(&mut self, id: u64, name: &str) -> Result<Value, String> {
        self.call("files.saveAs", json!({ "id": id, "name": name })).await
    }

    async fn write(&mut self, id: u64, data: &[u8]) -> Result<Value, String> {
        self.call("files.saveWrite", write_params(id, data)).await
    }

    async fn close(&mut self, id: u64) -> Result<Value, String> {
        self.call("files.saveClose", json!({ "id": id })).await
    }

    async fn abort(&mut self, id: u64) -> Result<Value, String> {
        self.call("files.saveAbort", json!({ "id": id })).await
    }
}

fn write_params(id: u64, data: &[u8]) -> Value {
    json!({ "id": id, "base64": STANDARD.encode(data) })
}

async fn done(answer: oneshot::Receiver<Result<Value, String>>) -> Result<Value, String> {
    tokio::time::timeout(Duration::from_secs(20), answer).await.expect("no answer").unwrap()
}

fn temp_files(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.file_name().is_some_and(|n| n.to_string_lossy().starts_with(".baton-tmp-")))
        .collect()
}

async fn wait_no_temps(dir: &Path) {
    for _ in 0..100 {
        if temp_files(dir).is_empty() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(temp_files(dir).is_empty(), "leftover temp files: {:?}", temp_files(dir));
}

#[test]
fn suggested_names_are_checked() {
    for good in [
        "report.csv",
        "내 보고서 (2026).csv",
        "a-b_c.tar.gz",
        "console.txt",
        "com10.txt",
        &"a".repeat(MAX_NAME_CHARS),
    ] {
        assert_eq!(check_name(good).as_deref(), Ok(good), "{good}");
    }

    let too_long = "a".repeat(MAX_NAME_CHARS + 1);
    for bad in [
        "",
        "   ",
        ".",
        "..",
        ".env",
        ".bashrc",
        "a/b.txt",
        r"a\b.txt",
        "../evil.txt",
        "C:foo.txt",
        "foo:bar",
        "a\0b.txt",
        "a\nb.txt",
        "a\tb.txt",
        "a\u{202e}txt.exe",
        "foo.",
        "foo ",
        "CON",
        "con.csv",
        "Prn.txt",
        "AUX",
        "nul.json",
        "COM1",
        "com9.log",
        "LPT1.txt",
        "lpt9",
        "CON .txt",
        "a<b.txt",
        "a>b.txt",
        "a\"b.txt",
        "a|b.txt",
        "a?b.txt",
        "a*b.txt",
        &too_long,
    ] {
        assert!(check_name(bad).is_err(), "expected rejection for {bad:?}");
    }
}

#[test]
fn answer_debug_hides_paths() {
    let text = format!("{:?}", Answer::Path(PathBuf::from("/Users/secret/private.csv")));
    assert_eq!(text, "Path");
    assert!(!text.contains("secret") && !text.contains("private.csv"));
}

#[tokio::test]
async fn denied_unknown_ids_and_reused_ids() {
    let tmp = TempDir::new("denied");
    let target = tmp.0.join("out.txt");
    let mut demo = Demo::new(|_| Answer::Deny);

    assert_eq!(demo.save_as(1, "out.txt").await, Ok(Value::Null));
    assert!(!target.exists() && temp_files(&tmp.0).is_empty());

    // Unknown or denied ids cannot be written or closed, while abort is idempotent.
    assert_eq!(demo.write(1, b"x").await, Err(NOT_OPEN_ERROR.into()));
    assert_eq!(demo.close(1).await, Err(NOT_OPEN_ERROR.into()));
    assert_eq!(demo.abort(1).await, Ok(Value::Null));
    assert_eq!(demo.write(999, b"x").await, Err(NOT_OPEN_ERROR.into()));
    assert_eq!(demo.close(999).await, Err(NOT_OPEN_ERROR.into()));
    assert_eq!(demo.abort(999).await, Ok(Value::Null));

    // Reusing an id fails.
    assert!(demo.save_as(1, "out.txt").await.unwrap_err().contains("already used"));

    // Bad request formats fail without leaking anything.
    assert!(demo.call("files.saveAs", json!({ "name": "a.txt" })).await.is_err());
    assert!(demo.call("files.saveAs", json!({ "id": 2, "name": "../a.txt" })).await.is_err());
    assert!(demo.call("files.saveWrite", json!({ "id": 2 })).await.is_err());
}

#[tokio::test]
async fn writes_keep_order_and_target_stays_untouched_until_close() {
    let tmp = TempDir::new("order");
    let target = tmp.0.join("ordered.bin");
    let path = target.clone();
    let mut demo = Demo::new(move |ask| {
        assert_eq!(ask, Ask::SaveFile { name: "suggested.bin".into() });
        Answer::Path(path.clone())
    });

    assert_eq!(demo.save_as(1, "suggested.bin").await, Ok(json!({ "name": "ordered.bin" })));
    assert!(!target.exists(), "target must not exist before close");
    assert_eq!(temp_files(&tmp.0).len(), 1);

    // Queue 100 writes concurrently; they must land in exact order.
    let writes: Vec<_> = (0..100u8).map(|n| demo.ask("files.saveWrite", write_params(1, &[n]))).collect();
    for w in writes {
        assert_eq!(done(w).await, Ok(Value::Null));
    }
    assert!(!target.exists(), "target must still not exist before close");

    assert_eq!(demo.close(1).await, Ok(Value::Null));
    assert_eq!(fs::read(&target).unwrap(), (0..100u8).collect::<Vec<_>>());
    assert!(temp_files(&tmp.0).is_empty());

    // After close, writes and close fail; abort is a safe no-op.
    assert!(demo.write(1, b"late").await.is_err());
    assert!(demo.close(1).await.is_err());
    assert_eq!(demo.abort(1).await, Ok(Value::Null));

    // Overwriting an existing file leaves the old content intact until close.
    assert_eq!(demo.save_as(2, "suggested.bin").await, Ok(json!({ "name": "ordered.bin" })));
    demo.write(2, b"replacement").await.unwrap();
    assert_eq!(fs::read(&target).unwrap(), (0..100u8).collect::<Vec<_>>());
    demo.close(2).await.unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"replacement");
    assert!(temp_files(&tmp.0).is_empty());

    // Closing with zero writes produces an empty file.
    let empty_target = tmp.0.join("empty.txt");
    let p = empty_target.clone();
    let mut demo = Demo::new(move |_| Answer::Path(p.clone()));
    demo.save_as(1, "empty.txt").await.unwrap();
    demo.close(1).await.unwrap();
    assert_eq!(fs::read(&empty_target).unwrap(), b"");
}

#[tokio::test]
async fn bigger_than_one_mb_binary_and_text() {
    let tmp = TempDir::new("large");
    let bin_path = tmp.0.join("large.bin");
    let txt_path = tmp.0.join("large.txt");
    let paths = Arc::new(Mutex::new(vec![txt_path.clone(), bin_path.clone()]));
    let mut demo = Demo::new(move |_| Answer::Path(paths.lock().unwrap().pop().unwrap()));

    // 2.5 MB binary written in 1 MB pieces.
    let bin_data: Vec<u8> = (0..(2 * 1024 * 1024 + 512 * 1024)).map(|i| (i % 251) as u8).collect();
    demo.save_as(1, "large.bin").await.unwrap();
    for chunk in bin_data.chunks(1024 * 1024) {
        demo.write(1, chunk).await.unwrap();
    }
    demo.close(1).await.unwrap();
    assert_eq!(fs::read(&bin_path).unwrap(), bin_data);

    // > 1 MB UTF-8 text (Korean + ASCII).
    let txt_data = "가나다라마바사,12345\n".repeat(60_000);
    assert!(txt_data.len() > 1024 * 1024);
    demo.save_as(2, "large.txt").await.unwrap();
    for chunk in txt_data.as_bytes().chunks(1024 * 1024) {
        demo.write(2, chunk).await.unwrap();
    }
    demo.close(2).await.unwrap();
    assert_eq!(fs::read_to_string(&txt_path).unwrap(), txt_data);

    // Single write above 5 MB is rejected.
    let over_path = tmp.0.join("over.bin");
    let p = over_path.clone();
    let mut demo = Demo::new(move |_| Answer::Path(p.clone()));
    demo.save_as(1, "over.bin").await.unwrap();
    assert!(demo.write(1, &vec![0u8; MAX_WRITE + 1]).await.unwrap_err().contains("5 MB"));
    demo.abort(1).await.unwrap();
    assert!(temp_files(&tmp.0).is_empty());
}

#[tokio::test]
async fn abort_and_drop_remove_temp_and_keep_old_file() {
    let tmp = TempDir::new("abort-drop");
    let target = tmp.0.join("keep.txt");
    fs::write(&target, b"original").unwrap();

    // Explicit abort removes temp immediately and keeps old file.
    let p = target.clone();
    let mut demo = Demo::new(move |_| Answer::Path(p.clone()));
    demo.save_as(1, "keep.txt").await.unwrap();
    demo.write(1, b"partial").await.unwrap();
    assert_eq!(temp_files(&tmp.0).len(), 1);
    demo.abort(1).await.unwrap();
    demo.abort(1).await.unwrap();
    assert!(temp_files(&tmp.0).is_empty());
    assert_eq!(fs::read(&target).unwrap(), b"original");
    assert!(demo.write(1, b"more").await.is_err());
    assert!(demo.close(1).await.is_err());

    // Dropping Saves (e.g. extension stops) cleans up the temp file off-thread without blocking.
    demo.save_as(2, "keep.txt").await.unwrap();
    demo.write(2, b"unclosed").await.unwrap();
    assert_eq!(temp_files(&tmp.0).len(), 1);
    drop(demo);
    wait_no_temps(&tmp.0).await;
    assert_eq!(fs::read(&target).unwrap(), b"original");
}

#[tokio::test]
async fn size_limit_removes_temp_keeps_old_file_and_poisons_save() {
    let tmp = TempDir::new("size-limit");
    let target = tmp.0.join("capped.txt");
    fs::write(&target, b"stay-intact").unwrap();
    let p = target.clone();
    let mut demo = Demo::with_limit(100, move |_| Answer::Path(p.clone()));

    demo.save_as(1, "capped.txt").await.unwrap();
    demo.write(1, &[b'a'; 60]).await.unwrap();
    let err = demo.write(1, &[b'b'; 41]).await.unwrap_err();
    assert_eq!(err, TOO_LARGE_ERROR);
    // Temp file is already removed and old file is unchanged.
    assert!(temp_files(&tmp.0).is_empty());
    assert_eq!(fs::read(&target).unwrap(), b"stay-intact");

    // Later writes and close fail with the exact same reason.
    assert_eq!(demo.write(1, b"x").await, Err(err.clone()));
    assert_eq!(demo.close(1).await, Err(err));
    assert_eq!(demo.abort(1).await, Ok(Value::Null));
    assert_eq!(fs::read(&target).unwrap(), b"stay-intact");
}

#[tokio::test]
async fn limit_of_four_saves_including_open_dialogs() {
    let tmp = TempDir::new("limit-four");
    let (host_tx, mut questions) = mpsc::unbounded_channel();
    let asker = Asker { ext: "demo".into(), run_id: 1, host_tx };
    let mut saves = Saves::with_limit(asker, 1024);

    let call = |saves: &mut Saves, method: &str, params: Value| {
        let (reply, answer) = oneshot::channel();
        saves.request(method, &params, move |result| drop(reply.send(result)));
        answer
    };

    // 2 open on disk + 2 waiting on dialog = 4 active.
    let s1 = call(&mut saves, "files.saveAs", json!({ "id": 1, "name": "a.txt" }));
    let Some(HostMsg::Ask(Question { reply: r1, .. })) = questions.recv().await else { panic!() };
    r1.send(Answer::Path(tmp.0.join("a.txt"))).unwrap();
    done(s1).await.unwrap();

    let s2 = call(&mut saves, "files.saveAs", json!({ "id": 2, "name": "b.txt" }));
    let Some(HostMsg::Ask(Question { reply: r2, .. })) = questions.recv().await else { panic!() };
    r2.send(Answer::Path(tmp.0.join("b.txt"))).unwrap();
    done(s2).await.unwrap();

    let s3 = call(&mut saves, "files.saveAs", json!({ "id": 3, "name": "c.txt" }));
    let Some(HostMsg::Ask(Question { reply: r3, .. })) = questions.recv().await else { panic!() };

    let s4 = call(&mut saves, "files.saveAs", json!({ "id": 4, "name": "d.txt" }));
    let Some(HostMsg::Ask(Question { reply: r4, .. })) = questions.recv().await else { panic!() };

    // Writing to one whose dialog is still open fails with NOT_READY_ERROR.
    assert_eq!(done(call(&mut saves, "files.saveWrite", write_params(3, b"x"))).await, Err(NOT_READY_ERROR.into()));

    // 5th fails because 4 are active.
    let err = done(call(&mut saves, "files.saveAs", json!({ "id": 5, "name": "e.txt" }))).await.unwrap_err();
    assert!(err.contains("4 files"), "{err}");

    // Denying one dialog frees a slot.
    r3.send(Answer::Deny).unwrap();
    assert_eq!(done(s3).await, Ok(Value::Null));

    // Aborting an opening save cancels it and frees its slot.
    assert_eq!(done(call(&mut saves, "files.saveAbort", json!({ "id": 4 }))).await, Ok(Value::Null));
    drop(r4);
    assert!(done(s4).await.is_err());

    // Now 2 slots are free again.
    let s6 = call(&mut saves, "files.saveAs", json!({ "id": 6, "name": "f.txt" }));
    let Some(HostMsg::Ask(Question { reply: r6, .. })) = questions.recv().await else { panic!() };
    r6.send(Answer::Path(tmp.0.join("f.txt"))).unwrap();
    done(s6).await.unwrap();

    done(call(&mut saves, "files.saveAbort", json!({ "id": 1 }))).await.unwrap();
    done(call(&mut saves, "files.saveAbort", json!({ "id": 2 }))).await.unwrap();
    done(call(&mut saves, "files.saveAbort", json!({ "id": 6 }))).await.unwrap();
    assert!(temp_files(&tmp.0).is_empty());
}

#[tokio::test]
async fn errors_never_contain_absolute_paths() {
    let tmp = TempDir::new("no-paths");
    let secret_root = tmp.0.to_string_lossy().into_owned();
    let existing_dir = tmp.0.join("a-folder");
    fs::create_dir_all(&existing_dir).unwrap();
    let missing_parent = tmp.0.join("no-such-dir").join("out.txt");
    let relative = PathBuf::from("relative/out.txt");

    for (id, bad_path) in [(1, relative), (2, missing_parent), (3, existing_dir)] {
        let p = bad_path.clone();
        let mut demo = Demo::new(move |_| Answer::Path(p.clone()));
        let err = demo.save_as(id, "out.txt").await.unwrap_err();
        assert!(
            !err.contains(&secret_root) && !err.contains("a-folder") && !err.contains("no-such-dir") && !err.contains("relative"),
            "error leaked path: {err}"
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn symlink_target_is_written_through_and_unix_mode_is_kept() {
    use std::os::unix::fs::{PermissionsExt as _, symlink};

    let tmp = TempDir::new("unix-symlink-mode");
    let other_dir = tmp.0.join("other");
    let link_dir = tmp.0.join("links");
    fs::create_dir_all(&other_dir).unwrap();
    fs::create_dir_all(&link_dir).unwrap();

    // Symlink in another folder pointing relatively to an existing file with mode 0o600.
    let real_file = other_dir.join("real.txt");
    fs::write(&real_file, b"before").unwrap();
    fs::set_permissions(&real_file, Permissions::from_mode(0o600)).unwrap();
    let link_file = link_dir.join("alias.txt");
    symlink("../other/real.txt", &link_file).unwrap();

    let p = link_file.clone();
    let mut demo = Demo::new(move |_| Answer::Path(p.clone()));
    assert_eq!(demo.save_as(1, "suggested.txt").await, Ok(json!({ "name": "alias.txt" })));
    demo.write(1, b"after").await.unwrap();
    // Before close, real file is untouched.
    assert_eq!(fs::read(&real_file).unwrap(), b"before");
    demo.close(1).await.unwrap();

    // Symlink itself is preserved, target updated, and 0o600 mode kept!
    assert!(fs::symlink_metadata(&link_file).unwrap().file_type().is_symlink());
    assert_eq!(fs::read(&real_file).unwrap(), b"after");
    assert_eq!(fs::metadata(&real_file).unwrap().permissions().mode() & 0o777, 0o600);
    assert!(temp_files(&other_dir).is_empty() && temp_files(&link_dir).is_empty());

    // Existing executable file keeps its 0o755 permissions.
    let script_file = tmp.0.join("run.sh");
    fs::write(&script_file, b"#!/bin/sh\n").unwrap();
    fs::set_permissions(&script_file, Permissions::from_mode(0o755)).unwrap();
    let p = script_file.clone();
    let mut demo = Demo::new(move |_| Answer::Path(p.clone()));
    demo.save_as(1, "run.sh").await.unwrap();
    demo.write(1, b"#!/bin/sh\necho hi\n").await.unwrap();
    demo.close(1).await.unwrap();
    assert_eq!(fs::metadata(&script_file).unwrap().permissions().mode() & 0o777, 0o755);

    // New file is never executable and has at most 0o644 permissions.
    let new_file = tmp.0.join("fresh.csv");
    let p = new_file.clone();
    let mut demo = Demo::new(move |_| Answer::Path(p.clone()));
    demo.save_as(1, "fresh.csv").await.unwrap();
    demo.write(1, b"a,b\n").await.unwrap();
    demo.close(1).await.unwrap();
    let mode = fs::metadata(&new_file).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode & 0o111, 0, "new file must not be executable: {mode:o}");
    assert_eq!(mode & !0o644, 0, "new file must not exceed 0644: {mode:o}");

    // Symlink to a directory is rejected without leaking paths.
    let dir_link = link_dir.join("dir-link");
    symlink(&other_dir, &dir_link).unwrap();
    let p = dir_link.clone();
    let mut demo = Demo::new(move |_| Answer::Path(p.clone()));
    let err = demo.save_as(1, "x.txt").await.unwrap_err();
    assert!(!err.contains(tmp.0.to_string_lossy().as_ref()), "{err}");
}
