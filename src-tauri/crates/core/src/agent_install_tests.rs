use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::{body::Body, extract::State, http::StatusCode, routing::get, Router};
use serde_json::{json, Value};

use super::*;
use crate::agents::{default_agents, AgentDef};
use crate::context::{tests::Recorder, Core, Dirs, Options};
use crate::hub::{Hub, Launch};
use crate::mcp::McpStore;
use crate::profiles::Profiles;

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("baton-ai-{name}-{}-{}", std::process::id(), random_hex()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(unix)]
// The scripts run with a PATH of only their own folder.
fn write_executable(dir: &Path, name: &str, script: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(dir).unwrap();
    let p = dir.join(name);
    let script = script.replacen("#!/bin/sh\n", "#!/bin/sh\nPATH=\"$PATH:/usr/bin:/bin\"\n", 1);
    std::fs::write(&p, script).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

fn builtin(id: &str) -> AgentDef {
    default_agents().into_iter().find(|a| a.id == id).unwrap()
}

/// Seed a valid on-disk Baton copy for `agent_id` at `version` without running npm.
fn seed_copy(data_dir: &Path, agent_id: &str, version: &str) -> PathBuf {
    let s = spec(agent_id).unwrap();
    let vdir = agent_dir(data_dir, agent_id).join(version);
    let rel = match s.id {
        "claude" => "node_modules/@agentclientprotocol/claude-agent-acp/dist/index.js",
        "codex" => "node_modules/@agentclientprotocol/codex-acp/dist/index.js",
        "dsh" => "node_modules/@deepseek-ai/dsh/dist/cli.js",
        "opencode" => "node_modules/opencode-ai/bin/opencode.exe",
        _ => unreachable!(),
    };
    let entry = vdir.join(rel);
    std::fs::create_dir_all(entry.parent().unwrap()).unwrap();
    std::fs::write(&entry, "#!/bin/sh\necho ok\n").unwrap();
    if s.id == "codex" {
        let codex_js = vdir.join(CODEX_BUNDLED_JS);
        std::fs::create_dir_all(codex_js.parent().unwrap()).unwrap();
        std::fs::write(&codex_js, "// codex").unwrap();
    }
    let meta = match s.kind {
        ManagedKind::Node => CurrentMeta { version: version.into(), script: Some(rel.into()), bin: None },
        ManagedKind::NativeBin => CurrentMeta { version: version.into(), script: None, bin: Some(rel.into()) },
    };
    std::fs::create_dir_all(agent_dir(data_dir, agent_id)).unwrap();
    write_atomic_bytes(&current_json_path(data_dir, agent_id), &serde_json::to_vec_pretty(&meta).unwrap()).unwrap();
    entry
}

// ---------- semver validation & ordering ----------

#[test]
fn semver_validation_rejects_ranges_tags_urls_and_paths() {
    for good in ["0.0.0", "0.120.1", "2.18.0", "0.2.1-rc.2", "0.2.1-rc.10", "1.0.0-alpha.1.beta-2"] {
        assert!(is_valid_version(good), "expected valid: {good}");
    }
    for bad in [
        "",
        "latest",
        "next",
        "^1.0.0",
        "~1.0.0",
        ">=1.0.0",
        "1.0",
        "1.0.0.0",
        "01.0.0",
        "1.02.0",
        "1.0.0-rc.01",
        "1.0.0-",
        "1.0.0-a..b",
        "1.0.0+build.1",
        "file:../foo",
        "https://example.com/pkg.tgz",
        "../1.0.0",
        "1.0.0/evil",
        "1.0.0 ",
    ] {
        assert!(!is_valid_version(bad), "expected invalid: {bad}");
    }
}

#[test]
fn semver_ordering_handles_prereleases_and_numeric_identifiers() {
    let v = |s: &str| parse_semver(s).unwrap();
    assert!(v("0.4.0-rc.2") < v("0.4.0"));
    assert!(v("0.4.0-rc.2") < v("0.4.0-rc.10"));
    assert!(v("0.2.1-rc.2") < v("0.2.1-rc.3"));
    assert!(v("0.2.1-rc.2") < v("0.2.1"));
    assert!(v("1.0.0-1") < v("1.0.0-alpha"));
    assert!(v("1.0.0-alpha") < v("1.0.0-alpha.1"));
    assert!(v("1.0.0-alpha.1") < v("1.0.0-alpha.beta"));
    assert!(v("1.0.0-beta") < v("1.0.0-beta.2"));
    assert!(v("1.0.0-beta.2") < v("1.0.0-beta.11"));
    assert!(v("1.0.0-beta.11") < v("1.0.0-rc.1"));
    assert!(v("1.0.0-rc.1") < v("1.0.0"));
    assert!(v("0.117.1") < v("0.120.1"));
}

#[test]
fn first_install_version_picks_newer_of_tested_and_pin() {
    let mut claude = builtin("claude");
    // Built-in agents.json pin (0.117.1) is older than tested (0.120.1) -> tested wins.
    assert_eq!(first_install_version(spec("claude").unwrap(), &claude), "0.120.1");

    // User pinned newer adapter version in agents.json -> pin wins.
    claude.args[1] = "@agentclientprotocol/claude-agent-acp@0.150.0".into();
    assert_eq!(first_install_version(spec("claude").unwrap(), &claude), "0.150.0");

    // dsh always uses its tested constant.
    assert_eq!(first_install_version(spec("dsh").unwrap(), &builtin("dsh")), "0.2.1-rc.2");
    assert_eq!(first_install_version(spec("opencode").unwrap(), &builtin("opencode")), "1.19.6");
}

// ---------- sweep at the start ----------

#[test]
fn the_sweep_removes_old_versions_and_tmp_dirs_only() {
    let tmp = TempDir::new("cleanup");
    let data = tmp.path();
    let keep_entry = seed_copy(data, "claude", "0.120.1");
    let old_dir = agent_dir(data, "claude").join("0.119.0");
    let tmp_dir = agent_dir(data, "claude").join(".tmp-abcdef01");
    std::fs::create_dir_all(&old_dir).unwrap();
    std::fs::write(old_dir.join("stale.js"), "old").unwrap();
    std::fs::create_dir_all(&tmp_dir).unwrap();
    std::fs::write(tmp_dir.join("partial.js"), "tmp").unwrap();

    // Agent with no current.json: leftover .tmp-* is removed too.
    let orphan_tmp = agent_dir(data, "dsh").join(".tmp-1234");
    std::fs::create_dir_all(&orphan_tmp).unwrap();

    delete_all(&retire_stale(data));

    assert!(keep_entry.is_file());
    assert!(current_json_path(data, "claude").is_file());
    assert!(!old_dir.exists());
    assert!(!tmp_dir.exists());
    assert!(!orphan_tmp.exists());
}

// ---------- resolution matrix: 4 agents x (copy / global / nothing) x (baton / system) ----------

#[cfg(unix)]
#[test]
fn resolution_table_all_four_agents_and_modes() {
    let tmp = TempDir::new("matrix");
    let data_copy = tmp.path().join("data-with-copy");
    let data_empty = tmp.path().join("data-empty");
    let bin_node_only = tmp.path().join("bin-node-only");
    let bin_global = tmp.path().join("bin-global");
    let bin_empty = tmp.path().join("bin-empty");
    std::fs::create_dir_all(&bin_empty).unwrap();

    let node_a = write_executable(&bin_node_only, "node", "#!/bin/sh\nexit 0\n");
    write_executable(&bin_node_only, "npm", "#!/bin/sh\nexit 0\n");
    write_executable(&bin_node_only, "npx", "#!/bin/sh\nexit 0\n");

    let node_g = write_executable(&bin_global, "node", "#!/bin/sh\nexit 0\n");
    write_executable(&bin_global, "npm", "#!/bin/sh\nexit 0\n");
    write_executable(&bin_global, "npx", "#!/bin/sh\nexit 0\n");
    let sys_claude = write_executable(&bin_global, "claude", "#!/bin/sh\nexit 0\n");
    let sys_codex = write_executable(&bin_global, "codex", "#!/bin/sh\nexit 0\n");
    write_executable(&bin_global, "dsh", "#!/bin/sh\nexit 0\n");
    write_executable(&bin_global, "opencode", "#!/bin/sh\nexit 0\n");

    let copy_claude = seed_copy(&data_copy, "claude", "0.120.1");
    let copy_codex = seed_copy(&data_copy, "codex", "2.18.0");
    let copy_dsh = seed_copy(&data_copy, "dsh", "0.2.1-rc.2");
    let copy_opencode = seed_copy(&data_copy, "opencode", "1.19.6");
    let copy_codex_js = agent_dir(&data_copy, "codex").join("2.18.0").join(CODEX_BUNDLED_JS);

    let no_env = |_: &str| false;

    for agent_id in ["claude", "codex", "dsh", "opencode"] {
        for state in ["copy", "global", "nothing"] {
            for rt_mode in [AgentRuntime::Baton, AgentRuntime::System] {
                let mut def = builtin(agent_id);
                // Existing users have use_system_cli = true stored; managed_agents must ignore it!
                def.use_system_cli = true;
                def.runtime = rt_mode.as_setting().map(str::to_owned);

                let (data, path_env) = match state {
                    // Copy installed; also put global claude/codex on PATH when testing System so env is verifiable.
                    "copy" => (
                        data_copy.as_path(),
                        if rt_mode == AgentRuntime::System {
                            bin_global.as_os_str()
                        } else {
                            bin_node_only.as_os_str()
                        },
                    ),
                    "global" => (data_empty.as_path(), bin_global.as_os_str()),
                    "nothing" => (data_empty.as_path(), bin_empty.as_os_str()),
                    _ => unreachable!(),
                };

                let r = resolve_command_with(&def, CommandKind::Acp, true, data, Some(path_env), no_env);
                let node_str = if path_env == bin_global.as_os_str() {
                    node_g.display().to_string()
                } else {
                    node_a.display().to_string()
                };

                match (agent_id, state, rt_mode) {
                    ("claude", "copy", AgentRuntime::Baton) => {
                        assert_eq!(r.program, node_str);
                        assert_eq!(r.args, vec![copy_claude.display().to_string()]);
                        assert!(r.extra_env.is_empty(), "use_system_cli=true must not set CLAUDE_CODE_EXECUTABLE under Baton runtime");
                        assert!(r.used_baton_copy);
                        assert!(!r.install_in_background);
                    }
                    ("claude", "copy", AgentRuntime::System) => {
                        assert_eq!(r.program, node_str);
                        assert_eq!(r.args, vec![copy_claude.display().to_string()]);
                        assert_eq!(r.extra_env, vec![("CLAUDE_CODE_EXECUTABLE".into(), sys_claude.display().to_string())]);
                        assert!(r.used_baton_copy);
                    }
                    ("claude", "global", AgentRuntime::Baton) => {
                        assert_eq!(r.program, "npx");
                        assert_eq!(r.args, def.args);
                        assert!(r.extra_env.is_empty());
                        assert!(!r.used_baton_copy);
                    }
                    ("claude", "global", AgentRuntime::System) => {
                        assert_eq!(r.program, "npx");
                        assert_eq!(r.args, def.args);
                        assert_eq!(r.extra_env, vec![("CLAUDE_CODE_EXECUTABLE".into(), sys_claude.display().to_string())]);
                        assert!(!r.used_baton_copy);
                    }
                    ("claude", "nothing", _) => {
                        assert_eq!(r.program, "npx");
                        assert_eq!(r.args, def.args);
                        assert!(r.extra_env.is_empty());
                        assert!(!r.used_baton_copy);
                    }
                    ("codex", "copy", AgentRuntime::Baton) => {
                        assert_eq!(r.program, node_str);
                        assert_eq!(r.args, vec![copy_codex.display().to_string()]);
                        assert!(r.extra_env.is_empty());
                        assert!(r.used_baton_copy);
                    }
                    ("codex", "copy", AgentRuntime::System) => {
                        assert_eq!(r.program, node_str);
                        assert_eq!(r.args, vec![copy_codex.display().to_string()]);
                        assert_eq!(r.extra_env, vec![("CODEX_PATH".into(), sys_codex.display().to_string())]);
                        assert!(r.used_baton_copy);
                    }
                    ("codex", "global", AgentRuntime::Baton) => {
                        assert_eq!(r.program, "npx");
                        assert_eq!(r.args, def.args);
                        assert!(r.extra_env.is_empty());
                    }
                    ("codex", "global", AgentRuntime::System) => {
                        assert_eq!(r.program, "npx");
                        assert_eq!(r.args, def.args);
                        assert_eq!(r.extra_env, vec![("CODEX_PATH".into(), sys_codex.display().to_string())]);
                    }
                    ("codex", "nothing", _) => {
                        assert_eq!(r.program, "npx");
                        assert_eq!(r.args, def.args);
                        assert!(r.extra_env.is_empty());
                    }
                    ("dsh", "copy", AgentRuntime::Baton) => {
                        assert_eq!(r.program, node_str);
                        assert_eq!(r.args, vec![copy_dsh.display().to_string(), "--profile".into(), "acp".into()]);
                        assert!(crate::dsh::is_acp_args(&r.args));
                        assert_eq!(
                            crate::dsh::with_patch_args(&r.args, &["--patch".into(), "/p.yml".into()]),
                            vec![copy_dsh.display().to_string(), "--profile".into(), "acp".into(), "--patch".into(), "/p.yml".into()]
                        );
                        assert!(r.used_baton_copy);
                        assert!(!r.install_in_background);
                    }
                    ("dsh", "copy", AgentRuntime::System) => {
                        assert_eq!(r.program, "dsh");
                        assert_eq!(r.args, vec!["--profile", "acp"]);
                        assert!(!r.used_baton_copy);
                        assert!(!r.install_in_background);
                    }
                    ("dsh", "global", AgentRuntime::Baton) => {
                        assert_eq!(r.program, "dsh");
                        assert_eq!(r.args, vec!["--profile", "acp"]);
                        assert!(!r.used_baton_copy);
                        assert!(r.install_in_background);
                    }
                    ("dsh", "global", AgentRuntime::System) => {
                        assert_eq!(r.program, "dsh");
                        assert!(!r.install_in_background);
                    }
                    ("dsh", "nothing", _) => {
                        assert_eq!(r.program, "dsh");
                        assert!(!r.used_baton_copy);
                        assert!(!r.install_in_background);
                        assert!(!is_agent_installed_with(&def, true, data, Some(path_env)));
                    }
                    ("opencode", "copy", AgentRuntime::Baton) => {
                        assert_eq!(r.program, copy_opencode.display().to_string());
                        assert_eq!(r.args, vec!["acp"]);
                        assert!(r.used_baton_copy);
                        assert!(!r.install_in_background);
                    }
                    ("opencode", "copy", AgentRuntime::System) => {
                        assert_eq!(r.program, "opencode");
                        assert_eq!(r.args, vec!["acp"]);
                        assert!(!r.used_baton_copy);
                        assert!(!r.install_in_background);
                    }
                    ("opencode", "global", AgentRuntime::Baton) => {
                        assert_eq!(r.program, "opencode");
                        assert_eq!(r.args, vec!["acp"]);
                        assert!(!r.used_baton_copy);
                        assert!(r.install_in_background);
                    }
                    ("opencode", "global", AgentRuntime::System) => {
                        assert_eq!(r.program, "opencode");
                        assert!(!r.install_in_background);
                    }
                    ("opencode", "nothing", _) => {
                        assert_eq!(r.program, "opencode");
                        assert!(!r.used_baton_copy);
                        assert!(!r.install_in_background);
                        assert!(!is_agent_installed_with(&def, true, data, Some(path_env)));
                    }
                    _ => unreachable!(),
                }
            }
        }
    }

    // Login & Usage resolution when Baton's copy exists.
    let claude_login = resolve_command_with(
        &builtin("claude"),
        CommandKind::Login { extra_args: None },
        true,
        &data_copy,
        Some(bin_node_only.as_os_str()),
        no_env,
    );
    assert_eq!(claude_login.program, node_a.display().to_string());
    assert_eq!(
        claude_login.args,
        vec![copy_claude.display().to_string(), "--cli".into(), "auth".into(), "login".into(), "--claudeai".into()]
    );

    let extra = vec!["--auth".to_string()];
    let claude_extra = resolve_command_with(
        &builtin("claude"),
        CommandKind::Login { extra_args: Some(&extra) },
        true,
        &data_copy,
        Some(bin_node_only.as_os_str()),
        no_env,
    );
    assert_eq!(claude_extra.args, vec![copy_claude.display().to_string(), "--auth".into()]);

    let codex_login = resolve_command_with(
        &builtin("codex"),
        CommandKind::Login { extra_args: None },
        true,
        &data_copy,
        Some(bin_node_only.as_os_str()),
        no_env,
    );
    assert_eq!(codex_login.program, node_a.display().to_string());
    assert_eq!(codex_login.args, vec![copy_codex_js.display().to_string(), "login".into()]);

    let codex_usage = resolve_command_with(
        &builtin("codex"),
        CommandKind::Usage,
        true,
        &data_copy,
        Some(bin_node_only.as_os_str()),
        no_env,
    );
    assert_eq!(codex_usage.program, node_a.display().to_string());
    assert_eq!(codex_usage.args, vec![copy_codex_js.display().to_string(), "app-server".into()]);

    let dsh_login = resolve_command_with(
        &builtin("dsh"),
        CommandKind::Login { extra_args: None },
        true,
        &data_copy,
        Some(bin_node_only.as_os_str()),
        no_env,
    );
    assert_eq!(dsh_login.program, node_a.display().to_string());
    assert_eq!(dsh_login.args, vec![copy_dsh.display().to_string(), "web".into()]);

    let opencode_login = resolve_command_with(
        &builtin("opencode"),
        CommandKind::Login { extra_args: None },
        true,
        &data_copy,
        Some(bin_node_only.as_os_str()),
        no_env,
    );
    assert_eq!(opencode_login.program, copy_opencode.display().to_string());
    assert_eq!(opencode_login.args, vec!["auth", "login"]);

    // User env in def.env or process env always wins over CLAUDE_CODE_EXECUTABLE / CODEX_PATH.
    let mut claude_sys = builtin("claude");
    claude_sys.runtime = Some("system".into());
    claude_sys.env.insert("CLAUDE_CODE_EXECUTABLE".into(), "/custom/claude".into());
    let r = resolve_command_with(&claude_sys, CommandKind::Acp, true, &data_copy, Some(bin_global.as_os_str()), no_env);
    assert!(r.extra_env.is_empty());

    let mut codex_sys = builtin("codex");
    codex_sys.runtime = Some("system".into());
    let r = resolve_command_with(
        &codex_sys,
        CommandKind::Acp,
        true,
        &data_copy,
        Some(bin_global.as_os_str()),
        |k| k == "CODEX_PATH",
    );
    assert!(r.extra_env.is_empty());
}

#[cfg(unix)]
#[test]
fn user_changed_commands_and_option_off_are_untouched() {
    let tmp = TempDir::new("untouched");
    let data = tmp.path().join("data");
    let bin = tmp.path().join("bin");
    write_executable(&bin, "node", "#!/bin/sh\nexit 0\n");
    write_executable(&bin, "claude", "#!/bin/sh\nexit 0\n");
    seed_copy(&data, "claude", "0.120.1");
    seed_copy(&data, "dsh", "0.2.1-rc.2");
    seed_copy(&data, "opencode", "1.19.6");

    // User-changed command: not managed even when managed_agents = true.
    let mut custom_dsh = builtin("dsh");
    custom_dsh.command = "/usr/local/bin/my-dsh".into();
    assert!(is_managed_def(&custom_dsh).is_none());
    let r = resolve_command_with(&custom_dsh, CommandKind::Acp, true, &data, Some(bin.as_os_str()), |_| false);
    assert_eq!(r.program, "/usr/local/bin/my-dsh");
    assert_eq!(r.args, vec!["--profile", "acp"]);
    assert!(!r.used_baton_copy);

    let mut custom_claude = builtin("claude");
    custom_claude.command = "/my/claude-acp".into();
    assert!(is_managed_def(&custom_claude).is_none());

    let mut unpinned_claude = builtin("claude");
    unpinned_claude.args = vec!["-y".into(), "@agentclientprotocol/claude-agent-acp@latest".into()];
    assert!(is_managed_def(&unpinned_claude).is_none());

    assert!(is_managed_def(&builtin("antigravity")).is_none());

    // Option off (managed_agents = false): byte-for-byte identical to old behavior.
    let claude = builtin("claude");
    let r = resolve_command_with(&claude, CommandKind::Acp, false, &data, Some(bin.as_os_str()), |_| false);
    assert_eq!(r.program, "npx");
    assert_eq!(r.args, claude.args);
    assert_eq!(r.extra_env, vec![("CLAUDE_CODE_EXECUTABLE".into(), bin.join("claude").display().to_string())]);
    assert!(!r.used_baton_copy);

    let dsh = builtin("dsh");
    let r = resolve_command_with(&dsh, CommandKind::Acp, false, &data, Some(bin.as_os_str()), |_| false);
    assert_eq!(r.program, "dsh");
    assert_eq!(r.args, vec!["--profile", "acp"]);
    assert!(!r.used_baton_copy);
    assert!(!r.install_in_background);

    let opencode = builtin("opencode");
    let r = resolve_command_with(&opencode, CommandKind::Acp, false, &data, Some(bin.as_os_str()), |_| false);
    assert_eq!(r.program, "opencode");
    assert_eq!(r.args, vec!["acp"]);
    assert!(!r.used_baton_copy);
}

// ---------- fake npm/node installs, verification, failure recovery, joined installs ----------

#[cfg(unix)]
#[test]
fn installs_all_four_agents_and_runs_opencode_postinstall_and_version_checks() {
    let tmp = TempDir::new("install-all");
    let data = tmp.path().join("data");
    let bin = tmp.path().join("bin");
    let flag_log = tmp.path().join("npm-flags.log");

    // Fake `node`: supports `postinstall.mjs` (writes >1MB executable into bin/opencode.exe)
    // and `<script> --version` (executes the shell script directly).
    write_executable(
        &bin,
        "node",
        r#"#!/bin/sh
if [ "$1" = "postinstall.mjs" ]; then
    {
        printf '#!/bin/sh\necho opencode 1.19.6\nexit 0\n'
        dd if=/dev/zero bs=1024 count=1100 2>/dev/null | tr '\0' ' '
    } > bin/opencode.exe
    chmod 755 bin/opencode.exe
    exit 0
fi
script="$1"
shift
exec /bin/sh "$script" "$@"
"#,
    );

    // Fake `npm`: reads package.json in cwd, logs flags, populates node_modules/<pkg>.
    write_executable(
        &bin,
        "npm",
        &format!(
            r#"#!/bin/sh
printf '%s\n' "$*" >> "{flag_log}"
pkg_json=$(cat package.json)
case "$pkg_json" in
    *"@agentclientprotocol/claude-agent-acp"*)
        mkdir -p node_modules/@agentclientprotocol/claude-agent-acp/dist
        printf '{{"name":"@agentclientprotocol/claude-agent-acp","bin":{{"claude-agent-acp":"dist/index.js"}}}}' > node_modules/@agentclientprotocol/claude-agent-acp/package.json
        printf '#!/bin/sh\necho claude\n' > node_modules/@agentclientprotocol/claude-agent-acp/dist/index.js
        ;;
    *"@agentclientprotocol/codex-acp"*)
        mkdir -p node_modules/@agentclientprotocol/codex-acp/dist node_modules/@openai/codex/bin
        printf '{{"name":"@agentclientprotocol/codex-acp","bin":{{"codex-acp":"dist/index.js"}}}}' > node_modules/@agentclientprotocol/codex-acp/package.json
        printf '#!/bin/sh\necho codex-acp\n' > node_modules/@agentclientprotocol/codex-acp/dist/index.js
        printf '#!/bin/sh\necho codex\n' > node_modules/@openai/codex/bin/codex.js
        ;;
    *"@deepseek-ai/dsh"*)
        mkdir -p node_modules/@deepseek-ai/dsh/dist
        printf '{{"name":"@deepseek-ai/dsh","bin":{{"dsh":"dist/cli.js"}}}}' > node_modules/@deepseek-ai/dsh/package.json
        printf '#!/bin/sh\nif [ "$1" = "--version" ]; then echo dsh 0.2.1-rc.2; exit 0; fi\nexit 1\n' > node_modules/@deepseek-ai/dsh/dist/cli.js
        ;;
    *"opencode-ai"*)
        mkdir -p node_modules/opencode-ai/bin
        printf '{{"name":"opencode-ai","bin":{{"opencode":"bin/opencode.exe"}}}}' > node_modules/opencode-ai/package.json
        printf 'tiny 479-byte stub\n' > node_modules/opencode-ai/bin/opencode.exe
        printf '// postinstall\n' > node_modules/opencode-ai/postinstall.mjs
        ;;
    *)
        echo "unexpected package.json: $pkg_json" >&2
        exit 1
        ;;
