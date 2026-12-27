//! What an extension with code may do beyond its own views, commands and storage: `contributes.code.permissions`.
//!
//! The manifest *requests*, the user *grants*, and only what is in both is allowed ([`Permissions::allowed_by`]).
//! So an update that requests more goes on with what it had until the user agrees.

use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value, json};

use crate::origin;

/// Apps on this computer that extensions may connect to, by the names used in the manifest and in `ipc.connect`. Only those
/// that can't be made to run programs or to give away more than their user agreed to: never Docker or the like.
pub const IPC_APPS: &[&str] = &["discord"];

const MAX_PATTERNS: usize = 50;
const MAX_PATTERN_CHARS: usize = 200;

/// Every permission of this interface. A new one is added here, in [`Permissions::read`] and in [`Permissions::to_map`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Permissions {
    /// Globs of paths in the folder, `/`-separated; `**` is every file.
    pub files_read: Vec<String>,
    pub files_write: Vec<String>,
    pub git_read: bool,
    pub history_read: bool,
    pub editor_active: bool,
    /// Origins that requests may go to, see [`origin`]; [`origin::ASK`] for others the user is asked about.
    pub http: Vec<String>,
    /// Servers that sockets may be opened to, written `host:port`; [`origin::ASK`] too.
    pub socket: Vec<String>,
    /// Of [`IPC_APPS`].
    pub ipc: Vec<String>,
    /// Web servers that only this computer can connect to.
    pub server: bool,
    /// Running from Baton's start on, without a view of it being opened first.
    pub background: bool,
    /// Passwords, which Baton puts into requests without showing them.
    pub secrets: bool,
    /// Reading them as well.
    pub secrets_read: bool,
}

impl Permissions {
    /// From the manifest. The error is for the extension's author; a permission of a newer Baton is one too.
    pub fn read(map: &Map<String, Value>) -> Result<Self, String> {
        let mut all = Self::default();
        for (name, value) in map {
            match name.as_str() {
                "files.read" => all.files_read = patterns(name, value)?,
                "files.write" => all.files_write = patterns(name, value)?,
                "git.read" => all.git_read = flag(name, value)?,
                "history.read" => all.history_read = flag(name, value)?,
                "editor.active" => all.editor_active = flag(name, value)?,
                "http" => all.http = addresses(name, value, origin::is_pattern)?,
                "socket" => all.socket = addresses(name, value, origin::is_address_pattern)?,
                "ipc" => all.ipc = apps(name, value)?,
                "server" => all.server = flag(name, value)?,
                "background" => all.background = flag(name, value)?,
                "secrets" => all.secrets = flag(name, value)?,
                "secrets.read" => all.secrets_read = flag(name, value)?,
                _ => return Err(t!("This version of Baton has no permission called {name}", name)),
            }
        }
        Ok(all)
    }

    /// What was granted, as it was saved: whatever can't be read isn't granted.
    pub fn read_granted(map: &Map<String, Value>) -> Self {
        let one = |(name, value): (&String, &Value)| Self::read(&Map::from_iter([(name.clone(), value.clone())])).ok();
        map.iter().filter_map(one).fold(Self::default(), |all, one| all.with(&one))
    }

