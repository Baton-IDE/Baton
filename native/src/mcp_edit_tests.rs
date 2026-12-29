//! The cases of `src/mcp/helpers.test.ts`.

use super::*;
use baton_core::mcp::McpTool;
use serde_json::json;

fn row(name: &str, value: &str) -> McpEnvVar {
    McpEnvVar { name: name.into(), value: value.into() }
}

fn stdio_draft() -> Draft {
    Draft {
        name: "filesystem".into(),
        command: "npx".into(),
        args: "-y\n@modelcontextprotocol/server-filesystem\n/tmp".into(),
        ..Draft::new()
    }
}

fn http_draft(url: &str) -> Draft {
    Draft { name: "remote".into(), http: true, url: url.into(), ..Draft::new() }
}

fn stdio(name: &str, command: &str, args: &[&str], env: &[(&str, &str)]) -> McpServerConfig {
    let env = env.iter().map(|(name, value)| row(name, value)).collect();
    let args = args.iter().map(|arg| arg.to_string()).collect();
    McpServerConfig { name: name.into(), enabled: true, transport: McpTransport::Stdio { command: command.into(), args, env } }
}

fn http(name: &str, url: &str, headers: &[(&str, &str)]) -> McpServerConfig {
    let headers = headers.iter().map(|(name, value)| row(name, value)).collect();
    McpServerConfig { name: name.into(), enabled: true, transport: McpTransport::Http { url: url.into(), headers } }
}

fn name_error(name: &str, taken: &[&str]) -> &'static str {
    let taken: Vec<_> = taken.iter().map(|name| name.to_string()).collect();
    Draft { name: name.into(), ..stdio_draft() }.errors(&taken).name.unwrap_or_default()
}

fn names(found: &Import) -> Vec<&str> {
    found.servers.iter().map(|server| server.name.as_str()).collect()
}

fn skipped(found: &Import) -> Vec<(&str, &str)> {
    found.skipped.iter().map(|(name, reason)| (name.as_str(), reason.as_str())).collect()
}

fn failure(result: Result<Import, String>) -> String {
    result.err().expect("an error")
}

#[test]
fn names_are_checked() {
    assert!(!stdio_draft().errors(&["other".into()]).any());
    assert_eq!(name_error("   ", &[]), "Enter a server name.");
    assert!(name_error("bad name!", &[]).contains("letters"));
    assert!(name_error(&"a".repeat(65), &[]).contains("64"));
    assert!(name_error("baton", &[]).contains("baton") && name_error("Baton", &[]).contains("baton"));
    assert!(name_error("dup", &["dup"]).contains("already"));
    assert!(name_error("Dup", &["dup"]).contains("already"), "core refuses these too");
    assert_eq!(name_error(&("A_z-09".repeat(10) + "abcd"), &[]), "");
}

#[test]
fn commands_and_variables_are_checked() {
    assert!(Draft { command: "  ".into(), ..stdio_draft() }.errors(&[]).command.is_some());
    let env = |env: &[(&str, &str)]| {
        let env = env.iter().map(|(name, value)| row(name, value)).collect();
        Draft { env, ..stdio_draft() }.errors(&[])
    };
    assert!(env(&[("", "secret")]).pairs.unwrap().contains("environment variable name"));
    assert!(env(&[("TOKEN", "1"), ("TOKEN", "2")]).pairs.unwrap().contains("same name"));
    assert!(!env(&[("TOKEN", "1"), ("token", "2")]).any());
    assert!(!env(&[("TOKEN", "1"), ("", "")]).any(), "an empty row is ignored");
}

#[test]
fn addresses_and_headers_are_checked() {
    for url in ["https://api.test/mcp", "http://localhost:3000/mcp", "http://127.0.0.1:8080", "http://[::1]:8080/mcp"] {
        assert!(!http_draft(url).errors(&[]).any(), "{url}");
    }
    let error = |url| http_draft(url).errors(&[]).url.unwrap_or_default();
    assert_eq!(error(""), "Enter the server URL.");
    assert!(error("not-a-url").contains("valid URL"));
    assert!(error("http://example.com/mcp").contains("localhost (127"));
    assert!(error("ftp://example.com/mcp").starts_with("Only https"));

    let headers = |headers| Draft { headers, ..http_draft("https://a.test") }.errors(&[]).pairs.unwrap();
    assert!(headers(vec![row("", "Bearer x")]).contains("header name"));
    assert!(headers(vec![row("Authorization", "a"), row("authorization", "b")]).contains("same name"));
}

