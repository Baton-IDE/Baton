//! Files, Git and the edit history for extensions, with a permission the user granted. The script and the helper that
//! runs it aren't trusted: every rule is checked here, for each request.
//!
//! A path is checked as asked and once more as where it leads, so a link inside the folder opens nothing.
//! What an extension is told, errors too, has no absolute path of this computer.

use std::fs::{self, Metadata};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

use baton_core::files::{self, FsError};
use baton_core::search::{self, SearchOptions};
use baton_core::{edit_history, git, gitdiff};
use baton_ext::permissions::Permissions;
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use serde_json::{Value, json};

const MAX_TEXT: usize = 1024 * 1024;
const MAX_PATH: usize = 4096;
const MAX_GLOB_CHARS: usize = 200;
const MAX_QUERY_CHARS: usize = 1000;
const MAX_LINE_CHARS: usize = 500;
/// For walking the folder; less than what a page may take.
const WALK_TIME: Duration = Duration::from_secs(20);

pub(crate) const NO_FOLDER: &str = mark!("No folder is open. Open a folder first.");
const NO_REPO: &str = mark!("Not a git repository.");

/// Folders and files that no permission opens, in lower case.
const PROTECTED: &[&str] = &[
    ".git", ".baton", ".ssh", ".aws", ".gnupg", ".env", ".envrc", ".netrc", ".npmrc", ".pypirc", "id_rsa", "id_ed25519",
    "id_ecdsa", "id_dsa",
];
/// `.baton-tmp-`: what core saves, on its way to its place; it may be of a protected file.
const PROTECTED_STARTS: &[&str] = &[".env.", ".baton-tmp-"];
const PROTECTED_ENDS: &[&str] = &[".pem", ".key", ".p12", ".pfx", ".keystore", ".jks"];
/// Settings of tools that run programs, and what coding agents are told to do: not for writing.
const PROTECTED_WRITE: &[&str] = &[
    ".claude", ".codex", ".gemini", ".cursor", ".vscode", ".idea", ".zed", ".husky", ".githooks", ".mcp.json", "claude.md",
    "claude.local.md", "agents.md", "agents.override.md", "gemini.md",
];

#[derive(Clone, Copy, PartialEq)]
enum Use {
    Read,
    Write,
}

/// The permission that `method` needs; `None` when it isn't one of [`Access::run`].
pub(crate) fn permission_of(method: &str) -> Option<&'static str> {
    Some(match method {
        "files.read" | "files.list" | "files.search" | "files.stat" => "files.read",
        "files.write" | "files.rename" | "files.trash" => "files.write",
        "git.status" | "git.log" | "git.commitFiles" | "git.diff" => "git.read",
        "history.list" => "history.read",
        _ => return None,
    })
}

/// What one extension may do, from its start on.
pub(crate) struct Access {
    allowed: Permissions,
    read: GlobSet,
    write: GlobSet,
}

impl Access {
    pub(crate) fn new(allowed: Permissions) -> Self {
        let (read, write) = (glob_set(&allowed.files_read), glob_set(&allowed.files_write));
        Self { allowed, read, write }
    }

    /// Fails without `permission`, for the extension's author.
    pub(crate) fn require(&self, permission: &str) -> Result<(), String> {
        let has = match permission {
            "files.read" => !self.allowed.files_read.is_empty(),
            "files.write" => !self.allowed.files_write.is_empty(),
            "git.read" => self.allowed.git_read,
            "history.read" => self.allowed.history_read,
            "editor.active" => self.allowed.editor_active,
            "socket" => !self.allowed.socket.is_empty(),
            "ipc" => !self.allowed.ipc.is_empty(),
            "server" => self.allowed.server,
            "http" => !self.allowed.http.is_empty(),
            "secrets" => self.allowed.secrets || self.allowed.secrets_read,
            "secrets.read" => self.allowed.secrets_read,
            _ => false,
        };
        if has { Ok(()) } else { Err(t!("The {permission} permission is required. Add it to extension.json, and the user has to allow it.", permission)) }
    }