    /// As in the manifest, without what isn't asked for.
    pub fn to_map(&self) -> Map<String, Value> {
        let lists = [("files.read", &self.files_read), ("files.write", &self.files_write), ("http", &self.http), ("socket", &self.socket), ("ipc", &self.ipc)];
        let flags = [
            ("git.read", self.git_read),
            ("history.read", self.history_read),
            ("editor.active", self.editor_active),
            ("server", self.server),
            ("secrets", self.secrets),
            ("secrets.read", self.secrets_read),
            ("background", self.background),
        ];
        let lists = lists.into_iter().filter(|(_, list)| !list.is_empty()).map(|(name, list)| (name.to_owned(), json!(list)));
        lists.chain(flags.into_iter().filter(|(_, on)| *on).map(|(name, _)| (name.to_owned(), json!(true)))).collect()
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// The part of what is requested that was granted.
    pub fn allowed_by(&self, granted: &Self) -> Self {
        self.each(granted, |list, other| list.iter().filter(|one| other.contains(one)).cloned().collect(), |a, b| a && b)
    }

    /// The part of what is requested that wasn't granted.
    pub fn missing_from(&self, granted: &Self) -> Self {
        self.each(granted, |list, other| list.iter().filter(|one| !other.contains(one)).cloned().collect(), |a, b| a && !b)
    }

    /// Both together.
    pub fn with(&self, other: &Self) -> Self {
        let join = |list: &[String], other: &[String]| {
            let new = other.iter().filter(|one| !list.contains(one));
            list.iter().chain(new).cloned().collect()
        };
        self.each(other, join, |a, b| a || b)
    }

    fn each(&self, other: &Self, lists: impl Fn(&[String], &[String]) -> Vec<String>, flags: impl Fn(bool, bool) -> bool) -> Self {
        Self {
            files_read: lists(&self.files_read, &other.files_read),
            files_write: lists(&self.files_write, &other.files_write),
            git_read: flags(self.git_read, other.git_read),
            history_read: flags(self.history_read, other.history_read),
            editor_active: flags(self.editor_active, other.editor_active),
            http: lists(&self.http, &other.http),
            socket: lists(&self.socket, &other.socket),
            ipc: lists(&self.ipc, &other.ipc),
            server: flags(self.server, other.server),
            background: flags(self.background, other.background),
            secrets: flags(self.secrets, other.secrets),
            secrets_read: flags(self.secrets_read, other.secrets_read),
        }
    }
}

impl<'de> Deserialize<'de> for Permissions {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::read(&Map::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}

fn flag(name: &str, value: &Value) -> Result<bool, String> {
    value.as_bool().ok_or_else(|| t!("The {name} permission must be true or false.", name))
}

fn patterns(name: &str, value: &Value) -> Result<Vec<String>, String> {
    list(value, &|why| t!("The {name} permission has a path that isn't valid: {why}", name, why), |one| {
        let part = |part: &str| !part.is_empty() && part != "." && part != "..";
        !one.contains(|c: char| c.is_control() || matches!(c, '\\' | ':')) && one.split('/').all(part)
    })
}

fn addresses(name: &str, value: &Value, right: fn(&str) -> bool) -> Result<Vec<String>, String> {
    list(value, &|why| t!("The {name} permission has an address that isn't valid: {why}", name, why), |one| one == origin::ASK || right(one))
}

fn apps(name: &str, value: &Value) -> Result<Vec<String>, String> {
    list(value, &|why| t!("The {name} permission lists an app this version of Baton can't connect to: {why}", name, why), |one| IPC_APPS.contains(&one))
}

fn list(value: &Value, wrong: &dyn Fn(&str) -> String, right: impl Fn(&str) -> bool) -> Result<Vec<String>, String> {
    let list: Vec<String> = serde_json::from_value(value.clone()).map_err(|_| wrong(t!("Use a list of strings.")))?;
    if list.len() > MAX_PATTERNS {
        return Err(wrong(t!("Up to 50 can be listed.")));
    }
    let mut seen = Vec::with_capacity(list.len());
    for one in list {
        if one.chars().count() > MAX_PATTERN_CHARS || !right(&one) {
            return Err(wrong(&one));
        }
        if !seen.contains(&one) {
            seen.push(one);
        }
    }
    Ok(seen)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(value: Value) -> Result<Permissions, String> {
        Permissions::read(value.as_object().unwrap())
    }

    #[test]
    fn requests_are_read_and_checked() {
        let all = json!({
            "files.read": ["**/*.rs", "docs/**"], "files.write": ["TODO.md"], "git.read": true, "history.read": true, "editor.active": true,
            "http": ["https://api.github.com", "ask"], "socket": ["localhost:*", "ask"], "ipc": ["discord"], "server": true, "secrets": true, "secrets.read": true, "background": true
        });
        let read_all = read(all.clone()).unwrap();
        assert_eq!(read_all.files_read, ["**/*.rs", "docs/**"]);
        assert_eq!(Value::Object(read_all.to_map()), all);
        assert!(read(json!({})).unwrap().is_empty());
        assert!(read(json!({ "git.read": false, "files.read": [] })).unwrap().to_map().is_empty());
        assert_eq!(read(json!({ "files.read": ["a", "a"] })).unwrap().files_read, ["a"]);
        for wrong in [
            json!({ "socket": true }),
            json!({ "socket": ["https://a.b"] }),
            json!({ "ipc": true }),
            json!({ "ipc": ["docker"] }),
            json!({ "ipc": ["ask"] }),
            json!({ "chat.insert": true }),
            json!({ "http": ["https://a.b/path"] }),
            json!({ "http": "ask" }),
            json!({ "git.read": "yes" }),
            json!({ "files.read": "**" }),
            json!({ "files.read": [1] }),
            json!({ "files.read": vec!["a"; 51] }),
            json!({ "files.read": ["a".repeat(201)] }),
        ] {
            assert!(read(wrong.clone()).is_err(), "{wrong}");
        }
        for path in ["", "/etc/passwd", "../x", "a/../b", "a//b", "a/", "./a", "C:/x", "a\\b", "a\nb"] {
            assert!(read(json!({ "files.read": [path] })).is_err(), "{path:?}");
        }
    }

    #[test]
    fn only_what_is_requested_and_granted_is_allowed() {
        let old = read(json!({ "files.read": ["*.rs"], "git.read": true })).unwrap();
        let new = read(json!({ "files.read": ["*.rs", "**"], "files.write": ["*.md"], "editor.active": true })).unwrap();
        assert_eq!(new.allowed_by(&old), read(json!({ "files.read": ["*.rs"] })).unwrap());
        let missing = new.missing_from(&old);
        assert_eq!(missing, read(json!({ "files.read": ["**"], "files.write": ["*.md"], "editor.active": true })).unwrap());
        assert!(new.missing_from(&new).is_empty() && new.allowed_by(&Permissions::default()).is_empty());
        assert!(new.missing_from(&old.with(&missing)).is_empty());
        let saved = json!({ "files.read": ["*.rs", "*.rs"], "git.read": "?", "later": true });
        assert_eq!(Permissions::read_granted(saved.as_object().unwrap()), read(json!({ "files.read": ["*.rs"] })).unwrap());
    }
}
