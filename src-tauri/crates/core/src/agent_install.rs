//! Baton-managed npm agent installations.
//!
//! Installs supported npm-packaged agents (`claude`, `codex`, `dsh`, `opencode`)
//! into `<data dir>/agents/<id>/<version>/` with an atomic `current.json` pointer,
//! resolves how to launch them (Baton's copy vs the user's system installation),
//! checks npm for newer versions, and updates without disturbing busy turns.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::watch;

use crate::agents::{self, AgentDef};
use crate::atomic::write_atomic_bytes;
use crate::context::Core;
use crate::extensions::valid_rel_path;
use crate::hub::Hub;
use crate::lang_servers::{
    self, candidates_on_path_with, find_first_on_path, format_stderr_tail, is_cmd_or_bat, random_hex,
    resolve_npm_bin, resolve_windows_command, run_command, set_executable_if_unix, CmdError, INSTALL_CMD_TIMEOUT,
};
use crate::shell_env;

const AGENTS_DIR: &str = "agents";
const CURRENT_FILE: &str = "current.json";
const CODEX_BUNDLED_JS: &str = "node_modules/@openai/codex/bin/codex.js";
const OPENCODE_MIN_BIN_BYTES: u64 = 1024 * 1024;
const VERIFY_TIMEOUT: Duration = Duration::from_secs(15);
const SYSTEM_VERSION_TIMEOUT: Duration = Duration::from_secs(5);
const REGISTRY_BASE_URL: &str = "https://registry.npmjs.org";
const REGISTRY_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ManagedKind {
    /// JavaScript entry point launched with `node <script>`.
    Node,
    /// Native executable launched directly.
    NativeBin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ManagedSpec {
    pub id: &'static str,
    pub package: &'static str,
    pub bin: &'static str,
    pub tested_version: &'static str,
    pub ignore_scripts: bool,
    pub(crate) kind: ManagedKind,
}

/// Built-in npm-packaged agents Baton can install into its own data folder.
/// Tested versions live here; raise them together with `docs/acp-agents.md` and
/// `native/crates/model/tests/acp/<agent>.json`.
pub const MANAGED_SPECS: &[ManagedSpec] = &[
    ManagedSpec {
        id: "claude",
        package: "@agentclientprotocol/claude-agent-acp",
        bin: "claude-agent-acp",
        tested_version: "0.120.1",
        ignore_scripts: true,
        kind: ManagedKind::Node,
    },
    ManagedSpec {
        id: "codex",
        package: "@agentclientprotocol/codex-acp",
        bin: "codex-acp",
        tested_version: "2.18.0",
        ignore_scripts: true,
        kind: ManagedKind::Node,
    },
    ManagedSpec {
        id: "dsh",
        package: "@deepseek-ai/dsh",
        bin: "dsh",
        tested_version: "0.2.1-rc.2",
        ignore_scripts: false,
        kind: ManagedKind::Node,
    },
    ManagedSpec {
        id: "opencode",
        package: "opencode-ai",
        bin: "opencode",
        tested_version: "1.19.6",
        ignore_scripts: false,
        kind: ManagedKind::NativeBin,
    },
];

/// Look up the managed specification for an agent id.
pub fn spec(agent_id: &str) -> Option<&'static ManagedSpec> {
    MANAGED_SPECS.iter().find(|s| s.id == agent_id)
}

/// Whether `def` is one of the four managed agents AND still uses its built-in
/// launch command (a user-edited command is left alone).
pub fn is_managed_def(def: &AgentDef) -> Option<&'static ManagedSpec> {
    let s = spec(&def.id)?;
    let matches = match s.id {
        "claude" | "codex" => {
            def.command == "npx" && agents::adapter_pin(def).is_some_and(|(pkg, _)| pkg == s.package)
        }
        "dsh" => def.command == "dsh",
        "opencode" => def.command == "opencode",
        _ => false,
    };
    matches.then_some(s)
}

// ---------- strict semver with prerelease ordering ----------

#[derive(Debug, Clone, PartialEq, Eq)]
enum PreIdent {
    Num(u64),
    Alpha(String),
}

impl Ord for PreIdent {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Num(a), Self::Num(b)) => a.cmp(b),
            (Self::Num(_), Self::Alpha(_)) => Ordering::Less,
            (Self::Alpha(_), Self::Num(_)) => Ordering::Greater,
            (Self::Alpha(a), Self::Alpha(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for PreIdent {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    major: u64,
    minor: u64,
    patch: u64,
    pre: Vec<PreIdent>,
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (self.pre.is_empty(), other.pre.is_empty()) {
                (true, true) => Ordering::Equal,
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                (false, false) => self.pre.cmp(&other.pre),
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn parse_numeric_part(part: &str) -> Option<u64> {
    if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if part.len() > 1 && part.starts_with('0') {
        return None;
    }
    part.parse().ok()
}

/// Strict semver parser (`x.y.z` or `x.y.z-prerelease`). Rejects ranges, tags,
/// build metadata (`+`), URLs, paths, and whitespace.
pub fn parse_semver(raw: &str) -> Option<SemVer> {
    if raw.is_empty() || raw.len() > 128 {
        return None;
    }
    let (core, pre_raw) = match raw.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (raw, None),
    };
    let mut parts = core.split('.');
    let major = parse_numeric_part(parts.next()?)?;
    let minor = parse_numeric_part(parts.next()?)?;
    let patch = parse_numeric_part(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }
    let mut pre = Vec::new();
    if let Some(pre_str) = pre_raw {
        if pre_str.is_empty() {
            return None;
        }
        for ident in pre_str.split('.') {
            if ident.is_empty() || !ident.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                return None;
            }
            if ident.bytes().all(|b| b.is_ascii_digit()) {
                pre.push(PreIdent::Num(parse_numeric_part(ident)?));
            } else {
                pre.push(PreIdent::Alpha(ident.to_string()));
            }
        }
    }
    Some(SemVer { major, minor, patch, pre })
}

pub fn is_valid_version(raw: &str) -> bool {
    parse_semver(raw).is_some()
}

// ---------- public data types ----------

/// Which copy of a managed agent Baton runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentRuntime {
    Baton,
    System,
}

impl AgentRuntime {
    pub fn from_setting(value: Option<&str>) -> Self {
        match value {
            Some("system") => Self::System,
            _ => Self::Baton,
        }
    }

    pub fn as_setting(self) -> Option<&'static str> {
        match self {
            Self::Baton => None,
            Self::System => Some("system"),
        }
    }
}

