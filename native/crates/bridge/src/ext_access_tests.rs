use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use super::*;

struct Temp(PathBuf);

impl Temp {
    fn new(name: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("baton-ext-access-{name}-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn put(&self, path: &str, text: impl AsRef<[u8]>) -> &Self {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
        self
    }

    fn has(&self, path: &str) -> bool {
        self.0.join(path).exists()
    }

    fn git(&self, args: &[&str]) -> String {
        let out = Command::new("git").arg("-C").arg(&self.0).args(args).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    fn init(&self) -> &Self {
        self.git(&["init", "-q"]);
        for (key, value) in
            [("core.autocrlf", "false"), ("user.name", "me@home.example"), ("user.email", "me@home.example"), ("commit.gpgsign", "false")]
        {
            self.git(&["config", key, value]);
        }
        self
    }

    fn commit(&self, message: &str) -> String {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-qm", message]);
        self.git(&["rev-parse", "HEAD"])
    }

    /// Asks in the subfolder `sub`. No error may name the folder.
    fn ask_in(&self, sub: &str, allowed: Value, method: &str, params: Value) -> Result<Value, String> {
        let access = Access::new(Permissions::read(allowed.as_object().unwrap()).unwrap());
        let answer = access.run(self.0.join(sub).to_str(), method, &params);
        if let Err(error) = &answer {
            assert!(!error.contains("baton-ext-access-"), "{method}: {error}");
        }
        answer
    }

    fn ask(&self, allowed: Value, method: &str, params: Value) -> Result<Value, String> {
        self.ask_in("", allowed, method, params)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn all() -> Value {
    json!({ "files.read": ["**"], "files.write": ["**"], "git.read": true, "history.read": true })
}

fn protected_error(path: &str) -> Result<Value, String> {
    Err(format!("This file is protected and can't be written: {path}"))
}

fn outside_error(path: &str) -> Result<Value, String> {
    Err(outside(path))
}

#[test]
fn malformed_paths_are_refused() {
    let tmp = Temp::new("form");
    tmp.put("a/b.txt", "x");
    let long = "a/".repeat(MAX_PATH) + "b";
    let wrong = [
        "", "/etc/passwd", "../x", "a/../a/b.txt", "./a", "a//b.txt", "a/", ".", "a\\b.txt", "C:/x", "a/b.txt:stream", "a/b.txt::$DATA",
        "a/b.txt.", "a/b.txt ", "a./b.txt", "a\n", "a\0", &long,
    ];
    for path in wrong {
        for (method, params) in [
            ("files.read", json!({ "path": path })),
            ("files.stat", json!({ "path": path })),
            ("files.write", json!({ "path": path, "text": "" })),
            ("files.trash", json!({ "path": path })),
            ("files.rename", json!({ "from": path, "to": "c" })),
            ("files.rename", json!({ "from": "a/b.txt", "to": path })),
            ("git.diff", json!({ "path": path })),
        ] {
            assert_eq!(tmp.ask(all(), method, params), Err(format!("This path isn't valid: {path}")), "{method}");
        }
    }
    assert_eq!(tmp.ask(all(), "files.read", json!({ "path": "a/b.txt" })), Ok(json!("x")));
}

#[test]
fn protected_names_in_any_spelling() {
    for path in [
        ".git/config", "sub/.git", ".GIT/config", ".baton/x", ".env", "a/.ENV", ".env.local", ".Env.Example", ".envrc", ".netrc", ".npmrc",
        ".pypirc", "id_rsa", "ID_ED25519", "id_ecdsa", "id_dsa", "x.pem", "x.KEY", "x.p12", "x.pfx", "x.keystore", "x.jks", ".ssh/config",
        ".aws/credentials", ".gnupg/x", ".env/x", ".baton-tmp-1-2", ".\u{17f}sh/config", "x.\u{212a}ey", ".g\u{200c}it/config",
    ] {
        assert!(protected(path, Use::Read) && protected(path, Use::Write), "{path}");
    }
    for path in [
        ".claude/settings.json", ".Codex/x", ".gemini/x", ".cursor/x", ".vscode/tasks.json", ".v\u{17f}code/tasks.json", ".husky/pre-commit",
        "sub/.mcp.json", ".idea/x", ".zed/tasks.json", ".githooks/x", "CLAUDE.md", "sub/Agents.md", "GEMINI.md",
    ] {
        assert!(!protected(path, Use::Read) && protected(path, Use::Write), "{path}");
    }
    for path in ["env", ".environment", "git/x", ".gitignore", ".github/workflows/ci.yml", "id_rsa.pub", "key", "pem.txt", "monkey"] {
        assert!(!protected(path, Use::Write), "{path}");
    }
}

#[test]
fn protected_files_stay_closed_with_every_permission() {
    let tmp = Temp::new("protected");
    tmp.put(".env", "SECRET").put("a.txt", "SECRET").put("id_rsa", "SECRET").put("sub/x.pem", "SECRET").put(".vscode/x.json", "SECRET");
    for path in [".env", ".ENV", "id_rsa", "sub/x.pem", ".git/config"] {
        for (method, params) in [
            ("files.read", json!({ "path": path })),
            ("files.stat", json!({ "path": path })),
            ("files.write", json!({ "path": path, "text": "x" })),
            ("files.trash", json!({ "path": path })),
            ("files.rename", json!({ "from": path, "to": "b.txt" })),
            ("files.rename", json!({ "from": "a.txt", "to": path })),
        ] {
            assert_eq!(tmp.ask(all(), method, params), protected_error(path), "{method}");
        }
    }
    assert_eq!(tmp.ask(all(), "files.read", json!({ "path": ".vscode/x.json" })), Ok(json!("SECRET")));
    assert_eq!(tmp.ask(all(), "files.write", json!({ "path": ".vscode/x.json", "text": "" })), protected_error(".vscode/x.json"));
    assert_eq!(tmp.ask(all(), "files.list", json!({})), Ok(json!(["a.txt"])));
    let hits = tmp.ask(all(), "files.search", json!({ "query": "secret" }));
    assert_eq!(hits, Ok(json!([{ "path": "a.txt", "line": 1, "text": "SECRET" }])));
}

#[test]
fn only_granted_patterns() {
    let tmp = Temp::new("patterns");
    tmp.put("a.md", "x").put("docs/b.md", "x").put("docs/deep/c.md", "x").put("docs/d.txt", "x").put("Docs2/e.md", "x");
    let some = json!({ "files.read": ["*.md", "docs/**/*.md"], "files.write": ["out/*"] });
    let list = |params| tmp.ask(some.clone(), "files.list", params);
    assert_eq!(list(json!({})), Ok(json!(["a.md", "docs/b.md", "docs/deep/c.md"])));
    assert_eq!(list(json!({ "glob": "docs/*", "limit": null })), Ok(json!(["docs/b.md"])));
    assert_eq!(list(json!({ "glob": "**/*.MD" })), Ok(json!([])));
    // What isn't shown doesn't count.
    assert_eq!(list(json!({ "glob": "docs/**", "limit": 2 })), Ok(json!(["docs/b.md", "docs/deep/c.md"])));
    assert_eq!(list(json!({ "limit": 0 })), Ok(json!(["a.md"])));
    for wrong in [json!({ "glob": "[" }), json!({ "glob": 1 }), json!({ "glob": "a\\b" }), json!({ "limit": "1" })] {
        assert!(list(wrong.clone()).is_err(), "{wrong}");
    }
    for path in ["docs/d.txt", "Docs2/e.md", "nowhere/x.md"] {
        assert_eq!(tmp.ask(some.clone(), "files.read", json!({ "path": path })), outside_error(path));
        assert_eq!(tmp.ask(some.clone(), "files.stat", json!({ "path": path })), outside_error(path));
    }
    assert_eq!(tmp.ask(some.clone(), "files.write", json!({ "path": "a.md", "text": "" })), outside_error("a.md"));
    assert_eq!(tmp.ask(some.clone(), "files.write", json!({ "path": "out/a/b", "text": "" })), outside_error("out/a/b"));
    assert_eq!(tmp.ask(some.clone(), "files.trash", json!({ "path": "a.md" })), outside_error("a.md"));
    assert_eq!(tmp.ask(some.clone(), "files.write", json!({ "path": "out/a.txt", "text": "1" })), Ok(Value::Null));
    assert_eq!(tmp.ask(some.clone(), "files.rename", json!({ "from": "a.md", "to": "out/a.md" })), outside_error("a.md"));
    assert_eq!(tmp.ask(some, "files.rename", json!({ "from": "out/a.txt", "to": "a.txt" })), outside_error("a.txt"));
    assert!(compile("a[!b]c").unwrap().compile_matcher().is_match("axc"));
    assert!(!compile("a[!b]c").unwrap().compile_matcher().is_match("a/c"));
}

#[test]
fn permissions_and_a_folder_are_needed() {
    let access = |allowed: Value| Access::new(Permissions::read(allowed.as_object().unwrap()).unwrap());
    let error = access(json!({ "files.write": ["**"] })).run(None, "files.read", &json!({ "path": "a" })).unwrap_err();
    assert_eq!(error, "The files.read permission is required. Add it to extension.json, and the user has to allow it.");
    for folder in [None, Some("")] {
        assert_eq!(access(all()).run(folder, "files.list", &json!({})), Err(NO_FOLDER.into()));
    }
    assert!(access(all()).run(Some("/nowhere/at/all"), "files.list", &json!({})).is_err_and(|e| !e.contains("nowhere")));
    assert!(access(all()).run(Some("."), "exec.shell", &json!({})).is_err());
    assert!(access(all()).run(Some("."), "files.read", &json!({})).is_err());
}

#[test]
fn reading_and_stat() {
    let tmp = Temp::new("read");
    tmp.put("full", "a".repeat(MAX_TEXT)).put("over", "a".repeat(MAX_TEXT + 1)).put("bin", b"a\0b").put("latin", b"\xe9").put("dir/x", "1\r\n");
    let read = |path: &str| tmp.ask(all(), "files.read", json!({ "path": path }));
    assert_eq!(read("full").unwrap().as_str().unwrap().len(), MAX_TEXT);
    assert_eq!(read("dir/x"), Ok(json!("1\r\n")));
    for (path, words) in [("over", "1 MB"), ("bin", "UTF-8"), ("latin", "UTF-8"), ("dir", "Not a file"), ("none", "not found"), ("full/x", "not found")] {
        assert!(read(path).is_err_and(|e| e.contains(words) && e.ends_with(path)), "{path}");
    }
    let stat = |path: &str| tmp.ask(all(), "files.stat", json!({ "path": path })).unwrap();
    assert_eq!(stat("dir/x")["size"], 3);
    let now = std::time::SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64;
    assert!(stat("dir/x")["modified"].as_u64().unwrap().abs_diff(now) < 600_000);
    assert_eq!((stat("none"), stat("none/x"), stat("dir")), (Value::Null, Value::Null, Value::Null));
}

#[test]
fn search_options_and_limits() {
    let tmp = Temp::new("search");
    tmp.put("a.txt", "Foo foo\nfood\n").put("b.md", format!("foo{}\n", "é".repeat(1000)));
    let find = |params| tmp.ask(json!({ "files.read": ["**"] }), "files.search", params);
    let lines = |params| find(params).unwrap().as_array().unwrap().iter().map(|hit| hit["line"].as_u64().unwrap()).collect::<Vec<_>>();
    assert_eq!(lines(json!({ "query": "foo", "regex": null })), [1, 2, 1]);
    assert_eq!(lines(json!({ "query": "foo", "limit": 2 })), [1, 2]);
    assert_eq!(lines(json!({ "query": "foo", "wholeWord": true, "glob": "*.txt" })), [1]);
    assert_eq!(lines(json!({ "query": "FOO", "matchCase": true })), [0u64; 0]);
    assert_eq!(lines(json!({ "query": "o{2}d", "regex": true })), [2]);
    assert_eq!(find(json!({ "query": "fooé" })).unwrap()[0]["text"].as_str().unwrap().chars().count(), MAX_LINE_CHARS);
    for wrong in [json!({}), json!({ "query": "" }), json!({ "query": "a".repeat(1001) }), json!({ "query": "(", "regex": true })] {
        assert!(find(wrong.clone()).is_err(), "{wrong}");
    }
}

#[test]
fn writing_and_moving() {
    let tmp = Temp::new("write");
    tmp.put("a.txt", "old").put("dir/x", "x");
    let write = |path: &str, text: &str| tmp.ask(all(), "files.write", json!({ "path": path, "text": text }));
    write("a.txt", "new\r\n").unwrap();
    write("new/deep/b.txt", "b").unwrap();
    assert_eq!(fs::read_to_string(tmp.0.join("a.txt")).unwrap(), "new\r\n");
    assert!(tmp.has("new/deep/b.txt"));
    write("full", &"a".repeat(MAX_TEXT)).unwrap();
    for (path, text) in [("over", "a".repeat(MAX_TEXT + 1)), ("dir", String::new()), ("a.txt/b", String::new())] {
        assert!(write(path, &text).is_err(), "{path}");
    }
    assert!(!tmp.has("over"));

    let rename = |from: &str, to: &str| tmp.ask(all(), "files.rename", json!({ "from": from, "to": to }));
    for (from, to) in [("a.txt", "dir/x"), ("a.txt", "a.txt"), ("a.txt", "dir"), ("dir", "other"), ("none", "other")] {
        assert!(rename(from, to).is_err(), "{from} {to}");
    }
    assert!(!tmp.has("other"));
    rename("a.txt", "moved/to/c.txt").unwrap();
    assert!(!tmp.has("a.txt") && tmp.has("moved/to/c.txt"));
    // The user's trash isn't touched here, so only what is refused.
    for path in ["dir", "none"] {
        assert!(tmp.ask(all(), "files.trash", json!({ "path": path })).is_err(), "{path}");
    }

    // Moving isn't a way to read.
    let some = json!({ "files.read": ["open/*"], "files.write": ["**"] });
    assert!(tmp.ask(some.clone(), "files.rename", json!({ "from": "dir/x", "to": "open/x" })).is_err());
    assert!(tmp.has("dir/x") && !tmp.has("open"));
    tmp.ask(some, "files.rename", json!({ "from": "dir/x", "to": "closed/x" })).unwrap();
}

#[cfg(unix)]
#[test]
fn links_lead_nowhere_else() {
    use std::os::unix::fs::symlink;
    let (tmp, other) = (Temp::new("links"), Temp::new("links-other"));
    other.put("secret", "SECRET");
    tmp.init();
    tmp.put(".env", "SECRET").put("src/a.txt", "a").put("docs/b.txt", "b").put(".husky/x", "x");
    for (to, at) in [
        (".env", "env"), ("src/a.txt", "inside"), ("docs", "src/docs"), (".husky", "hooks"), ("nowhere", "broken"), (".", "loop"),
    ] {
        symlink(tmp.0.join(to), tmp.0.join(at)).unwrap();
    }
    symlink(&other.0, tmp.0.join("out")).unwrap();
    symlink(other.0.join("secret"), tmp.0.join("file")).unwrap();

    for (path, error) in [
        ("env", protected_error("env")), ("loop/.env", protected_error("loop/.env")), ("loop/env", protected_error("loop/env")),
        ("out/secret", outside_error("out/secret")), ("out/new/x", outside_error("out/new/x")), ("file", outside_error("file")),
        ("broken", outside_error("broken")), ("broken/x", outside_error("broken/x")),
    ] {
        for (method, params) in [
            ("files.read", json!({ "path": path })),
            ("files.stat", json!({ "path": path })),
            ("files.write", json!({ "path": path, "text": "x" })),
            ("files.trash", json!({ "path": path })),
            ("files.rename", json!({ "from": path, "to": "moved" })),
            ("files.rename", json!({ "from": "src/a.txt", "to": path })),
            ("git.diff", json!({ "path": path })),
        ] {
            assert_eq!(tmp.ask(all(), method, params), error, "{method} {path}");
        }
    }
    assert!(!other.has("new") && !tmp.has("nowhere"));
    assert_eq!(fs::read_to_string(other.0.join("secret")).unwrap(), "SECRET");
    assert_eq!(tmp.ask(all(), "files.write", json!({ "path": "hooks/pre-commit", "text": "" })), protected_error("hooks/pre-commit"));

    // A link inside the folder is fine where both ends are allowed, but isn't moved or compared.
    assert_eq!(tmp.ask(all(), "files.read", json!({ "path": "inside" })), Ok(json!("a")));
    assert_eq!(tmp.ask(json!({ "files.read": ["inside", "src/**"] }), "files.read", json!({ "path": "src/docs/b.txt" })), outside_error("src/docs/b.txt"));
    for (method, params) in [
        ("files.trash", json!({ "path": "inside" })),
        ("files.rename", json!({ "from": "inside", "to": "moved" })),
        ("git.diff", json!({ "path": "inside" })),
    ] {
        assert!(tmp.ask(all(), method, params).is_err_and(|e| e.contains("Links")), "{method}");
    }
    assert_eq!(tmp.ask(all(), "files.list", json!({})), Ok(json!(["docs/b.txt", "src/a.txt"])));
}

#[test]
fn git_shows_only_the_open_folder_without_protected_files() {
    let tmp = Temp::new("git");
    tmp.init().put("top.txt", "top").put("sub/a.txt", "1\n").put("sub/.env", "SECRET").put("sub/gone.txt", "x").put(".gitignore", "ignored*\n");
    let first = tmp.commit("first");
    tmp.put("top.txt", "changed").put("sub/a.txt", "2\n").put("sub/.env", "SECRET2").put("sub/n.pem", "SECRET").put("sub/ignored.txt", "SECRET");
    tmp.git(&["add", "sub/a.txt"]);
    tmp.put("sub/a.txt", "3\n").put("sub/new.txt", "new");
    fs::remove_file(tmp.0.join("sub/gone.txt")).unwrap();

    let git = json!({ "git.read": true });
    let ask = |method: &str, params| tmp.ask_in("sub", git.clone(), method, params);
    let status = ask("git.status", json!({})).unwrap();
    assert_eq!(status["branch"], tmp.git(&["branch", "--show-current"]).as_str());
    assert_eq!((&status["ahead"], &status["behind"]), (&json!(0), &json!(0)));
    let file = |path: &str, status: &str, staged: bool| json!({ "path": path, "status": status, "staged": staged });
    assert_eq!(status["files"], json!([file("a.txt", "M", true), file("a.txt", "M", false), file("gone.txt", "D", false), file("new.txt", "?", false)]));

    let diff = |params| ask("git.diff", params);
    assert_eq!(diff(json!({ "path": "a.txt" })), Ok(json!({ "before": "2\n", "after": "3\n" })));
    assert_eq!(diff(json!({ "path": "a.txt", "staged": true, "commit": null })), Ok(json!({ "before": "1\n", "after": "2\n" })));
    assert_eq!(diff(json!({ "path": "a.txt", "commit": first })), Ok(json!({ "before": null, "after": "1\n" })));
    assert_eq!(diff(json!({ "path": "new.txt" })), Ok(json!({ "before": null, "after": "new" })));
    assert_eq!(diff(json!({ "path": "gone.txt" })), Ok(json!({ "before": "x", "after": null })));
    for params in [json!({}), json!({ "staged": true }), json!({ "commit": first })] {
        let mut params = params;
        params["path"] = json!(".env");
        assert_eq!(diff(params), protected_error(".env"));
    }
    // Git doesn't show an ignored file, so this isn't a way to read it.
    assert!(diff(json!({ "path": "ignored.txt" })).is_err_and(|e| !e.contains("SECRET")));
    tmp.put("sub/new.txt", "a".repeat(MAX_TEXT + 1));
    assert!(diff(json!({ "path": "new.txt" })).is_err_and(|e| e.contains("1 MB")));

    let files = ask("git.commitFiles", json!({ "hash": first })).unwrap();
    assert_eq!(files, json!([{ "path": "a.txt", "status": "A" }, { "path": "gone.txt", "status": "A" }]));
    // The hash of a file's contents would show them.
    let blob = tmp.git(&["rev-parse", "HEAD:sub/.env"]);
    assert!(ask("git.commitFiles", json!({ "hash": blob })).is_err_and(|e| !e.contains("SECRET")));
    let long = "a".repeat(65);
    for wrong in ["", "abc", "HEAD", "--output=x", "-aaaa", " aaaa", "aaaa\n", "main", "aaaa^", &long] {
        assert!(ask("git.commitFiles", json!({ "hash": wrong })).is_err(), "{wrong:?}");
        assert!(diff(json!({ "path": "a.txt", "commit": wrong })).is_err(), "{wrong:?}");
    }

    let second = tmp.commit("second: words");
    let log = ask("git.log", json!({})).unwrap();
    assert_eq!((&log[0]["hash"], &log[0]["subject"], &log[0]["parents"]), (&json!(second), &json!("second: words"), &json!([first])));
    assert!(log[0]["time"].as_i64().unwrap() > 1_600_000_000_000 && log[0]["refs"].as_array().unwrap().len() == 1);
    assert_eq!(log[0]["author"], "me");
    assert!(!log.to_string().contains("home.example"));
    assert_eq!(ask("git.log", json!({ "skip": 1, "limit": 999 })).unwrap().as_array().unwrap().len(), 1);
    assert_eq!(ask("git.log", json!({ "limit": 1 })).unwrap().as_array().unwrap().len(), 1);
}

#[test]
fn outside_of_a_repository() {
    let tmp = Temp::new("no-git");
    tmp.put("a", "x");
    assert_eq!(tmp.ask(all(), "git.status", json!({})), Ok(Value::Null));
    for (method, params) in
        [("git.log", json!({})), ("git.commitFiles", json!({ "hash": "abcd" })), ("git.diff", json!({ "path": "a" }))]
    {
        assert_eq!(tmp.ask(all(), method, params), Err(NO_REPO.into()), "{method}");
    }
}

#[test]
fn history_without_who_and_protected_files() {
    let tmp = Temp::new("history");
    let entry = |path: &str, time: u64| json!({ "path": path, "who": "Claude", "sessionKey": "k", "kind": "added", "added": 2, "time": time });
    let entries = [entry(".env", 3), entry("a.txt", 2), entry("b.txt", 1), entry("../x", 0)];
    assert_eq!(tmp.ask(all(), "history.list", json!({})), Ok(json!([])));
    tmp.put(".baton/edit-history.json", json!({ "version": 1, "entries": entries }).to_string());
    let one = |path: &str, time: u64| json!({ "path": path, "time": time, "kind": "added", "added": 2, "removed": null });
    assert_eq!(tmp.ask(all(), "history.list", json!({})), Ok(json!([one("a.txt", 2), one("b.txt", 1)])));
    assert_eq!(tmp.ask(all(), "history.list", json!({ "limit": 1 })), Ok(json!([one("a.txt", 2)])));
}

#[test]
fn messages_lose_details() {
    assert_eq!(public("읽지 못했어요: fatal: '/Users/me'".into()), "읽지 못했어요.");
    assert_eq!(public("Not a git repository.".into()), "Not a git repository.");
    assert_eq!(without_address("Kim <kim@a.b> Lee"), "Kim kim Lee");
}