esac
"#,
            flag_log = flag_log.display()
        ),
    );

    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let path_env = Some(bin.as_os_str().to_os_string());
    let recorder = Arc::new(Recorder::default());
    let core = Core::new(
        Dirs { config: tmp.path().join("config"), data: data.clone() },
        "0.1.0",
        recorder.clone(),
        rt.handle().clone(),
        Options { migrate_legacy: false, sessions_dir: "native-sessions", managed_agents: true },
    );

    rt.block_on(async {
        for s in MANAGED_SPECS {
            let installed = install_version_inner(
                Some(core.clone()),
                data.clone(),
                s,
                s.tested_version.to_string(),
                path_env.clone(),
            )
            .await
            .unwrap_or_else(|e| panic!("install {} failed: {e}", s.id));
            assert_eq!(installed.version, s.tested_version);
            assert!(installed.entry_path.is_file());
            let cur = read_current(&data, s.id).unwrap();
            assert_eq!(cur.version, s.tested_version);
            if s.id == "codex" {
                assert!(cur.bundled_codex_js().is_some());
            }
            if s.id == "opencode" {
                assert!(std::fs::metadata(&cur.entry_path).unwrap().len() >= OPENCODE_MIN_BIN_BYTES);
            }
        }
    });

    // Verify --ignore-scripts was passed for claude/codex and omitted for dsh/opencode.
    let flags: Vec<String> = std::fs::read_to_string(&flag_log).unwrap().lines().map(String::from).collect();
    assert_eq!(flags.len(), 4);
    assert!(flags[0].contains("--ignore-scripts"), "claude: {}", flags[0]);
    assert!(flags[1].contains("--ignore-scripts"), "codex: {}", flags[1]);
    assert!(!flags[2].contains("--ignore-scripts"), "dsh: {}", flags[2]);
    assert!(!flags[3].contains("--ignore-scripts"), "opencode: {}", flags[3]);

    // Verify `agent-install` events were emitted (`installing` + `done` for each).
    let events: Vec<(String, String, String)> = recorder
        .0
        .lock()
        .unwrap()
        .iter()
        .filter(|(n, _)| n == "agent-install")
        .map(|(_, p)| {
            (
                p["agentId"].as_str().unwrap().to_string(),
                p["state"].as_str().unwrap().to_string(),
                p["version"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert_eq!(events.len(), 8);
    assert_eq!(events[0], ("claude".into(), "installing".into(), "0.120.1".into()));
    assert_eq!(events[1], ("claude".into(), "done".into(), "0.120.1".into()));
}

#[cfg(unix)]
#[test]
fn broken_install_leaves_old_version_current_and_cleans_tmp() {
    let tmp = TempDir::new("broken");
    let data = tmp.path().join("data");
    let bin = tmp.path().join("bin");

    seed_copy(&data, "dsh", "0.2.1-rc.1");

    write_executable(
        &bin,
        "node",
        "#!/bin/sh\nscript=\"$1\"; shift; exec /bin/sh \"$script\" \"$@\"\n",
    );
    // Fake npm installs a dsh whose `--version` exits 1!
    write_executable(
        &bin,
        "npm",
        r#"#!/bin/sh
mkdir -p node_modules/@deepseek-ai/dsh/dist
printf '{"name":"@deepseek-ai/dsh","bin":{"dsh":"dist/cli.js"}}' > node_modules/@deepseek-ai/dsh/package.json
printf '#!/bin/sh\necho broken >&2\nexit 1\n' > node_modules/@deepseek-ai/dsh/dist/cli.js
"#,
    );

    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let err = rt
        .block_on(install_version_inner(
            None,
            data.clone(),
            spec("dsh").unwrap(),
            "0.2.1-rc.2".into(),
            Some(bin.as_os_str().to_os_string()),
        ))
        .unwrap_err();
    assert!(err.contains("broken"), "err was: {err}");

    // Old version is still current and no .tmp-* dir was left behind.
    let cur = read_current(&data, "dsh").unwrap();
    assert_eq!(cur.version, "0.2.1-rc.1");
    let entries: Vec<String> = std::fs::read_dir(agent_dir(&data, "dsh"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(!entries.iter().any(|n| n.starts_with(".tmp-")), "leftover tmp: {entries:?}");
    assert!(!entries.iter().any(|n| n == "0.2.1-rc.2"), "broken version dir: {entries:?}");
}

#[cfg(unix)]
#[test]
fn concurrent_installs_join_single_npm_run() {
    let tmp = TempDir::new("join");
    let data = tmp.path().join("data");
    let bin = tmp.path().join("bin");
    let counter = tmp.path().join("runs");

    write_executable(&bin, "node", "#!/bin/sh\nexit 0\n");
    write_executable(
        &bin,
        "npm",
        &format!(
            r#"#!/bin/sh
echo x >> "{counter}"
sleep 0.25
mkdir -p node_modules/@agentclientprotocol/claude-agent-acp/dist
printf '{{"name":"@agentclientprotocol/claude-agent-acp","bin":{{"claude-agent-acp":"dist/index.js"}}}}' > node_modules/@agentclientprotocol/claude-agent-acp/package.json
printf '// ok\n' > node_modules/@agentclientprotocol/claude-agent-acp/dist/index.js
"#,
            counter = counter.display()
        ),
    );

    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let path_env = Some(bin.as_os_str().to_os_string());
    let (r1, r2) = rt.block_on(async {
        let f1 = install_version_inner(None, data.clone(), spec("claude").unwrap(), "0.120.1".into(), path_env.clone());
        let f2 = install_version_inner(None, data.clone(), spec("claude").unwrap(), "0.120.1".into(), path_env);
        tokio::join!(f1, f2)
    });
    assert_eq!(r1.unwrap().version, "0.120.1");
    assert_eq!(r2.unwrap().version, "0.120.1");
    let runs = std::fs::read_to_string(&counter).unwrap().lines().count();
    assert_eq!(runs, 1, "npm should run only once for joined callers");
}

// ---------- registry check_all (local axum server, no network) ----------

#[test]
fn check_all_queries_only_installed_handles_prerelease_and_errors() {
    let tmp = TempDir::new("check-all");
    let data = tmp.path().join("data");
    seed_copy(&data, "claude", "0.120.1");
    seed_copy(&data, "dsh", "0.2.1-rc.2");
    seed_copy(&data, "opencode", "1.19.6");
    // codex is NOT installed -> must be skipped.

    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        let routes: Arc<BTreeMap<String, (StatusCode, String)>> = Arc::new(BTreeMap::from([
            (
                "@agentclientprotocol/claude-agent-acp/latest".into(),
                (StatusCode::OK, json!({ "version": "0.121.0" }).to_string()),
            ),
            (
                "@deepseek-ai/dsh/latest".into(),
                (StatusCode::OK, json!({ "version": "0.2.1-rc.10" }).to_string()),
            ),
            (
                "opencode-ai/latest".into(),
                (StatusCode::INTERNAL_SERVER_ERROR, "oops".into()),
            ),
        ]));
        let app = Router::new()
            .route(
                "/{*path}",
                get(
                    |State(map): State<Arc<BTreeMap<String, (StatusCode, String)>>>,
                     axum::extract::Path(path): axum::extract::Path<String>| async move {
                        let decoded = path.replace("%2F", "/").replace("%2f", "/");
                        match map.get(&decoded) {
                            Some((status, body)) => (*status, Body::from(body.clone())),
                            None => (StatusCode::NOT_FOUND, Body::from("not found")),
                        }
                    },
                ),
            )
            .with_state(routes);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let base = format!("http://127.0.0.1:{}", addr.port());
        let defs = default_agents();
        let results = check_all_with_base(&data, &defs, &base).await;
        server.abort();

        assert_eq!(results.len(), 3);
        let by_id = |id: &str| results.iter().find(|r| r.agent_id == id).unwrap();
        assert_eq!(by_id("claude").latest.as_deref(), Some("0.121.0"));
        assert!(by_id("claude").newer);
        assert_eq!(by_id("dsh").latest.as_deref(), Some("0.2.1-rc.10"));
        assert!(by_id("dsh").newer, "0.2.1-rc.10 > 0.2.1-rc.2");
        assert_eq!(by_id("opencode").latest, None);
        assert!(!by_id("opencode").newer);
    });
}

// ---------- update stops idle processes and keeps busy ones running ----------

#[cfg(unix)]
#[test]
fn update_stops_idle_runtime_and_reports_busy_runtime() {
    let tmp = TempDir::new("update-hub");
    let data = tmp.path().join("data");
    let config = tmp.path().join("config");
    let bin = tmp.path().join("bin");
    std::fs::create_dir_all(&config).unwrap();

    // Fake ACP script that handles initialize, session/new, session/resume, and a slow session/prompt.
    let acp_script = r#"#!/bin/sh
while IFS= read -r line; do
    rest=${line#*'"id":'}
    id=${rest%%,*}
    id=${id%%\}*}
    case "$line" in
        *'"method":"initialize"'*)
            printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":{}}}\n' "$id"
            ;;
        *'"method":"session/new"'*)
            printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"s1"}}\n' "$id"
            ;;
        *'"method":"session/resume"'*)
            printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id"
            ;;
        *'"method":"session/prompt"'*)
            /bin/sleep 0.6
            printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id"
            ;;
    esac