/// System-installed executable found on PATH for a managed agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemAgent {
    pub path: String,
    pub version: Option<String>,
}

/// Installed copy and runtime choice of one managed agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentVersion {
    pub agent_id: String,
    pub name: String,
    pub runtime: AgentRuntime,
    pub version: Option<String>,
    pub system: Option<SystemAgent>,
    pub tested: String,
}

/// Result of checking npm for a newer version of an installed managed agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentUpdate {
    pub agent_id: String,
    pub name: String,
    pub current: String,
    pub latest: Option<String>,
    pub newer: bool,
}

/// Result of updating a managed agent to a new version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateOutcome {
    pub old_still_running: bool,
}

// ---------- on-disk layout (`<data>/agents/<id>/current.json`) ----------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct CurrentMeta {
    version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    script: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bin: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledCopy {
    pub version: String,
    pub version_dir: PathBuf,
    pub entry_path: PathBuf,
    pub(crate) kind: ManagedKind,
}

impl InstalledCopy {
    /// For Codex: `<version_dir>/node_modules/@openai/codex/bin/codex.js` if present.
    pub fn bundled_codex_js(&self) -> Option<PathBuf> {
        let p = self.version_dir.join(CODEX_BUNDLED_JS);
        p.is_file().then_some(p)
    }
}

fn agents_root(data_dir: &Path) -> PathBuf {
    data_dir.join(AGENTS_DIR)
}

fn agent_dir(data_dir: &Path, agent_id: &str) -> PathBuf {
    agents_root(data_dir).join(agent_id)
}

fn current_json_path(data_dir: &Path, agent_id: &str) -> PathBuf {
    agent_dir(data_dir, agent_id).join(CURRENT_FILE)
}

/// Read and verify the current Baton-installed copy of `agent_id`, if valid on disk.
pub fn read_current(data_dir: &Path, agent_id: &str) -> Option<InstalledCopy> {
    let s = spec(agent_id)?;
    let bytes = std::fs::read(current_json_path(data_dir, agent_id)).ok()?;
    let meta: CurrentMeta = serde_json::from_slice(&bytes).ok()?;
    parse_semver(&meta.version)?;
    let (kind, rel) = match (s.kind, meta.script.as_deref(), meta.bin.as_deref()) {
        (ManagedKind::Node, Some(script), None) => (ManagedKind::Node, script),
        (ManagedKind::NativeBin, None, Some(bin)) => (ManagedKind::NativeBin, bin),
        _ => return None,
    };
    if !valid_rel_path(rel) {
        return None;
    }
    let version_dir = agent_dir(data_dir, agent_id).join(&meta.version);
    let entry_path = version_dir.join(rel);
    if !entry_path.is_file() {
        return None;
    }
    if s.id == "codex" && !version_dir.join(CODEX_BUNDLED_JS).is_file() {
        return None;
    }
    Some(InstalledCopy { version: meta.version, version_dir, entry_path, kind })
}

/// Best-effort startup sweep of `.tmp-*` folders and version directories that are no longer
/// referenced by `current.json`. Never call while agents are running. They are only renamed here,
/// so that nothing uses them any more; deleting the returned folders (hundreds of MB) is left to
/// [`delete_all`] on another thread.
pub fn retire_stale(data_dir: &Path) -> Vec<PathBuf> {
    let mut retired = Vec::new();
    let root = agents_root(data_dir);
    let Ok(agents_rd) = std::fs::read_dir(&root) else { return retired };
    for agent_entry in agents_rd.flatten() {
        let dir = agent_entry.path();
        if !dir.is_dir() {
            continue;
        }
        let current_version = std::fs::read(dir.join(CURRENT_FILE))
            .ok()
            .and_then(|b| serde_json::from_slice::<CurrentMeta>(&b).ok())
            .filter(|m| is_valid_version(&m.version))
            .map(|m| m.version);
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name == CURRENT_FILE {
                continue;
            }
            if name.starts_with(".tmp-") {
                retired.push(path);
            } else if path.is_dir() && current_version.as_deref() != Some(name.as_ref()) {
                let aside = dir.join(format!(".tmp-old-{}", random_hex()));
                if std::fs::rename(&path, &aside).is_ok() {
                    retired.push(aside);
                }
            }
        }
    }
    retired
}