    /// Answers a request in the open folder. Blocks.
    pub(crate) fn run(&self, folder: Option<&str>, method: &str, params: &Value) -> Result<Value, String> {
        let permission = permission_of(method).ok_or_else(|| t!("This request isn't allowed: {method}", method))?;
        self.require(permission)?;
        let folder = folder.filter(|path| !path.is_empty()).ok_or(baton_i18n::text(NO_FOLDER))?;
        let root = fs::canonicalize(folder).map_err(|_| t!("Couldn't find the workspace folder."))?;
        let at = Folder { access: self, folder, root };
        match method {
            "files.read" => at.read(text(params, "path")?),
            "files.list" => at.list(params),
            "files.search" => at.search(params),
            "files.stat" => at.stat(text(params, "path")?),
            "files.write" => at.write(text(params, "path")?, text(params, "text")?),
            "files.rename" => at.rename(text(params, "from")?, text(params, "to")?),
            "files.trash" => at.trash(text(params, "path")?),
            "git.status" => at.git_status(),
            "git.log" => at.git_log(params),
            "git.commitFiles" => at.git_commit_files(hash(text(params, "hash")?)?),
            "git.diff" => at.git_diff(params),
            _ => at.history(params),
        }
    }

    /// The file that `path` leads to in `root`, a real path, if it exists and `files.read` opens it. Blocks.
    pub(crate) fn readable(&self, root: &Path, path: &str) -> Option<PathBuf> {
        let at = Folder { access: self, folder: "", root: root.to_owned() };
        let real = at.locate(path, Use::Read).ok()?;
        at.file(&real, path).ok()?;
        Some(at.root.join(real))
    }

    /// The database file that `path` leads to in `folder`, a canonical path, if permissions allow it.
    /// Read-only needs `files.read`; `write` needs both `files.read` and `files.write`.
    /// Without `create` the file must exist and be a regular file; with `create` the parent folder must exist. Blocks.
    pub(crate) fn database(&self, folder: Option<&str>, path: &str, write: bool, create: bool) -> Result<PathBuf, String> {
        if create && !write {
            return Err(t!("create can only be used with write.").into());
        }
        self.require("files.read")?;
        if write {
            self.require("files.write")?;
        }
        let folder = folder.filter(|p| !p.is_empty()).ok_or(baton_i18n::text(NO_FOLDER))?;
        let root = fs::canonicalize(folder).map_err(|_| t!("Couldn't find the workspace folder."))?;
        let at = Folder { access: self, folder, root };
        let real = at.locate(path, Use::Read)?;
        if write {
            at.locate(path, Use::Write)?;
        }
        let full = at.root.join(&real);
        match fs::symlink_metadata(&full) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(outside(path));
                }
                if !meta.is_file() {
                    return Err(t!("Not a file: {path}", path));
                }
                Ok(full)
            }
            Err(err) if err.kind() == ErrorKind::NotFound && create => {
                let parent = full.parent().ok_or_else(|| t!("The parent folder doesn't exist: {path}", path))?;
                if !fs::metadata(parent).is_ok_and(|m| m.is_dir()) {
                    return Err(t!("The parent folder doesn't exist: {path}", path));
                }
                Ok(full)
            }
            Err(_) => Err(t!("File not found: {path}", path)),
        }
    }

    fn matches(&self, path: &str, to: Use) -> bool {
        if to == Use::Read { self.read.is_match(path) } else { self.write.is_match(path) }
    }

    /// Whether a path found in the folder, which no link leads to, may be shown.
    fn shows(&self, path: &str) -> bool {
        visible(path) && self.matches(path, Use::Read)
    }
}

/// The folder of one request.
struct Folder<'a> {
    access: &'a Access,
    folder: &'a str,
    root: PathBuf,
}