#[test]
fn drafts_become_servers_and_back() {
    let draft = Draft {
        name: " fs ".into(),
        command: " npx ".into(),
        args: " -y \n\n  @mcp/fs  \r\n  ".into(),
        env: vec![row(" KEY ", "val"), row("", "")],
        ..Draft::new()
    };
    let server = draft.server();
    assert!(server == stdio("fs", "npx", &["-y", "@mcp/fs"], &[("KEY", "val")]));
    assert_eq!(summary(&server), "npx -y @mcp/fs");
    assert!(Draft::of(&server).server() == server);

    let draft = Draft {
        name: " remote ".into(),
        headers: vec![row(" Authorization ", "Bearer 123")],
        ..http_draft(" https://example.com/mcp ")
    };
    let server = draft.server();
    assert!(server == http("remote", "https://example.com/mcp", &[("Authorization", "Bearer 123")]));
    assert_eq!((summary(&server).as_str(), type_name(&server)), ("https://example.com/mcp", "http"));
    assert!(Draft::of(&server).server() == server);
}

#[test]
fn json_with_and_without_a_wrapper_is_imported() {
    let text = json!({ "mcpServers": {
        "filesystem": { "command": "npx", "args": ["-y", "fs", "/workspace"], "env": { "API_KEY": "secret", "DEBUG": "1" } },
        "docs": { "type": "http", "url": "https://docs.example.com/mcp", "headers": { "Authorization": "Bearer tok" } },
    }});
    let found = import_text(&text.to_string(), Format::Auto, &[]).ok().unwrap();
    assert!(found.skipped.is_empty());
    assert!(found.servers[0] == stdio("filesystem", "npx", &["-y", "fs", "/workspace"], &[("API_KEY", "secret"), ("DEBUG", "1")]));
    assert!(found.servers[1] == http("docs", "https://docs.example.com/mcp", &[("Authorization", "Bearer tok")]));

    let text = json!({
        "local": { "url": "http://localhost:8080/mcp" },
        "disabled_srv": { "command": "node", "args": ["server.js"], "disabled": true },
    });
    let found = import(&text, &[]).ok().unwrap();
    assert!(found.servers[0] == http("local", "http://localhost:8080/mcp", &[]));
    assert!(found.servers[1] == McpServerConfig { enabled: false, ..stdio("disabled_srv", "node", &["server.js"], &[]) });
    // A server that has the name of a wrapper.
    assert_eq!(names(&import(&json!({ "servers": { "command": "x" } }), &[]).ok().unwrap()), ["servers"]);
}

#[test]
fn what_cannot_be_imported_is_listed_with_the_reason() {
    let text = json!({ "mcpServers": {
        "legacy": { "type": "sse", "url": "https://legacy.example.com/sse" },
        "existing": { "command": "npx", "args": ["foo"] },
        "baton": { "command": "npx", "args": ["bar"] },
        "bad name": { "command": "npx" },
        "insecure": { "type": "http", "url": "http://remote.example.com/mcp" },
        "good": { "command": "uvx", "args": ["mcp-server-git"] },
        "GOOD": { "command": "uvx" },
        "pipe": { "type": "ws", "url": "https://a.test" },
        "nothing": {},
        "text": "npx",
        "args": { "command": "x", "args": [1] },
        "env": { "command": "x", "env": { "A": [] } },
    }});
    let found = import(&text, &["existing".into()]).ok().unwrap();
    assert_eq!(names(&found), ["good"]);
    let insecure = "http:// works only for localhost (127.0.0.1, ::1). Use https:// for remote servers.";
    assert_eq!(
        skipped(&found),
        [
            ("legacy", "SSE servers aren't supported yet."),
            ("existing", TAKEN),
            ("baton", "“baton” is a reserved name, so it can't be imported."),
            ("bad name", BAD_NAME),
            ("insecure", insecure),
            ("GOOD", TAKEN),
            ("pipe", "Unsupported transport (ws)."),
            ("nothing", "A command or url field is required."),
            ("text", "The server configuration isn't valid."),
            ("args", "args must be an array of strings."),
            ("env", "The env field isn't valid."),
        ]
    );
}

#[test]
fn texts_that_are_no_configuration_are_refused() {
    let error = |text| failure(import_text(text, Format::Json, &[]));
    assert!(!error("   ").is_empty());
    assert!(error("{invalid").contains("JSON"));
    assert!(error("[]").contains("object") && error("\"text\"").contains("object"));
    assert!(error("{\"mcpServers\": []}").contains("mcpServers"));
    assert!(error("{\"mcp_servers\": []}").contains("mcp_servers"));
}