/// Deletes what [`retire_stale`] returned; what can't be deleted is tried again at the next start.
pub fn delete_all(paths: &[PathBuf]) {
    for path in paths {
        let _ = if path.is_dir() { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) };
    }
}

/// Version to install on first install: the newer of the tested constant and
/// any pinned version in `def` (`agents::adapter_pin`). For `dsh` and `opencode`,
/// always the tested constant.
pub fn first_install_version(spec: &ManagedSpec, def: &AgentDef) -> String {
    if matches!(spec.id, "claude" | "codex") {
        if let Some((pkg, pin)) = agents::adapter_pin(def) {
            if pkg == spec.package {
                if let (Some(pin_v), Some(tested_v)) = (parse_semver(&pin), parse_semver(spec.tested_version)) {
                    if pin_v > tested_v {
                        return pin;
                    }
                }
            }
        }
    }
    spec.tested_version.to_string()
}

// ---------- PATH lookup helpers ----------

fn find_node(path_env: Option<&OsStr>) -> Option<PathBuf> {
    if cfg!(windows) {
        candidates_on_path_with("node", path_env, true, None)
            .into_iter()
            .find(|p| !is_cmd_or_bat(p))
    } else {
        find_first_on_path("node", path_env)
    }
}

/// Find the system-installed `codex` CLI on `path_env`.
/// `codex-acp` spawns `CODEX_PATH` with `cross-spawn` on Windows, so both
/// `.exe` and `.cmd` shims work; skip bare extensionless files on Windows.
pub fn find_system_codex(path_env: &OsStr) -> Option<PathBuf> {
    find_system_with_mode("codex", Some(path_env), cfg!(windows))
}

fn find_system_with_mode(program: &str, path_env: Option<&OsStr>, windows_mode: bool) -> Option<PathBuf> {
    if windows_mode {
        candidates_on_path_with(program, path_env, true, None)
            .into_iter()
            .find(|p| p.extension().is_some())
    } else {
        candidates_on_path_with(program, path_env, false, None).into_iter().next()
    }
}

/// Find the user's system-installed program for a managed agent.
pub fn find_system_agent(agent_id: &str, path_env: Option<&OsStr>) -> Option<PathBuf> {
    let dirs = path_env?;
    match agent_id {
        "claude" => agents::find_system_claude(dirs),
        "codex" => find_system_codex(dirs),
        "dsh" => find_system_with_mode("dsh", Some(dirs), cfg!(windows)),
        "opencode" => find_system_with_mode("opencode", Some(dirs), cfg!(windows)),
        _ => None,
    }
}