impl Folder<'_> {
    /// Where `path` really is in the folder, if it is allowed there and as asked.
    fn locate(&self, path: &str, to: Use) -> Result<String, String> {
        let allowed = |one: &str| {
            guard(one, path, to)?;
            if self.access.matches(one, to) { Ok(()) } else { Err(outside(path)) }
        };
        allowed(path)?;
        let real = real_path(&self.root, path).ok_or_else(|| outside(path))?;
        allowed(&real)?;
        Ok(real)
    }

    fn file(&self, real: &str, path: &str) -> Result<Metadata, String> {
        let meta = fs::metadata(self.root.join(real)).map_err(|_| t!("File not found: {path}", path))?;
        if meta.is_file() { Ok(meta) } else { Err(t!("Not a file: {path}", path)) }
    }

    fn is_link(&self, path: &str) -> bool {
        fs::symlink_metadata(self.root.join(path)).is_ok_and(|meta| meta.file_type().is_symlink())
    }

    fn read(&self, path: &str) -> Result<Value, String> {
        let real = self.locate(path, Use::Read)?;
        let too_large = || t!("Files larger than 1 MB can't be read: {path}", path);
        if self.file(&real, path)?.len() > MAX_TEXT as u64 {
            return Err(too_large());
        }
        let content = files::read_file(self.folder, &real).map_err(|e| match e.kind {
            "binary" => t!("Not a text (UTF-8) file: {path}", path),
            "too_large" => too_large(),
            _ => fs_error(e),
        })?;
        if content.text.len() > MAX_TEXT { Err(too_large()) } else { Ok(content.text.into()) }
    }

    fn list(&self, params: &Value) -> Result<Value, String> {
        let glob = glob(params)?;
        let max = count(params, "limit", 5_000, 1, 20_000)?;
        let accept = |path: &str| self.access.shows(path) && glob.as_ref().is_none_or(|glob| glob.is_match(path));
        in_time(|stopped| search::list_files_where(self.folder, max, &accept, stopped)).map(|paths| json!(paths))
    }

    fn search(&self, params: &Value) -> Result<Value, String> {
        let query = text(params, "query")?;
        if query.is_empty() || query.chars().count() > MAX_QUERY_CHARS {
            return Err(t!("The search text must be 1–1,000 characters.").into());
        }
        let glob = glob(params)?;
        let options = SearchOptions {
            case_sensitive: flag(params, "matchCase")?,
            whole_word: flag(params, "wholeWord")?,
            regex: flag(params, "regex")?,
            max_results: Some(count(params, "limit", 200, 1, 2_000)?),
            ..Default::default()
        };
        let accept = |path: &str| self.access.shows(path) && glob.as_ref().is_none_or(|glob| glob.is_match(path));
        in_time(|stopped| search::search_lines(self.folder, query, &options, MAX_LINE_CHARS, &accept, stopped))
            .map(|hits| json!(hits))
    }

    fn stat(&self, path: &str) -> Result<Value, String> {
        let real = self.locate(path, Use::Read)?;
        let Ok(meta) = self.file(&real, path) else { return Ok(Value::Null) };
        let modified = meta.modified().ok().and_then(|time| time.duration_since(UNIX_EPOCH).ok());
        Ok(json!({ "size": meta.len(), "modified": modified.map_or(0, |time| time.as_millis() as u64) }))
    }

    /// Like [`Self::locate`], after making the folders that the file goes in.
    fn make_room(&self, path: &str) -> Result<String, String> {
        let real = self.locate(path, Use::Write)?;
        if let Some(parent) = self.root.join(real).parent() {
            fs::create_dir_all(parent).map_err(|_| t!("Couldn't create the parent folder: {path}", path))?;
        }
        self.locate(path, Use::Write)
    }

    fn write(&self, path: &str, text: &str) -> Result<Value, String> {
        if text.len() > MAX_TEXT {
            return Err(t!("Text larger than 1 MB can't be saved: {path}", path));
        }
        let real = self.make_room(path)?;
        files::write_file(self.folder, &real, text, None).map_err(fs_error)?;
        Ok(Value::Null)
    }

    /// Where the file `path` is that is to be moved away. Not a link: elsewhere it could lead to another file.
    fn movable(&self, path: &str) -> Result<String, String> {
        let real = self.locate(path, Use::Write)?;
        self.file(&real, path)?;
        if self.is_link(path) { Err(t!("Links can't be moved or deleted: {path}", path)) } else { Ok(real) }
    }

    fn rename(&self, from: &str, to: &str) -> Result<Value, String> {
        let real = self.movable(from)?;
        let target = self.locate(to, Use::Write)?;
        // Or a file could be read by moving it to where reading is allowed.
        if self.access.matches(&target, Use::Read) && !self.access.matches(&real, Use::Read) {
            return Err(t!("A file that can't be read can't be moved to a place where it can: {from}", from));
        }
        self.make_room(to)?;
        files::rename_entry(self.folder, &real, to).map_err(fs_error)?;
        Ok(Value::Null)
    }

    fn trash(&self, path: &str) -> Result<Value, String> {
        let real = self.movable(path)?;
        files::trash_entry(self.folder, &real).map_err(fs_error)?;
        Ok(Value::Null)
    }

    /// The opened folder's place in the repository, in front of Git's paths.
    fn prefix(&self) -> Result<String, String> {
        git::prefix(self.folder).map_err(public)?.ok_or_else(|| baton_i18n::text(NO_REPO).into())
    }

    fn git_status(&self) -> Result<Value, String> {
        let status = git::status(self.folder).map_err(public)?;
        if !status.repo {
            return Ok(Value::Null);
        }
        let mut files = Vec::new();
        for file in &status.files {
            let Some(path) = file.path.strip_prefix(&status.prefix).filter(|path| visible(path)) else { continue };
            let mut add = |status: &str, staged: bool| files.push(json!({ "path": path, "status": status, "staged": staged }));
            if file.conflicted {
                add("U", false);
                continue;
            }
            // One that was changed again after staging is there twice.
            for (state, staged) in [(&file.index, true), (&file.worktree, false)] {
                if !state.is_empty() {
                    add(state, staged);
                }
            }
        }
        Ok(json!({ "branch": status.branch, "ahead": status.ahead, "behind": status.behind, "files": files }))
    }

    fn git_log(&self, params: &Value) -> Result<Value, String> {
        let skip = count(params, "skip", 0, 0, u32::MAX as usize)? as u32;
        let limit = count(params, "limit", 50, 1, 200)? as u32;
        let commits = git::log(self.folder, skip, limit).map_err(public)?;
        let one = |c: git::Commit| {
            json!({
                "hash": c.hash, "parents": c.parents, "subject": c.subject, "author": without_address(&c.author),
                "time": c.time.saturating_mul(1000), "refs": c.refs,
            })
        };
        Ok(commits.into_iter().map(one).collect())
    }

    fn git_commit_files(&self, hash: &str) -> Result<Value, String> {
        let prefix = self.prefix()?;
        let files = git::commit_files(self.folder, hash).map_err(public)?;
        let shown = files.iter().filter_map(|file| {
            let path = file.path.strip_prefix(&prefix).filter(|path| visible(path))?;
            Some(json!({ "path": path, "status": file.status }))
        });
        Ok(shown.collect())
    }

    fn git_diff(&self, params: &Value) -> Result<Value, String> {
        let path = text(params, "path")?;
        let staged = flag(params, "staged")?;
        let commit = optional(params, "commit").map(|_| hash(text(params, "commit")?)).transpose()?;
        guard(path, path, Use::Read)?;
        let real = real_path(&self.root, path).ok_or_else(|| outside(path))?;
        guard(&real, path, Use::Read)?;
        let prefix = self.prefix()?;

        let texts = if let Some(commit) = commit {
            git::diff_commit_texts(self.folder, commit, &format!("{prefix}{path}"), None).map_err(public)?
        } else {
            // Git compares the link itself, but the file it leads to would be read.
            if !staged && self.is_link(path) {
                return Err(t!("Links can't be compared: {path}", path));
            }
            let texts = gitdiff::diff_texts(self.folder, path, staged).map_err(fs_error)?;
            // This permission is for what Git shows: a new file, but not an ignored one.
            if !staged && texts.original.is_none() && texts.modified.is_some() {
                let status = git::status(self.folder).map_err(public)?;
                let asked = format!("{prefix}{path}");
                if !status.files.iter().any(|file| file.path == asked) {
                    return Err(t!("Git doesn't track this file: {path}", path));
                }
            }
            texts
        };
        if texts.binary {
            return Err(t!("Can't compare this file because it isn't text or is too large: {path}", path));
        }
        if [&texts.original, &texts.modified].into_iter().flatten().any(|text| text.len() > MAX_TEXT) {
            return Err(t!("Files larger than 1 MB can't be compared: {path}", path));
        }
        Ok(json!({ "before": texts.original, "after": texts.modified }))
    }

    fn history(&self, params: &Value) -> Result<Value, String> {
        let limit = count(params, "limit", 50, 1, edit_history::MAX_ENTRIES)?;
        let entries = edit_history::load(self.folder).map_err(public)?.entries;
        let shown = entries.iter().filter(|entry| visible(&entry.path)).take(limit);
        let one = |e: &edit_history::EditEntry| {
            json!({ "path": e.path, "time": e.time, "kind": e.kind, "added": e.added, "removed": e.removed })
        };
        Ok(shown.map(one).collect())
    }
}