#[test]
fn the_shapes_of_vs_code_and_codex_are_imported() {
    let code = json!({ "servers": {
        "fs": { "type": "stdio", "command": "npx", "args": ["-y", "fs"], "env": { "ROOT": "/work" } },
        "docs": { "type": "http", "url": "https://docs.example.com/mcp", "headers": { "Authorization": "Bearer t" } },
        "legacy": { "type": "sse", "url": "https://old.example.com/sse" },
    }, "inputs": [] });
    let found = import(&code, &[]).ok().unwrap();
    assert!(found.servers[0] == stdio("fs", "npx", &["-y", "fs"], &[("ROOT", "/work")]));
    assert!(found.servers[1] == http("docs", "https://docs.example.com/mcp", &[("Authorization", "Bearer t")]));
    assert_eq!(skipped(&found), [("legacy", "SSE servers aren't supported yet.")]);

    let codex = json!({ "mcp_servers": {
        "github": { "command": "npx", "env": { "GITHUB_TOKEN": "t", "RETRIES": 3, "RATE": 2.0, "VERBOSE": true }, "enabled": false },
        "docs": { "url": "https://d.dev/mcp", "http_headers": { "X-Team": "core" } },
        "rows": { "command": "x", "env": [{ "name": " A ", "value": "1" }, { "name": "B" }] },
        "api": { "url": "https://api.example.com/mcp", "bearer_token_env_var": "API_TOKEN" },
        "more": { "url": "https://api.example.com/mcp", "env_http_headers": { "X": "Y" } },
    }});
    let found = import(&codex, &[]).ok().unwrap();
    let env = [("GITHUB_TOKEN", "t"), ("RETRIES", "3"), ("RATE", "2"), ("VERBOSE", "true")];
    assert!(found.servers[0] == McpServerConfig { enabled: false, ..stdio("github", "npx", &[], &env) });
    assert!(found.servers[1] == http("docs", "https://d.dev/mcp", &[("X-Team", "core")]));
    assert!(found.servers[2] == stdio("rows", "x", &[], &[("A", "1"), ("B", "")]));
    assert_eq!(
        skipped(&found),
        [
            ("api", "bearer_token_env_var isn't supported yet · add it as a header"),
            ("more", "env_http_headers isn't supported yet · enter the header values directly"),
        ]
    );
}

#[test]
fn toml_is_recognized_and_imported() {
    assert_eq!(Format::Auto.resolve("  {\"mcpServers\": {}}"), Format::Json);
    assert_eq!(Format::Auto.resolve("[mcp_servers.a]\ncommand = \"x\""), Format::Toml);
    assert_eq!(Format::Toml.resolve("{}"), Format::Toml);
    assert_eq!(Format::Json.resolve("[a]"), Format::Json);

    let text = "[mcp_servers.github]\ncommand = \"npx\"\nargs = [\"-y\", \"srv\"]\nenv = { GITHUB_TOKEN = \"t\" }";
    let found = import_text(text, Format::Auto, &["other".into()]).ok().unwrap();
    assert!(found.servers == [stdio("github", "npx", &["-y", "srv"], &[("GITHUB_TOKEN", "t")])]);
    assert!(failure(import_text("= broken", Format::Toml, &[])).starts_with("The TOML isn't valid"));
    assert!(!failure(import_text("   ", Format::Auto, &[])).is_empty());
}

#[test]
fn the_agents_own_servers_are_grouped_and_compared() {
    let agent = |id: &str, name: &str| McpAgentSupport { agent_id: id.into(), agent_name: name.into(), http: None };
    let support = [agent("claude", "Claude"), agent("codex", "Codex")];
    let own = |agent: &str, source: &str, name: &str| McpAgentOwnServer {
        agent_id: agent.into(),
        source: source.into(),
        name: name.into(),
        kind: "stdio".into(),
        summary: "npx".into(),
    };
    let own = [
        own("claude", "~/.claude.json", "github"),
        own("claude", "~/.claude.json", "sentry"),
        own("codex", "~/.codex/config.toml", "github"),
        own("dsh", "", "other"),
        own("opencode", "", "linear"),
    ];
    let groups = own_groups(&own, &support);
    let seen: Vec<_> = groups.iter().map(|group| (group.agent.as_str(), &group.sources[..], group.servers.len())).collect();
    assert_eq!(
        seen,
        [
            ("Claude", &["~/.claude.json"][..], 2),
            ("Codex", &["~/.codex/config.toml"], 1),
            ("DeepSeek", &[], 1),
            ("OpenCode", &[], 1),
        ]
    );

    let warning = |name| conflict_warning(name, &own, &support);
    assert_eq!(warning("sentry").unwrap(), "Also in the Claude settings · it may be attached twice");
    assert_eq!(warning("github").unwrap(), "Also in the Claude, Codex settings · it may be attached twice");
    assert!(warning("none").is_none());
}

#[test]
fn a_check_is_summed_up() {
    let tool = |name: &str| McpTool { name: name.into(), description: None };
    let result = McpCheckResult { ok: true, tools: vec![tool("read_file"), tool("list_dir")], elapsed_ms: 142, ..Default::default() };
    assert_eq!(check_summary(&result), "Connected · Tools: 2 · 142ms");
}