// ---------- unified command resolution ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandKind<'a> {
    Acp,
    Login { extra_args: Option<&'a [String]> },
    Usage,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCommand {
    pub program: String,
    pub args: Vec<String>,
    pub extra_env: Vec<(String, String)>,
    pub used_baton_copy: bool,
    pub install_in_background: bool,
}

/// Return the arguments following `<package>@<version>` in an `npx` arg list.
fn trailing_args_after_pin(args: &[String], package: &str) -> Option<Vec<String>> {
    let pos = args.iter().position(|a| {
        let Some(at) = a.rfind('@').filter(|&i| i > 0) else { return false };
        &a[..at] == package && is_valid_version(&a[at + 1..])
    })?;
    Some(args[pos + 1..].to_vec())
}

fn raw_usage_args(def: &AgentDef) -> Vec<String> {
    if !def.usage_app_server.is_empty() {
        def.usage_app_server.clone()
    } else {
        def.usage_args.clone()
    }
}

fn command_exists_on(command: &str, path_env: Option<&OsStr>) -> bool {
    let path = Path::new(command);
    if path.components().count() > 1 {
        return path.is_file();
    }
    find_system_with_mode(command, path_env, cfg!(windows)).is_some()
}

/// Pure command resolution used everywhere an `AgentDef` is launched (`Hub::runtime`,
/// `Hub::start_usage_read`, `ops::login_command`).
pub fn resolve_command_with(
    def: &AgentDef,
    kind: CommandKind<'_>,
    managed_agents: bool,
    data_dir: &Path,
    path_env: Option<&OsStr>,
    process_env: impl Fn(&str) -> bool,
) -> ResolvedCommand {
    let legacy_args = |def: &AgentDef, kind: CommandKind<'_>| match kind {
        CommandKind::Acp => def.args.clone(),
        CommandKind::Login { extra_args: Some(extra) } => def.args.iter().chain(extra).cloned().collect(),
        CommandKind::Login { extra_args: None } => def.login_args.clone(),
        CommandKind::Usage => raw_usage_args(def),
    };

    let managed = if managed_agents { is_managed_def(def) } else { None };
    let Some(spec) = managed else {
        let mut extra_env = Vec::new();
        if matches!(kind, CommandKind::Acp)
            && def.id == "claude"
            && def.use_system_cli
            && !def.env.contains_key("CLAUDE_CODE_EXECUTABLE")
            && !process_env("CLAUDE_CODE_EXECUTABLE")
        {
            if let Some(cli) = path_env.and_then(agents::find_system_claude) {
                extra_env.push(("CLAUDE_CODE_EXECUTABLE".into(), cli.display().to_string()));
            }
        }
        return ResolvedCommand {
            program: def.command.clone(),
            args: legacy_args(def, kind),
            extra_env,
            used_baton_copy: false,
            install_in_background: false,
        };
    };

    let runtime = AgentRuntime::from_setting(def.runtime.as_deref());
    let copy = read_current(data_dir, spec.id);
    let node = find_node(path_env);

    // Extra env for `runtime == System` on adapter-based agents (claude/codex).
    // User env in `def.env` or process env always wins.
    let mut extra_env = Vec::new();
    if runtime == AgentRuntime::System {
        let env_spec = match (spec.id, kind) {
            ("claude", CommandKind::Acp | CommandKind::Login { .. }) => Some("CLAUDE_CODE_EXECUTABLE"),
            ("codex", CommandKind::Acp | CommandKind::Login { extra_args: Some(_) }) => Some("CODEX_PATH"),
            _ => None,
        };
        if let Some(var) = env_spec {
            if !def.env.contains_key(var) && !process_env(var) {
                if let Some(sys) = find_system_agent(spec.id, path_env) {
                    extra_env.push((var.into(), sys.display().to_string()));
                }
            }
        }
    }

    match spec.id {
        "claude" => match (copy, node) {
            (Some(copy), Some(node_path)) => {
                let script = copy.entry_path.display().to_string();
                let program = node_path.display().to_string();
                match kind {
                    CommandKind::Acp => {
                        let mut args = vec![script];
                        if let Some(tail) = trailing_args_after_pin(&def.args, spec.package) {
                            args.extend(tail);
                        }
                        ResolvedCommand { program, args, extra_env, used_baton_copy: true, install_in_background: false }
                    }
                    CommandKind::Login { extra_args: Some(extra) } => {
                        let mut args = vec![script];
                        if let Some(tail) = trailing_args_after_pin(&def.args, spec.package) {
                            args.extend(tail);
                        }
                        args.extend(extra.iter().cloned());
                        ResolvedCommand { program, args, extra_env, used_baton_copy: true, install_in_background: false }
                    }
                    CommandKind::Login { extra_args: None } => {
                        let mut args = vec![script];
                        match trailing_args_after_pin(&def.login_args, spec.package) {
                            Some(tail) if !tail.is_empty() => args.extend(tail),
                            _ => args.extend(["--cli", "auth", "login", "--claudeai"].map(String::from)),
                        }
                        ResolvedCommand { program, args, extra_env, used_baton_copy: true, install_in_background: false }
                    }
                    CommandKind::Usage => ResolvedCommand {
                        program: def.command.clone(),
                        args: raw_usage_args(def),
                        extra_env,
                        used_baton_copy: false,
                        install_in_background: false,
                    },
                }
            }
            _ => ResolvedCommand {
                program: def.command.clone(),
                args: legacy_args(def, kind),
                extra_env,
                used_baton_copy: false,
                install_in_background: false,
            },
        },
        "codex" => match (copy, node) {
            (Some(copy), Some(node_path)) => {
                let script = copy.entry_path.display().to_string();
                let program = node_path.display().to_string();
                match kind {
                    CommandKind::Acp => {
                        let mut args = vec![script];
                        if let Some(tail) = trailing_args_after_pin(&def.args, spec.package) {
                            args.extend(tail);
                        }
                        ResolvedCommand { program, args, extra_env, used_baton_copy: true, install_in_background: false }
                    }
                    CommandKind::Login { extra_args: Some(extra) } => {
                        let mut args = vec![script];
                        if let Some(tail) = trailing_args_after_pin(&def.args, spec.package) {
                            args.extend(tail);
                        }
                        args.extend(extra.iter().cloned());
                        ResolvedCommand { program, args, extra_env, used_baton_copy: true, install_in_background: false }
                    }
                    CommandKind::Login { extra_args: None } => match copy.bundled_codex_js() {
                        Some(codex_js) => ResolvedCommand {
                            program,
                            args: vec![codex_js.display().to_string(), "login".into()],
                            extra_env,
                            used_baton_copy: true,
                            install_in_background: false,
                        },
                        None => ResolvedCommand {
                            program: def.command.clone(),
                            args: legacy_args(def, kind),
                            extra_env,
                            used_baton_copy: false,
                            install_in_background: false,
                        },
                    },
                    CommandKind::Usage => {
                        if !def.usage_app_server.is_empty() {
                            if let Some(codex_js) = copy.bundled_codex_js() {
                                return ResolvedCommand {
                                    program,
                                    args: vec![codex_js.display().to_string(), "app-server".into()],
                                    extra_env,
                                    used_baton_copy: true,
                                    install_in_background: false,
                                };
                            }
                        }
                        ResolvedCommand {
                            program: def.command.clone(),
                            args: raw_usage_args(def),
                            extra_env,
                            used_baton_copy: false,
                            install_in_background: false,
                        }
                    }
                }
            }
            _ => ResolvedCommand {
                program: def.command.clone(),
                args: legacy_args(def, kind),
                extra_env,
                used_baton_copy: false,
                install_in_background: false,
            },
        },
        "dsh" => {
            if runtime == AgentRuntime::Baton {
                if let (Some(copy), Some(node_path)) = (copy, &node) {
                    let mut args = vec![copy.entry_path.display().to_string()];
                    args.extend(legacy_args(def, kind));
                    return ResolvedCommand {
                        program: node_path.display().to_string(),
                        args,
                        extra_env,
                        used_baton_copy: true,
                        install_in_background: false,
                    };
                }
                let has_global = find_system_agent("dsh", path_env).is_some();
                let can_install = node.is_some() && find_first_on_path("npm", path_env).is_some();
                ResolvedCommand {
                    program: def.command.clone(),
                    args: legacy_args(def, kind),
                    extra_env,
                    used_baton_copy: false,
                    install_in_background: matches!(kind, CommandKind::Acp) && has_global && can_install,
                }
            } else {
                ResolvedCommand {
                    program: def.command.clone(),
                    args: legacy_args(def, kind),
                    extra_env,
                    used_baton_copy: false,
                    install_in_background: false,
                }
            }
        }
        "opencode" => {
            if runtime == AgentRuntime::Baton {
                if let Some(copy) = copy {
                    return ResolvedCommand {
                        program: copy.entry_path.display().to_string(),
                        args: legacy_args(def, kind),
                        extra_env,
                        used_baton_copy: true,
                        install_in_background: false,
                    };
                }
                let has_global = find_system_agent("opencode", path_env).is_some();
                let can_install = node.is_some() && find_first_on_path("npm", path_env).is_some();
                ResolvedCommand {
                    program: def.command.clone(),
                    args: legacy_args(def, kind),
                    extra_env,
                    used_baton_copy: false,
                    install_in_background: matches!(kind, CommandKind::Acp) && has_global && can_install,
                }
            } else {
                ResolvedCommand {
                    program: def.command.clone(),
                    args: legacy_args(def, kind),
                    extra_env,
                    used_baton_copy: false,
                    install_in_background: false,
                }
            }
        }
        _ => ResolvedCommand {
            program: def.command.clone(),
            args: legacy_args(def, kind),
            extra_env,
            used_baton_copy: false,
            install_in_background: false,
        },
    }
}