/// Fails if nothing at or below `path` in `root`, a real path, can ever be read. Whether it exists isn't told. Blocks.
pub(crate) fn check_place(root: &Path, path: &str) -> Result<(), String> {
    guard(path, path, Use::Read)?;
    let real = real_path(root, path).ok_or_else(|| outside(path))?;
    guard(&real, path, Use::Read)
}

fn outside(path: &str) -> String {
    t!("This path isn't allowed: {path}", path)
}

/// Relative and `/`-separated, without what Windows would read as another name (`a.`, `a `, `a:b`).
fn well_formed(path: &str) -> bool {
    path.len() <= MAX_PATH
        && !path.contains(|c: char| c.is_control() || matches!(c, '\\' | ':'))
        && path.split('/').all(|part| !part.is_empty() && !part.ends_with(['.', ' ']))
}

/// As the file systems of macOS and Windows compare names. There `ſ` is an `s` and the Kelvin sign a `k`; older macOS
/// disks also skip invisible characters.
fn folded(name: &str) -> String {
    let skipped = |c: &char| matches!(c, '\u{200c}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{206a}'..='\u{206f}' | '\u{feff}');
    name.chars().filter(|c| !skipped(c)).collect::<String>().to_uppercase().to_lowercase()
}

/// Whether any part of the path is protected: a folder with such a name counts like a file.
fn protected(path: &str, to: Use) -> bool {
    path.split('/').any(|part| {
        let name = folded(part);
        PROTECTED.contains(&name.as_str())
            || PROTECTED_STARTS.iter().any(|start| name.starts_with(start))
            || PROTECTED_ENDS.iter().any(|end| name.ends_with(end))
            || (to == Use::Write && PROTECTED_WRITE.contains(&name.as_str()))
    })
}