done
"#;

    let v1 = seed_copy(&data, "claude", "0.120.0");
    std::fs::write(&v1, acp_script).unwrap();

    write_executable(
        &bin,
        "node",
        "#!/bin/sh\nscript=\"$1\"; shift; exec /bin/sh \"$script\" \"$@\"\n",
    );
    write_executable(
        &bin,
        "npm",
        r#"#!/bin/sh
mkdir -p node_modules/@agentclientprotocol/claude-agent-acp/dist
printf '{"name":"@agentclientprotocol/claude-agent-acp","bin":{"claude-agent-acp":"dist/index.js"}}' > node_modules/@agentclientprotocol/claude-agent-acp/package.json
printf '#!/bin/sh\nexit 0\n' > node_modules/@agentclientprotocol/claude-agent-acp/dist/index.js
"#,
    );

    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let dirs = Dirs { config: config.clone(), data: data.clone() };
    let core = Core::new(
        dirs,
        "0.1.0",
        Arc::new(Recorder::default()),
        rt.handle().clone(),
        Options { migrate_legacy: false, sessions_dir: "native-sessions", managed_agents: true },
    );
    let mut claude = builtin("claude");
    // Point PATH in def.env at our fake bin so Hub spawns fake node.
    claude.env.insert("PATH".into(), bin.display().to_string());
    let profiles = Arc::new(Profiles::load(&config, &data));
    let mcp = Arc::new(McpStore::load(&config));
    let hub = Hub::new(core.clone(), vec![claude], profiles, mcp, config.join("options.json"));
    core.manage(hub);

    // Override resolve path for test by invoking install_version_inner + hub.stop_idle directly
    // (we don't mutate process PATH).
    rt.block_on(async {
        let hub = core.state::<Hub>();
        // Start an idle runtime using our fake script directly via a synthetic runtime entry:
        let def = hub.def("claude").unwrap();
        let resolved = resolve_command_with(
            &def,
            CommandKind::Acp,
            true,
            &data,
            Some(bin.as_os_str()),
            |_| false,
        );
        assert!(resolved.used_baton_copy);
        // Spawn a real fake ACP process into Hub by adding a custom-path wrapper? Instead, test
        // Hub's own `new_session` / `prompt` / `stop_idle` with a direct script def:
        let (conn, init) = {
            let (conn, mut incoming) = crate::acp::AcpConnection::spawn(crate::acp::SpawnSpec {
                command: &resolved.program,
                args: &resolved.args,
                env: &def.env,
                cwd: None,
            })
            .unwrap();
            let c = conn.clone();
            tokio::spawn(async move {
                while let Some(msg) = incoming.recv().await {
                    if let crate::acp::Incoming::Response { id, result } = msg {
                        c.resolve(id, result).await;
                    }
                }
            });
            let init = conn.request("initialize", json!({ "protocolVersion": 1 })).await.unwrap();
            (conn, init)
        };
        assert_eq!(init["protocolVersion"], 1);
        conn.kill();
    });

    // End-to-end test of Hub::stop_idle with idle vs busy turn:
    let script_path = write_executable(tmp.path(), "fake-acp.sh", acp_script);
    let mut direct_def = builtin("claude");
    direct_def.command = script_path.display().to_string();
    direct_def.args = Vec::new();
    let core2 = Core::new(
        Dirs { config: config.clone(), data: data.clone() },
        "0.1.0",
        Arc::new(Recorder::default()),
        rt.handle().clone(),
        Options { migrate_legacy: false, sessions_dir: "native-sessions", managed_agents: false },
    );
    let profiles2 = Arc::new(Profiles::load(&config, &data));
    let mcp2 = Arc::new(McpStore::load(&config));
    core2.manage(Hub::new(core2.clone(), vec![direct_def], profiles2, mcp2, config.join("options2.json")));

    rt.block_on(async {
        let hub = core2.state::<Hub>();
        let sess = hub
            .new_session("claude", tmp.path().to_str().unwrap(), &Launch::new(), json!([]), &Default::default(), Value::Null)
            .await
            .unwrap();
        let sid = sess["sessionId"].as_str().unwrap().to_string();

        // While idle: stop_idle stops the process and returns old_still_running = false.
        assert!(!hub.stop_idle("claude").await);
        tokio::time::sleep(Duration::from_millis(50)).await;
        let list = hub.list().await;
        assert!(!list[0].running);

        // Start a busy prompt turn in the background, then call stop_idle.
        let hub_prompt = hub.clone();
        let sid_clone = sid.clone();
        let prompt_task = tokio::spawn(async move {
            hub_prompt.prompt("claude", &sid_clone, "hello", &[]).await
        });
        // Wait briefly for the prompt to start and enter the busy turn.
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(hub.stop_idle("claude").await, "busy process must stay running and report old_still_running=true");

        // The busy turn still finishes cleanly!
        let reply = prompt_task.await.unwrap().unwrap();
        assert_eq!(reply["stopReason"], "end_turn");

        // Now that the turn finished, stop_idle stops it.
        assert!(!hub.stop_idle("claude").await);
    });
}