/// Resolve how to launch `def` using `core`'s options, data dir, and current PATH/env.
pub fn resolve_command(core: &Core, def: &AgentDef, kind: CommandKind<'_>) -> ResolvedCommand {
    let path_env = shell_env::path();
    resolve_command_with(def, kind, core.options().managed_agents, core.data_dir(), path_env.as_deref(), |var| {
        std::env::var_os(var).is_some()
    })
}

/// Whether `def` can be run on this machine (pure, testable version).
pub fn is_agent_installed_with(
    def: &AgentDef,
    managed_agents: bool,
    data_dir: &Path,
    path_env: Option<&OsStr>,
) -> bool {
    let Some(spec) = managed_agents.then(|| is_managed_def(def)).flatten() else {
        return command_exists_on(&def.command, path_env);
    };
    let runtime = AgentRuntime::from_setting(def.runtime.as_deref());
    let has_copy = read_current(data_dir, spec.id).is_some();
    let has_node = find_node(path_env).is_some();
    match spec.id {
        "claude" | "codex" => (has_copy && has_node) || command_exists_on(&def.command, path_env),
        "dsh" => match runtime {
            AgentRuntime::Baton => (has_copy && has_node) || command_exists_on(&def.command, path_env),
            AgentRuntime::System => command_exists_on(&def.command, path_env),
        },
        "opencode" => match runtime {
            AgentRuntime::Baton => has_copy || command_exists_on(&def.command, path_env),
            AgentRuntime::System => command_exists_on(&def.command, path_env),
        },
        _ => command_exists_on(&def.command, path_env),
    }
}

pub fn is_agent_installed(core: &Core, def: &AgentDef) -> bool {
    let path_env = shell_env::path();
    is_agent_installed_with(def, core.options().managed_agents, core.data_dir(), path_env.as_deref())
}

// ---------- single-flight install & verification ----------

struct InFlight {
    version: String,
    rx: watch::Receiver<Option<Result<InstalledCopy, String>>>,
}

type InstallKey = (PathBuf, String);

fn in_flight_map() -> &'static Mutex<HashMap<InstallKey, InFlight>> {
    static MAP: OnceLock<Mutex<HashMap<InstallKey, InFlight>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

struct TempDirGuard {
    path: PathBuf,
    armed: bool,
}

impl TempDirGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

fn emit_install_event(core: Option<&Core>, agent_id: &str, state: &str, version: &str, error: Option<&str>) {
    if let Some(core) = core {
        let _ = core.emit(
            "agent-install",
            json!({
                "agentId": agent_id,
                "state": state,
                "version": version,
                "error": error,
            }),
        );
    }
}