fn visible(path: &str) -> bool {
    well_formed(path) && !protected(path, Use::Read)
}

/// Checks `path`; the error is about `asked`, which may be a link to it.
fn guard(path: &str, asked: &str, to: Use) -> Result<(), String> {
    if !well_formed(path) {
        return Err(t!("This path isn't valid: {asked}", asked));
    }
    if protected(path, to) { Err(t!("This file is protected and can't be written: {asked}", asked)) } else { Ok(()) }
}

/// Where `path` leads, relative to `root`; what doesn't exist yet stays as asked. `None` when it leaves the folder or
/// a link in it is broken.
fn real_path(root: &Path, path: &str) -> Option<String> {
    let parts: Vec<&str> = path.split('/').collect();
    for known in (0..=parts.len()).rev() {
        let mut there = root.to_path_buf();
        there.extend(&parts[..known]);
        match fs::symlink_metadata(&there) {
            Ok(_) => {}
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => continue,
            Err(_) => return None,
        }
        let there = fs::canonicalize(&there).ok()?;
        let inside = there.strip_prefix(root).ok()?;
        let mut real = inside.components().map(|part| part.as_os_str().to_str()).collect::<Option<Vec<_>>>()?;
        real.extend(&parts[known..]);
        return Some(real.join("/"));
    }
    None
}