#[cfg(unix)]
#[test]
fn login_command_quotes_spaces_in_data_dir() {
    let tmp = TempDir::new("space dir");
    let data = tmp.path().join("Application Support").join("app.baton.native");
    let bin = tmp.path().join("bin");
    write_executable(&bin, "node", "#!/bin/sh\nexit 0\n");
    let entry = seed_copy(&data, "opencode", "1.19.6");

    let resolved = resolve_command_with(
        &builtin("opencode"),
        CommandKind::Login { extra_args: None },
        true,
        &data,
        Some(bin.as_os_str()),
        |_| false,
    );
    assert_eq!(resolved.program, entry.display().to_string());
    let line = crate::login::command_line(&resolved.program, &resolved.args, &resolved.extra_env);
    assert!(line.starts_with('\''), "program with spaces must be quoted: {line}");
    assert!(line.ends_with("' auth login"), "line was: {line}");
}

#[cfg(unix)]
#[test]
fn update_keeps_old_folder_until_next_start_cleanup_and_reports_agent_versions() {
    let tmp = TempDir::new("update-versions");
    let data = tmp.path().join("data");
    let bin = tmp.path().join("bin");

    seed_copy(&data, "claude", "0.120.0");
    write_executable(&bin, "node", "#!/bin/sh\nexit 0\n");
    write_executable(&bin, "claude", "#!/bin/sh\necho '2.1.352 (Claude Code)'\n");
    write_executable(&bin, "codex", "#!/bin/sh\necho 'codex-cli 0.176.1'\n");
    write_executable(
        &bin,
        "npm",
        r#"#!/bin/sh
mkdir -p node_modules/@agentclientprotocol/claude-agent-acp/dist
printf '{"name":"@agentclientprotocol/claude-agent-acp","bin":{"claude-agent-acp":"dist/index.js"}}' > node_modules/@agentclientprotocol/claude-agent-acp/package.json
printf '// v2\n' > node_modules/@agentclientprotocol/claude-agent-acp/dist/index.js
"#,
    );

    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        let updated = install_version_inner(
            None,
            data.clone(),
            spec("claude").unwrap(),
            "0.120.1".into(),
            Some(bin.as_os_str().to_os_string()),
        )
        .await
        .unwrap();
        assert_eq!(updated.version, "0.120.1");
        assert_eq!(read_current(&data, "claude").unwrap().version, "0.120.1");
        // Old version folder stays on disk while running (Windows may lock files in it).
        assert!(agent_dir(&data, "claude").join("0.120.0").is_dir());

        let defs = default_agents();
        let versions = agent_versions_with(&data, &defs, Some(bin.as_os_str())).await;
        assert_eq!(versions.len(), 4);
        let c = versions.iter().find(|v| v.agent_id == "claude").unwrap();
        assert_eq!(c.version.as_deref(), Some("0.120.1"));
        assert_eq!(c.tested, "0.120.1");
        assert_eq!(c.runtime, AgentRuntime::Baton);
        let sys_c = c.system.as_ref().unwrap();
        assert_eq!(sys_c.path, bin.join("claude").display().to_string());
        assert_eq!(sys_c.version.as_deref(), Some("2.1.352"));

        let x = versions.iter().find(|v| v.agent_id == "codex").unwrap();
        assert_eq!(x.version, None);
        assert_eq!(x.system.as_ref().unwrap().version.as_deref(), Some("0.176.1"));
    });

    // Next start cleanup removes the superseded 0.120.0 directory and keeps 0.120.1.
    delete_all(&retire_stale(&data));
    assert!(!agent_dir(&data, "claude").join("0.120.0").exists());
    assert!(agent_dir(&data, "claude").join("0.120.1").is_dir());
}