/// Install `version` of `spec` into `<data_dir>/agents/<id>/<version>`, verify it,
/// and atomically update `current.json`. Joins any concurrent install for the same
/// `(data_dir, agent_id)`.
pub(crate) async fn install_version_inner(
    core: Option<Core>,
    data_dir: PathBuf,
    spec: &'static ManagedSpec,
    version: String,
    path_env: Option<OsString>,
) -> Result<InstalledCopy, String> {
    if !is_valid_version(&version) {
        return Err(t!("The version isn't valid.").to_string());
    }

    let key = (data_dir.clone(), spec.id.to_string());
    loop {
        let (wait_rx, same_version) = {
            let mut map = in_flight_map().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(running) = map.get(&key) {
                (Some(running.rx.clone()), running.version == version)
            } else {
                let (tx, rx) = watch::channel(None);
                map.insert(key.clone(), InFlight { version: version.clone(), rx: rx.clone() });
                let key_owned = key.clone();
                let data_owned = data_dir.clone();
                let ver_owned = version.clone();
                let path_owned = path_env.clone();
                let core_owned = core.clone();
                tokio::spawn(async move {
                    emit_install_event(core_owned.as_ref(), spec.id, "installing", &ver_owned, None);
                    let result = perform_install(&data_owned, spec, &ver_owned, path_owned.as_deref()).await;
                    match &result {
                        Ok(_) => emit_install_event(core_owned.as_ref(), spec.id, "done", &ver_owned, None),
                        Err(e) => emit_install_event(core_owned.as_ref(), spec.id, "failed", &ver_owned, Some(e)),
                    }
                    {
                        let mut map = in_flight_map().lock().unwrap_or_else(|e| e.into_inner());
                        map.remove(&key_owned);
                    }
                    let _ = tx.send(Some(result));
                });
                (Some(rx), true)
            }
        };

        if let Some(mut rx) = wait_rx {
            let res = loop {
                if let Some(done) = rx.borrow_and_update().clone() {
                    break done;
                }
                if rx.changed().await.is_err() {
                    break Err(t!("The installation stopped unexpectedly.").to_string());
                }
            };
            if same_version {
                return res;
            }
            // Another version was being installed; now that it finished, loop to install ours.
        }
    }
}

async fn perform_install(
    data_dir: &Path,
    spec: &'static ManagedSpec,
    version: &str,
    path_env: Option<&OsStr>,
) -> Result<InstalledCopy, String> {
    // If this exact version is already current and valid on disk, keep its files untouched
    // (a running process may hold open file handles on Windows).
    if let Some(existing) = read_current(data_dir, spec.id) {
        if existing.version == version {
            return Ok(existing);
        }
    }

    let base_dir = agent_dir(data_dir, spec.id);
    std::fs::create_dir_all(&base_dir)
        .map_err(|e| t!("Couldn't create the agent folder: {e}", e).to_string())?;

    let tmp_dir = base_dir.join(format!(".tmp-{}", random_hex()));
    std::fs::create_dir_all(&tmp_dir)
        .map_err(|e| t!("Couldn't create a temporary folder: {e}", e).to_string())?;
    let mut tmp_guard = TempDirGuard::new(tmp_dir.clone());

    let mut packages = BTreeMap::new();
    packages.insert(spec.package.to_string(), version.to_string());

    let mut rel = lang_servers::install_npm(&tmp_dir, &packages, spec.bin, spec.ignore_scripts, path_env)
        .await
        .map_err(|e| e.message)?;

    if spec.id == "opencode" {
        rel = ensure_opencode_binary(&tmp_dir, &packages, &rel, path_env).await?;
    }

    verify_staged(&tmp_dir, spec, &rel, path_env).await?;

    let version_dir = base_dir.join(version);
    if version_dir.exists() {
        let displaced = base_dir.join(format!(".tmp-old-{}", random_hex()));
        std::fs::rename(&version_dir, &displaced)
            .map_err(|e| t!("Couldn't replace the previous install folder: {e}", e).to_string())?;
        // Best-effort removal; if locked on Windows, `retire_stale` finds `.tmp-*` on next start.
        let _ = std::fs::remove_dir_all(&displaced);
    }

    std::fs::rename(&tmp_dir, &version_dir)
        .map_err(|e| t!("Couldn't move the installed agent into place: {e}", e).to_string())?;
    tmp_guard.disarm();

    let meta = match spec.kind {
        ManagedKind::Node => CurrentMeta { version: version.to_string(), script: Some(rel.clone()), bin: None },
        ManagedKind::NativeBin => CurrentMeta { version: version.to_string(), script: None, bin: Some(rel.clone()) },
    };
    let meta_bytes = serde_json::to_vec_pretty(&meta).map_err(|e| e.to_string())?;
    write_atomic_bytes(&current_json_path(data_dir, spec.id), &meta_bytes)
        .map_err(|e| t!("Couldn't save the agent version info: {e}", e).to_string())?;

    let entry_path = version_dir.join(&rel);
    Ok(InstalledCopy { version: version.to_string(), version_dir, entry_path, kind: spec.kind })
}