/// `*` stays in one folder, `**` doesn't. Case matters on every system.
fn compile(pattern: &str) -> Option<globset::Glob> {
    GlobBuilder::new(pattern).literal_separator(true).backslash_escape(false).build().ok()
}

/// One that isn't a glob allows nothing.
fn glob_set(patterns: &[String]) -> GlobSet {
    let mut set = GlobSetBuilder::new();
    for glob in patterns.iter().filter_map(|one| compile(one)) {
        set.add(glob);
    }
    set.build().unwrap_or_default()
}

/// The extension's own filter.
fn glob(params: &Value) -> Result<Option<globset::GlobMatcher>, String> {
    if optional(params, "glob").is_none() {
        return Ok(None);
    }
    let pattern = text(params, "glob")?;
    let short = pattern.chars().count() <= MAX_GLOB_CHARS && !pattern.contains('\\');
    let glob = short.then(|| compile(pattern)).flatten();
    glob.map(|glob| Some(glob.compile_matcher())).ok_or_else(|| t!("The glob pattern isn't valid.").into())
}

/// Runs a walk through the folder that ends when it takes too long.
fn in_time<T>(walk: impl FnOnce(&dyn Fn() -> bool) -> Result<T, FsError>) -> Result<T, String> {
    let end = Instant::now() + WALK_TIME;
    let stopped = || Instant::now() >= end;
    let found = walk(&stopped).map_err(fs_error)?;
    if stopped() { Err(t!("The folder is too large to search completely. Narrow the search.").into()) } else { Ok(found) }
}

/// Core's message without the details after it, which may be Git's or the system's words with absolute paths.
fn public(message: String) -> String {
    match message.split_once(": ") {
        Some((what, _)) => format!("{}.", what.trim_end_matches('.')),
        None => message,
    }
}

fn fs_error(error: FsError) -> String {
    public(error.message)
}

/// Some use their address as their name.
fn without_address(author: &str) -> String {
    let word = |word: &str| match word.split_once('@') {
        Some((name, _)) => name.trim_start_matches('<').to_owned(),
        None => word.to_owned(),
    };
    author.split_whitespace().map(word).collect::<Vec<_>>().join(" ")
}

/// Never something that Git could take for an option or another kind of name.
fn hash(text: &str) -> Result<&str, String> {
    let valid = (4..=64).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_hexdigit());
    if valid { Ok(text) } else { Err(t!("The commit hash isn't valid.").into()) }
}

fn optional<'a>(params: &'a Value, name: &str) -> Option<&'a Value> {
    params.get(name).filter(|value| !value.is_null())
}

fn text<'a>(params: &'a Value, name: &str) -> Result<&'a str, String> {
    params.get(name).and_then(Value::as_str).ok_or_else(|| t!("The value of {name} must be a string.", name))
}

fn flag(params: &Value, name: &str) -> Result<bool, String> {
    let Some(value) = optional(params, name) else { return Ok(false) };
    value.as_bool().ok_or_else(|| t!("The value of {name} must be true or false.", name))
}

/// A number brought into the range.
fn count(params: &Value, name: &str, default: usize, min: usize, max: usize) -> Result<usize, String> {
    let Some(value) = optional(params, name) else { return Ok(default) };
    let number = value.as_f64().ok_or_else(|| t!("The value of {name} must be a number.", name))?;
    Ok(number.clamp(min as f64, max as f64) as usize)
}

#[cfg(test)]
#[path = "ext_access_tests.rs"]
mod tests;
