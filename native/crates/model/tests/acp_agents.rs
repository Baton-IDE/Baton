//! Synthetic ACP sample suites for each supported agent (`tests/acp/<agent>.json`).
//!
//! Feeds raw `session/update` payloads through `AppState`, summarizes the resulting items,
//! compares them with each fixture's `expected` list, and checks save/reload compatibility.

use baton_model::{
    Action, AgentUpdate, AppState, ChatItem, Launch, PlanEntry, Session, ToolCallContent,
    session_key, tool_input,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;

const AGENTS: [&str; 5] = ["claude", "codex", "antigravity", "dsh", "opencode"];

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Fixture {
    agent: String,
    cwd: String,
    updates: Vec<Value>,
    expected: Vec<ItemSummary>,
    #[serde(default)]
    expected_logs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ItemSummary {
    kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tool_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    text: Option<TextField>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    locations: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    diffs: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    todos: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    images: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
enum TextField {
    One(String),
    Many(Vec<String>),
}

fn format_todos(entries: &[PlanEntry]) -> Vec<String> {
    entries
        .iter()
        .map(|e| format!("[{}] {}", e.status, e.content))
        .collect()
}

fn summarize_item(item: &ChatItem) -> ItemSummary {
    match item {
        ChatItem::Assistant { text, .. } => ItemSummary {
            kind: "assistant".into(),
            tool_kind: None,
            title: None,
            status: None,
            text: Some(TextField::One(text.clone())),
            locations: Vec::new(),
            diffs: Vec::new(),
            todos: Vec::new(),
            images: Vec::new(),
        },
        ChatItem::Thought { text, .. } => ItemSummary {
            kind: "thought".into(),
            tool_kind: None,
            title: None,
            status: None,
            text: Some(TextField::One(text.clone())),
            locations: Vec::new(),
            diffs: Vec::new(),
            todos: Vec::new(),
            images: Vec::new(),
        },
        ChatItem::Plan { entries, .. } => ItemSummary {
            kind: "plan".into(),
            tool_kind: None,
            title: None,
            status: None,
            text: None,
            locations: Vec::new(),
            diffs: Vec::new(),
            todos: format_todos(entries),
            images: Vec::new(),
        },
        ChatItem::Notice { text, .. } => ItemSummary {
            kind: "notice".into(),
            tool_kind: None,
            title: None,
            status: None,
            text: Some(TextField::One(text.clone())),
            locations: Vec::new(),
            diffs: Vec::new(),
            todos: Vec::new(),
            images: Vec::new(),
        },
        ChatItem::Tool {
            title,
            tool_kind,
            status,
            content,
            locations,
            raw_input,
            ..
        } => {
            let mut texts = Vec::new();
            let mut diffs = Vec::new();
            let mut images = Vec::new();
            for part in content {
                match part {
                    ToolCallContent::Diff { path, .. } => diffs.push(path.clone()),
                    other if tool_input::tool_content_image(other).is_some() => {
                        let info = tool_input::tool_content_image(other).unwrap();
                        images.push(tool_input::image_label(info.mime_type, info.data));
                    }
                    other => {
                        if let Some(t) = other.as_text() {
                            texts.push(t.to_owned());
                        } else if let ToolCallContent::Content {
                            content: Some(block),
                            ..
                        } = other
                            && block.block_type == "resource_link"
                        {
                            let name = block.extra.get("name").and_then(Value::as_str);
                            let uri = block.extra.get("uri").and_then(Value::as_str);
                            let label = match (name, uri) {
                                (Some(n), Some(u)) => format!("{n} ({u})"),
                                (Some(n), None) => n.to_owned(),
                                (None, Some(u)) => u.to_owned(),
                                (None, None) => String::new(),
                            };
                            if !label.is_empty() {
                                texts.push(label);
                            }
                        }
                    }
                }
            }
            let locs = locations
                .iter()
                .map(|l| match l.line {
                    Some(line) if line != 0 => format!("{}:{line}", l.path),
                    _ => l.path.clone(),
                })
                .collect();
            let todos = tool_input::todo_entries(raw_input.as_ref())
                .map(|entries| format_todos(&entries))
                .unwrap_or_default();
            ItemSummary {
                kind: "tool".into(),
                tool_kind: Some(tool_kind.clone()),
                title: Some(title.clone()),
                status: Some(status.clone()),
                text: (!texts.is_empty()).then_some(TextField::Many(texts)),
                locations: locs,
                diffs,
                todos,
                images,
            }
        }
        other => ItemSummary {
            kind: other.kind_name().into(),
            tool_kind: None,
            title: None,
            status: None,
            text: other.text().map(|t| TextField::One(t.to_owned())),
            locations: Vec::new(),
            diffs: Vec::new(),
            todos: Vec::new(),
            images: Vec::new(),
        },
    }
}

fn fixture_path(agent: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("acp")
        .join(format!("{agent}.json"))
}

#[test]
fn acp_agent_samples_match_expected_items_and_round_trip() {
    for agent in AGENTS {
        let path = fixture_path(agent);
        let raw = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
        let fixture: Fixture = serde_json::from_str(&raw)
            .unwrap_or_else(|e| panic!("failed to parse {}: {e}", path.display()));
        assert_eq!(fixture.agent, agent);

        let mut state = AppState::new();
        let session_id = format!("sample-{agent}");
        let key = session_key(&fixture.agent, &session_id);
        state.apply(Action::SessionCreated {
            agent_id: fixture.agent.clone(),
            session_id: session_id.clone(),
            cwd: fixture.cwd.clone(),
            title: format!("Sample {agent}"),
            launch: Launch::new(),
            config_options: Vec::new(),
            modes: None,
            lead: None,
        });

        for update in fixture.updates {
            state.apply(Action::Update(AgentUpdate {
                agent_id: fixture.agent.clone(),
                profile_id: "default".into(),
                session_id: session_id.clone(),
                update,
            }));
        }

        let session = state.session(&key).expect("session must exist");
        let actual: Vec<ItemSummary> = session.items.iter().map(summarize_item).collect();
        assert_eq!(actual, fixture.expected, "item summary mismatch for {agent}");

        let actual_logs = state
            .logs
            .get(&fixture.agent)
            .cloned()
            .unwrap_or_default();
        assert_eq!(actual_logs, fixture.expected_logs, "log mismatch for {agent}");

        // Saved JSON stays React-compatible, holds no _meta output chunks, and reloads identically.
        let saved = session.to_saved_string().expect("serialize saved session");
        assert!(
            !saved.contains("terminal_output_delta")
                && !saved.contains("terminal_output")
                && !saved.contains("mcp_output_delta"),
            "saved session for {agent} must not contain _meta chunk keys"
        );
        let reloaded = Session::from_saved_str(&saved).expect("reload saved session");
        let reloaded_summary: Vec<ItemSummary> = reloaded.items.iter().map(summarize_item).collect();
        assert_eq!(reloaded_summary, fixture.expected, "reload mismatch for {agent}");
    }
}