async fn ensure_opencode_binary(
    tmp_dir: &Path,
    packages: &BTreeMap<String, String>,
    initial_rel: &str,
    path_env: Option<&OsStr>,
) -> Result<String, String> {
    let full = tmp_dir.join(initial_rel);
    let size = std::fs::metadata(&full).map(|m| m.len()).unwrap_or(0);
    if size >= OPENCODE_MIN_BIN_BYTES {
        set_executable_if_unix(&full).map_err(|e| e.message)?;
        return Ok(initial_rel.to_string());
    }

    let pkg_dir = tmp_dir.join("node_modules").join("opencode-ai");
    let postinstall = pkg_dir.join("postinstall.mjs");
    if !postinstall.is_file() {
        return Err(t!("OpenCode's binary wasn't installed properly.").to_string());
    }

    let node = find_node(path_env)
        .ok_or_else(|| t!("Node.js is required. Install Node.js (node, npm) first.").to_string())?;
    let args = [OsString::from("postinstall.mjs")];
    let out = run_command(&node, &args, Some(&pkg_dir), path_env, &[], INSTALL_CMD_TIMEOUT)
        .await
        .map_err(|e| match e {
            CmdError::Spawn(err) => t!("Couldn't run OpenCode's setup script: {err}", err).to_string(),
            CmdError::Timeout => t!("OpenCode's setup script took too long.").to_string(),
        })?;
    if !out.status.success() {
        let tail = format_stderr_tail(&out.stderr);
        let msg = if tail.is_empty() {
            t!("OpenCode's setup script failed.").to_string()
        } else {
            t!("OpenCode's setup script failed:\n{tail}", tail).to_string()
        };
        return Err(msg);
    }

    let tmp_owned = tmp_dir.to_path_buf();
    let pkgs_owned = packages.clone();
    let rel = tokio::task::spawn_blocking(move || resolve_npm_bin(&tmp_owned, &pkgs_owned, "opencode"))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.message)?;

    let full_after = tmp_dir.join(&rel);
    let size_after = std::fs::metadata(&full_after).map(|m| m.len()).unwrap_or(0);
    if size_after < OPENCODE_MIN_BIN_BYTES {
        return Err(t!("OpenCode's binary wasn't installed properly.").to_string());
    }
    set_executable_if_unix(&full_after).map_err(|e| e.message)?;
    Ok(rel)
}

async fn verify_staged(
    tmp_dir: &Path,
    spec: &'static ManagedSpec,
    rel: &str,
    path_env: Option<&OsStr>,
) -> Result<(), String> {
    let entry = tmp_dir.join(rel);
    let canon_root = std::fs::canonicalize(tmp_dir)
        .map_err(|e| t!("Couldn't verify the installed agent: {e}", e).to_string())?;
    let canon_entry = std::fs::canonicalize(&entry)
        .map_err(|_| t!("The installed agent's entry file is missing.").to_string())?;
    if !canon_entry.starts_with(&canon_root) || !canon_entry.is_file() {
        return Err(t!("The installed agent's entry file isn't valid.").to_string());
    }

    match spec.id {
        "claude" => Ok(()),
        "codex" => {
            let bundled = tmp_dir.join(CODEX_BUNDLED_JS);
            let canon_bundled = std::fs::canonicalize(&bundled)
                .map_err(|_| t!("The bundled Codex CLI is missing from the adapter package.").to_string())?;
            if !canon_bundled.starts_with(&canon_root) || !canon_bundled.is_file() {
                return Err(t!("The bundled Codex CLI path isn't valid.").to_string());
            }
            Ok(())
        }
        "dsh" => {
            let node = find_node(path_env)
                .ok_or_else(|| t!("Node.js is required. Install Node.js (node, npm) first.").to_string())?;
            let args = [entry.into_os_string(), OsString::from("--version")];
            let out = run_command(&node, &args, Some(tmp_dir), path_env, &[], VERIFY_TIMEOUT)
                .await
                .map_err(|e| match e {
                    CmdError::Spawn(err) => t!("Couldn't verify the installed agent: {err}", err).to_string(),
                    CmdError::Timeout => t!("Verifying the installed agent timed out.").to_string(),
                })?;
            if !out.status.success() {
                let tail = format_stderr_tail(&out.stderr);
                return Err(if tail.is_empty() {
                    t!("The installed agent failed its startup check.").to_string()
                } else {
                    t!("The installed agent failed its startup check:\n{tail}", tail).to_string()
                });
            }
            Ok(())
        }
        "opencode" => {
            set_executable_if_unix(&entry).map_err(|e| e.message)?;
            let args = [OsString::from("--version")];
            let out = run_command(&entry, &args, Some(tmp_dir), path_env, &[], VERIFY_TIMEOUT)
                .await
                .map_err(|e| match e {
                    CmdError::Spawn(err) => t!("Couldn't verify the installed agent: {err}", err).to_string(),
                    CmdError::Timeout => t!("Verifying the installed agent timed out.").to_string(),
                })?;
            if !out.status.success() {
                let tail = format_stderr_tail(&out.stderr);
                return Err(if tail.is_empty() {
                    t!("The installed agent failed its startup check.").to_string()
                } else {
                    t!("The installed agent failed its startup check:\n{tail}", tail).to_string()
                });
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Install the first-install version of a managed agent for `def`.
pub async fn install_initial(core: &Core, def: &AgentDef) -> Result<InstalledCopy, String> {
    let spec = is_managed_def(def).ok_or_else(|| t!("This agent isn't managed by Baton.").to_string())?;
    let version = first_install_version(spec, def);
    let path_env = shell_env::path();
    install_version_inner(Some(core.clone()), core.data_dir().to_path_buf(), spec, version, path_env).await
}

// ---------- registry update checks & updates ----------

fn parse_registry_version(body: &str) -> Option<String> {
    let v: Value = serde_json::from_str(body).ok()?;
    let ver = v.get("version")?.as_str()?;
    parse_semver(ver).map(|_| ver.to_string())
}

async fn check_one_with_base(
    data_dir: &Path,
    def: &AgentDef,
    spec: &'static ManagedSpec,
    base_url: &str,
) -> Option<AgentUpdate> {
    let current = read_current(data_dir, spec.id)?.version;
    let url = format!("{}/{}/latest", base_url.trim_end_matches('/'), spec.package.replace('/', "%2F"));
    let latest = async {
        let client = crate::extensions::http_client().ok()?;
        let resp = client.get(&url).timeout(REGISTRY_TIMEOUT).send().await.ok()?;
        if !resp.status().is_success() {
            return None;
        }
        parse_registry_version(&resp.text().await.ok()?)
    }
    .await;
    let newer = match (parse_semver(&current), latest.as_deref().and_then(parse_semver)) {
        (Some(cur), Some(lat)) => lat > cur,
        _ => false,
    };
    Some(AgentUpdate { agent_id: def.id.clone(), name: def.name.clone(), current, latest, newer })
}

/// Check npm for a newer version of one managed agent that currently has a Baton copy.
pub async fn check(core: &Core, agent_id: &str) -> Result<AgentUpdate, String> {
    let def = core.state::<Hub>().def(agent_id).map_err(|e| e.message)?;
    let spec = is_managed_def(&def).ok_or_else(|| t!("This agent isn't managed by Baton.").to_string())?;
    check_one_with_base(core.data_dir(), &def, spec, REGISTRY_BASE_URL)
        .await
        .ok_or_else(|| t!("This agent isn't installed by Baton yet.").to_string())
}

/// Check npm in parallel for every managed agent that has a Baton copy installed.
pub async fn check_all(core: &Core) -> Vec<AgentUpdate> {
    let defs = core.state::<Hub>().defs();
    check_all_with_base(core.data_dir(), &defs, REGISTRY_BASE_URL).await
}

pub(crate) async fn check_all_with_base(data_dir: &Path, defs: &[AgentDef], base_url: &str) -> Vec<AgentUpdate> {
    let mut handles = Vec::new();
    for def in defs {
        let Some(spec) = is_managed_def(def) else { continue };
        if read_current(data_dir, spec.id).is_none() {
            continue;
        }
        let data = data_dir.to_path_buf();
        let def_owned = def.clone();
        let base = base_url.to_string();
        handles.push(tokio::spawn(async move { check_one_with_base(&data, &def_owned, spec, &base).await }));
    }
    let mut out = Vec::new();
    for handle in handles {
        if let Ok(Some(upd)) = handle.await {
            out.push(upd);
        }
    }
    out
}

/// Install `version` of a managed agent, switch `current.json`, and stop idle
/// processes of this agent so the next use starts the new version. Busy processes
/// keep running and are reported in `UpdateOutcome::old_still_running`.
pub async fn update(core: &Core, agent_id: &str, version: &str) -> Result<UpdateOutcome, String> {
    let def = core.state::<Hub>().def(agent_id).map_err(|e| e.message)?;
    let spec = is_managed_def(&def).ok_or_else(|| t!("This agent isn't managed by Baton.").to_string())?;
    let path_env = shell_env::path();
    install_version_inner(Some(core.clone()), core.data_dir().to_path_buf(), spec, version.to_string(), path_env).await?;
    let old_still_running = core.state::<Hub>().stop_idle(agent_id).await;
    Ok(UpdateOutcome { old_still_running })
}

// ---------- installed & system version summary ----------

fn parse_cli_version(stdout: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(stdout);
    let line = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    for token in line.split_whitespace() {
        let trimmed = token.strip_prefix('v').unwrap_or(token);
        if trimmed.bytes().next().is_some_and(|b| b.is_ascii_digit()) && trimmed.contains('.') {
            return Some(trimmed.to_string());
        }
    }
    let first = line.split_whitespace().next()?;
    (!first.is_empty()).then(|| first.to_string())
}

async fn probe_system_agent(agent_id: &str, path_env: Option<&OsStr>) -> Option<SystemAgent> {
    let found = find_system_agent(agent_id, path_env)?;
    let display = found.display().to_string();
    let (program, args) = resolve_windows_command(found, &[OsString::from("--version")], path_env, cfg!(windows));
    let version = run_command(&program, &args, None, path_env, &[], SYSTEM_VERSION_TIMEOUT)
        .await
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| parse_cli_version(&out.stdout));
    Some(SystemAgent { path: display, version })
}

/// Summary of Baton-installed and system versions for every managed agent.
pub async fn agent_versions(core: &Core) -> Vec<AgentVersion> {
    let defs = core.state::<Hub>().defs();
    let path_env = shell_env::path();
    agent_versions_with(core.data_dir(), &defs, path_env.as_deref()).await
}

pub(crate) async fn agent_versions_with(
    data_dir: &Path,
    defs: &[AgentDef],
    path_env: Option<&OsStr>,
) -> Vec<AgentVersion> {
    let mut handles = Vec::new();
    for def in defs {
        let Some(spec) = is_managed_def(def) else { continue };
        let data = data_dir.to_path_buf();
        let def_owned = def.clone();
        let path_owned = path_env.map(OsStr::to_os_string);
        handles.push(tokio::spawn(async move {
            let version = read_current(&data, spec.id).map(|c| c.version);
            let system = probe_system_agent(spec.id, path_owned.as_deref()).await;
            AgentVersion {
                agent_id: def_owned.id,
                name: def_owned.name,
                runtime: AgentRuntime::from_setting(def_owned.runtime.as_deref()),
                version,
                system,
                tested: spec.tested_version.to_string(),
            }
        }));
    }
    let mut out = Vec::new();
    for handle in handles {
        if let Ok(item) = handle.await {
            out.push(item);
        }
    }
    out
}

#[cfg(test)]
#[path = "agent_install_tests.rs"]
mod tests;
