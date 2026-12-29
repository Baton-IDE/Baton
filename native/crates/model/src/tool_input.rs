//! Pure derivation of kind, title, locations, and diffs for raw tool calls (e.g. DeepSeek `dsh`).
//!
//! Some agents emit `tool_call` with `kind: "other"`, a bare tool name in `title` (such as
//! `"bash"`, `"read"`, `"edit"`, `"write"`, `"grep"`, `"glob"`, `"todo_write"`), no `locations`,
//! no diffs, and all parameters inside `rawInput`. This module fills in those missing fields
//! without ever overriding values the agent itself provided. No I/O here.

use crate::types::{
    ChatItem, ContentBlock, PermissionRequest, PermissionToolCall, PlanEntry, Session,
    ToolCallContent, ToolLocation,
};
use serde_json::{Map, Value};

/// Maximum decoded image byte size we accept for inline display (16 MiB).
const MAX_IMAGE_BYTES: usize = 16 * 1024 * 1024;

/// Parsed shell command fields from a tool's `rawInput`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellInput {
    pub command: String,
    pub description: Option<String>,
    pub cwd: Option<String>,
}

/// Borrowed fields of an ACP image content block (`type == "image"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageInfo<'a> {
    pub mime_type: Option<&'a str>,
    pub data: Option<&'a str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KnownTool {
    Shell,
    Read,
    Edit,
    Write,
    StrReplaceEditor,
    Delete,
    Move,
    Grep,
    Glob,
    ListDir,
    WebSearch,
    WebFetch,
    Todo,
    Think,
    SessionSearch,
    TerminalOpen,
    TerminalSend,
    TerminalRead,
    TerminalSignal,
    TerminalClose,
    TerminalList,
    WorkingDirectory,
    Skill,
    JobOutput,
    JobList,
    JobKill,
    Present,
    LoadWorkspaceDeps,
}

fn classify_bare_name(title: &str) -> Option<KnownTool> {
    let trimmed = title.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_whitespace() || matches!(c, '/' | '\\' | ':' | '.')) {
        return None;
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "bash" | "sh" | "zsh" | "shell" | "pwsh" | "powershell" | "exec" | "run_command" | "terminal" => {
            Some(KnownTool::Shell)
        }
        "read" | "read_file" | "readfile" | "view" | "view_file" | "cat" | "read_image" | "readimage" => {
            Some(KnownTool::Read)
        }
        "edit" | "edit_file" | "editfile" | "replace" | "str_replace" | "multi_edit" | "multiedit" => {
            Some(KnownTool::Edit)
        }
        "write" | "write_file" | "writefile" | "create_file" | "createfile" => Some(KnownTool::Write),
        "str_replace_editor" => Some(KnownTool::StrReplaceEditor),
        "delete" | "delete_file" | "remove_file" => Some(KnownTool::Delete),
        "move" | "move_file" | "rename_file" => Some(KnownTool::Move),
        "grep" | "grep_search" | "search_content" | "ripgrep" | "rg" => Some(KnownTool::Grep),
        "glob" | "find_files" | "find_by_name" => Some(KnownTool::Glob),
        "list_dir" | "ls" => Some(KnownTool::ListDir),
        "web_search" | "websearch" | "search_web" => Some(KnownTool::WebSearch),
        "web_fetch" | "webfetch" | "fetch" | "fetch_url" | "http_fetch" => Some(KnownTool::WebFetch),
        "todo_write" | "todowrite" | "todo" | "todos" | "update_plan" | "update_steps" => Some(KnownTool::Todo),
        "think" | "sequential_thinking" => Some(KnownTool::Think),
        "session_search" | "session_event_search" => Some(KnownTool::SessionSearch),
        "terminal_open" => Some(KnownTool::TerminalOpen),
        "terminal_send" => Some(KnownTool::TerminalSend),
        "terminal_read" => Some(KnownTool::TerminalRead),
        "terminal_signal" => Some(KnownTool::TerminalSignal),
        "terminal_close" => Some(KnownTool::TerminalClose),
        "terminal_list" => Some(KnownTool::TerminalList),
        "working_directory" => Some(KnownTool::WorkingDirectory),
        "skill" => Some(KnownTool::Skill),
        "job_output" => Some(KnownTool::JobOutput),
        "job_list" => Some(KnownTool::JobList),
        "job_kill" => Some(KnownTool::JobKill),
        "present" => Some(KnownTool::Present),
        "load_workspace_dependencies" => Some(KnownTool::LoadWorkspaceDeps),
        _ => None,
    }
}

/// Match either a bare known tool name (`"bash"`, `"update_steps"`) or `"Run <known>"` (Antigravity).
fn classify_tool_title(title: &str) -> Option<KnownTool> {
    let trimmed = title.trim();
    if let Some(rest) = trimmed.strip_prefix("Run ") {
        return classify_bare_name(rest);
    }
    classify_bare_name(trimmed)
}

/// Whether a tool call with these raw fields may be enriched now or when `rawInput` arrives later.
pub fn needs_enrichment(tool_kind: &str, title: &str) -> bool {
    (tool_kind.is_empty() || tool_kind == "other") && classify_tool_title(title).is_some()
}

/// Enrich a [`ChatItem::Tool`] in place when the agent omitted kind/title/locations/diffs or only sent `rawOutput`.
pub fn enrich_item(cwd: &str, item: &mut ChatItem) {
    if let ChatItem::Tool {
        title,
        tool_kind,
        status,
        content,
        locations,
        raw_input,
        extra,
        ..
    } = item
    {
        enrich_tool(cwd, title, tool_kind, content, locations, raw_input.as_ref());
        shorten_path_title(cwd, title, locations);
        if status == "completed" || status == "failed" {
            let raw_output = extra.get("rawOutput");
            if let Some(raw_output) = raw_output {
                add_saved_image_location(locations, raw_output);
            }
            if !has_real_tool_content(content) {
                let derived = raw_output.map(derive_raw_output).unwrap_or_default();
                if !derived.is_empty() {
                    *content = derived;
                } else if let Some(code) = terminal_exit_code_from_meta(extra.get("_meta"))
                    && code != 0
                {
                    *content = vec![ToolCallContent::text(t!("Exit code {code}", code))];
                }
            }
        }
    }
}

/// Enrich tool call fields in place without overriding any real value supplied by the agent.
pub fn enrich_tool(
    cwd: &str,
    title: &mut String,
    tool_kind: &mut String,
    content: &mut Vec<ToolCallContent>,
    locations: &mut Vec<ToolLocation>,
    raw_input: Option<&Value>,
) {
    // Never override an explicit kind supplied by the agent.
    if !tool_kind.is_empty() && tool_kind != "other" {
        return;
    }
    let Some(known) = classify_tool_title(title) else {
        return;
    };

    let obj = raw_input.and_then(Value::as_object);
    let derived_kind: Option<&'static str>;
    let mut derived_title: Option<String> = None;
    let mut derived_locations: Vec<ToolLocation> = Vec::new();
    let mut derived_diffs: Vec<ToolCallContent> = Vec::new();

    match known {
        KnownTool::Shell => {
            derived_kind = Some("execute");
            if let Some(shell) = shell_input(raw_input) {
                if !shell.command.is_empty() {
                    derived_title = Some(shell.command);
                } else if let Some(desc) = shell.description {
                    derived_title = Some(desc);
                }
            }
        }
        KnownTool::Read => {
            derived_kind = Some("read");
            if let Some(obj) = obj
                && let Some(path) = non_empty_str(obj, &["file_path", "filePath", "path"])
            {
                let line = int_field(obj, &["offset", "start_line", "startLine", "line"]).filter(|&n| n > 0);
                derived_title = Some(format!("Read {}", display_path(cwd, path)));
                derived_locations.push(ToolLocation {
                    path: resolve_location_path(cwd, path),
                    line,
                });
            }
        }
        KnownTool::Edit => {
            derived_kind = Some("edit");
            if let Some(obj) = obj
                && let Some(path) = non_empty_str(obj, &["file_path", "filePath", "path"])
            {
                let line = int_field(obj, &["line", "start_line", "startLine"]).filter(|&n| n > 0);
                let resolved = resolve_location_path(cwd, path);
                derived_title = Some(format!("Edit {}", display_path(cwd, path)));
                derived_locations.push(ToolLocation {
                    path: resolved.clone(),
                    line,
                });
                let old = exact_str(obj, &["old_string", "oldString", "old_str", "oldStr", "old_text", "oldText"]);
                let new = exact_str(obj, &["new_string", "newString", "new_str", "newStr", "new_text", "newText"]);
                if let (Some(old), Some(new)) = (old, new) {
                    derived_diffs.push(ToolCallContent::diff(resolved, Some(old.to_owned()), new));
                } else if let Some(edits) = obj.get("edits").and_then(Value::as_array) {
                    for edit in edits {
                        let Some(eobj) = edit.as_object() else { continue };
                        let old = exact_str(eobj, &["old_string", "oldString", "old_str", "oldStr", "old_text", "oldText"]);
                        let new = exact_str(eobj, &["new_string", "newString", "new_str", "newStr", "new_text", "newText"]);
                        if let (Some(old), Some(new)) = (old, new) {
                            derived_diffs.push(ToolCallContent::diff(resolved.clone(), Some(old.to_owned()), new));
                        }
                    }
                }
            }
        }
        KnownTool::Write => {
            derived_kind = Some("edit");
            if let Some(obj) = obj
                && let Some(path) = non_empty_str(obj, &["file_path", "filePath", "path"])
            {
                let resolved = resolve_location_path(cwd, path);
                derived_title = Some(format!("Write {}", display_path(cwd, path)));
                derived_locations.push(ToolLocation {
                    path: resolved.clone(),
                    line: None,
                });
                if let Some(text) = exact_str(obj, &["content", "file_text", "fileText", "text"]) {
                    derived_diffs.push(ToolCallContent::diff(resolved, None, text));
                }
            }
        }
        KnownTool::StrReplaceEditor => {
            let cmd = obj.and_then(|o| non_empty_str(o, &["command", "cmd"]));
            let path = obj.and_then(|o| non_empty_str(o, &["path", "file_path", "filePath"]));
            match cmd {
                Some("view") => {
                    derived_kind = Some("read");
                    if let Some(path) = path {
                        let line = obj
                            .and_then(|o| o.get("view_range").or_else(|| o.get("viewRange")))
                            .and_then(Value::as_array)
                            .and_then(|a| a.first())
                            .and_then(value_as_i64)
                            .filter(|&n| n > 0);
                        derived_title = Some(format!("Read {}", display_path(cwd, path)));
                        derived_locations.push(ToolLocation {
                            path: resolve_location_path(cwd, path),
                            line,
                        });
                    }
                }
                Some("create") => {
                    derived_kind = Some("edit");
                    if let Some(path) = path {
                        let resolved = resolve_location_path(cwd, path);
                        derived_title = Some(format!("Write {}", display_path(cwd, path)));
                        derived_locations.push(ToolLocation {
                            path: resolved.clone(),
                            line: None,
                        });
                        if let Some(text) =
                            obj.and_then(|o| exact_str(o, &["file_text", "fileText", "content", "new_str", "newStr"]))
                        {
                            derived_diffs.push(ToolCallContent::diff(resolved, None, text));
                        }
                    }
                }
                Some("insert") => {
                    derived_kind = Some("edit");
                    if let Some(path) = path {
                        let resolved = resolve_location_path(cwd, path);
                        let line = obj
                            .and_then(|o| int_field(o, &["insert_line", "insertLine", "line"]))
                            .filter(|&n| n > 0);
                        derived_title = Some(format!("Edit {}", display_path(cwd, path)));
                        derived_locations.push(ToolLocation {
                            path: resolved.clone(),
                            line,
                        });
                        if let Some(text) = obj.and_then(|o| exact_str(o, &["new_str", "newStr", "new_string", "newString"])) {
                            derived_diffs.push(ToolCallContent::diff(resolved, Some(String::new()), text));
                        }
                    }
                }
                _ => {
                    derived_kind = Some("edit");
                    if let Some(path) = path {
                        let resolved = resolve_location_path(cwd, path);
                        derived_title = Some(format!("Edit {}", display_path(cwd, path)));
                        derived_locations.push(ToolLocation {
                            path: resolved.clone(),
                            line: None,
                        });
                        let old = obj.and_then(|o| exact_str(o, &["old_str", "oldStr", "old_string", "oldString"]));
                        let new = obj.and_then(|o| exact_str(o, &["new_str", "newStr", "new_string", "newString"]));
                        if let (Some(old), Some(new)) = (old, new) {
                            derived_diffs.push(ToolCallContent::diff(resolved, Some(old.to_owned()), new));
                        }
                    }
                }
            }
        }
        KnownTool::Delete => {
            derived_kind = Some("delete");
            if let Some(obj) = obj
                && let Some(path) = non_empty_str(obj, &["file_path", "filePath", "path"])
            {
                derived_title = Some(format!("Delete {}", display_path(cwd, path)));
                derived_locations.push(ToolLocation {
                    path: resolve_location_path(cwd, path),
                    line: None,
                });
            }
        }
        KnownTool::Move => {
            derived_kind = Some("move");
            if let Some(obj) = obj {
                let from = non_empty_str(obj, &["from", "source", "old_path", "oldPath", "path", "file_path", "filePath"]);
                let to = non_empty_str(obj, &["to", "destination", "dest", "new_path", "newPath"]);
                match (from, to) {
                    (Some(from), Some(to)) => {
                        derived_title = Some(format!("Move {} → {}", display_path(cwd, from), display_path(cwd, to)));
                    }
                    (Some(from), None) => {
                        derived_title = Some(format!("Move {}", display_path(cwd, from)));
                    }
                    _ => {}
                }
            }
        }
        KnownTool::Grep => {
            derived_kind = Some("search");
            if let Some(obj) = obj
                && let Some(pattern) = non_empty_str(obj, &["pattern", "query", "regex", "text"])
            {
                let where_in = non_empty_str(obj, &["path", "file_path", "filePath", "dir", "directory"]);
                let include = non_empty_str(obj, &["include", "glob"]);
                derived_title = Some(match (where_in, include) {
                    (Some(p), _) => format!("Grep {pattern} in {}", display_path(cwd, p)),
                    (None, Some(inc)) => format!("Grep {pattern} ({inc})"),
                    (None, None) => format!("Grep {pattern}"),
                });
            }
        }
        KnownTool::Glob => {
            derived_kind = Some("search");
            if let Some(obj) = obj
                && let Some(pattern) = non_empty_str(obj, &["pattern", "glob"])
            {
                let where_in = non_empty_str(obj, &["path", "dir", "directory"]);
                derived_title = Some(match where_in {
                    Some(p) => format!("Glob {pattern} in {}", display_path(cwd, p)),
                    None => format!("Glob {pattern}"),
                });
            }
        }
        KnownTool::ListDir => {
            derived_kind = Some("search");
            if let Some(obj) = obj
                && let Some(path) = non_empty_str(obj, &["path", "dir", "directory"])
            {
                derived_title = Some(format!("List {}", display_path(cwd, path)));
            }
        }
        KnownTool::WebSearch => {
            derived_kind = Some("search");
            if let Some(obj) = obj {
                let joined = obj
                    .get("queries")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .filter(|s| !s.is_empty())
                    .or_else(|| non_empty_str(obj, &["query", "q"]).map(|s| s.trim().to_owned()));
                if let Some(q) = joined {
                    derived_title = Some(format!("Search {q}"));
                }
            }
        }
        KnownTool::WebFetch => {
            derived_kind = Some("fetch");
            if let Some(obj) = obj
                && let Some(url) = non_empty_str(obj, &["url", "uri"])
            {
                derived_title = Some(format!("Fetch {}", url.trim()));
            }
        }
        KnownTool::Todo => {
            derived_kind = Some("think");
            if let Some(entries) = todo_entries(raw_input) {
                let done = entries.iter().filter(|e| e.status == "completed").count();
                derived_title = Some(format!("Update todos ({done}/{})", entries.len()));
            } else {
                derived_title = Some("Update todos".to_owned());
            }
        }
        KnownTool::Think => {
            derived_kind = Some("think");
        }
        KnownTool::SessionSearch => {
            derived_kind = Some("search");
            if let Some(obj) = obj
                && let Some(query) = non_empty_str(obj, &["query", "pattern"])
            {
                derived_title = Some(format!("Search sessions: {}", query.trim()));
            }
        }
        KnownTool::TerminalOpen => {
            derived_kind = Some("execute");
            if let Some(obj) = obj
                && let Some(name) = non_empty_str(obj, &["name", "type"])
            {
                derived_title = Some(format!("Open terminal {}", name.trim()));
            }
        }
        KnownTool::TerminalSend => {
            derived_kind = Some("execute");
            if let Some(obj) = obj {
                if let Some(text) = non_empty_str(obj, &["text", "command"]) {
                    derived_title = Some(text.trim().to_owned());
                } else if let Some(sid) = non_empty_str(obj, &["sessionId", "session_id"]) {
                    derived_title = Some(format!("Send to terminal {}", sid.trim()));
                }
            }
        }
        KnownTool::TerminalRead => {
            derived_kind = Some("read");
            if let Some(obj) = obj
                && let Some(sid) = non_empty_str(obj, &["sessionId", "session_id"])
            {
                derived_title = Some(format!("Read terminal {}", sid.trim()));
            }
        }
        KnownTool::TerminalSignal => {
            derived_kind = Some("execute");
            if let Some(obj) = obj {
                let sig = non_empty_str(obj, &["signal"]);
                let sid = non_empty_str(obj, &["sessionId", "session_id"]);
                match (sig, sid) {
                    (Some(sig), Some(sid)) => derived_title = Some(format!("Signal {sig} {sid}")),
                    (None, Some(sid)) => derived_title = Some(format!("Signal terminal {sid}")),
                    _ => {}
                }
            }
        }
        KnownTool::TerminalClose => {
            derived_kind = Some("delete");
            if let Some(obj) = obj
                && let Some(sid) = non_empty_str(obj, &["sessionId", "session_id"])
            {
                derived_title = Some(format!("Close terminal {}", sid.trim()));
            }
        }
        KnownTool::TerminalList => {
            derived_kind = Some("read");
            derived_title = Some("List terminals".to_owned());
        }
        KnownTool::WorkingDirectory => {
            if let Some(obj) = obj
                && let Some(cd) = non_empty_str(obj, &["cd", "path"])
            {
                derived_kind = Some("execute");
                derived_title = Some(format!("cd {}", cd.trim()));
            } else {
                derived_kind = Some("read");
                derived_title = Some("Working directory".to_owned());
            }
        }
        KnownTool::Skill => {
            derived_kind = Some("read");
            if let Some(obj) = obj
                && let Some(name) = non_empty_str(obj, &["name"])
            {
                derived_title = Some(format!("Load skill {}", name.trim()));
            }
        }
        KnownTool::JobOutput => {
            derived_kind = Some("read");
            if let Some(obj) = obj
                && let Some(id) = non_empty_str(obj, &["job_id", "jobId"])
            {
                derived_title = Some(format!("Job output {}", id.trim()));
            }
        }
        KnownTool::JobList => {
            derived_kind = Some("read");
            derived_title = Some("List jobs".to_owned());
        }
        KnownTool::JobKill => {
            derived_kind = Some("delete");
            if let Some(obj) = obj
                && let Some(id) = non_empty_str(obj, &["job_id", "jobId"])
            {
                derived_title = Some(format!("Kill job {}", id.trim()));
            }
        }
        KnownTool::Present => {
            derived_kind = Some("read");
            if let Some(obj) = obj
                && let Some(files) = obj.get("files").and_then(Value::as_array)
            {
                for f in files {
                    if let Some(path) = f.as_object().and_then(|o| non_empty_str(o, &["path", "file_path", "filePath"])) {
                        derived_locations.push(ToolLocation {
                            path: resolve_location_path(cwd, path),
                            line: None,
                        });
                    }
                }
                if let Some(first) = derived_locations.first() {
                    let first_display = display_path(cwd, &first.path);
                    derived_title = Some(if derived_locations.len() == 1 {
                        format!("Present {first_display}")
                    } else {
                        format!("Present {first_display} (+{})", derived_locations.len() - 1)
                    });
                }
            }
        }
        KnownTool::LoadWorkspaceDeps => {
            derived_kind = Some("read");
            derived_title = Some("Load workspace dependencies".to_owned());
        }
    }

    if let Some(kind) = derived_kind {
        *tool_kind = kind.to_owned();
    }
    if let Some(new_title) = derived_title {
        *title = new_title;
    }
    if locations.is_empty() && !derived_locations.is_empty() {
        *locations = derived_locations;
    }
    if !derived_diffs.is_empty() && !content.iter().any(|part| matches!(part, ToolCallContent::Diff { .. })) {
        derived_diffs.append(content);
        *content = derived_diffs;
    }
}

/// Fill missing fields of a [`PermissionRequest`]'s tool call from the matching session item,
/// and apply [`enrich_tool`] if the request itself carried raw tool fields.
pub fn resolve_permission_tool(req: &PermissionRequest, session: Option<&Session>) -> PermissionToolCall {
    let mut tc = req.tool_call.clone().unwrap_or_default();
    let cwd = session.map_or("", |s| s.cwd.as_str());

    if let (Some(id), Some(s)) = (tc.tool_call_id.as_deref(), session)
        && let Some(ChatItem::Tool {
            title,
            tool_kind,
            status,
            content,
            locations,
            raw_input,
            ..
        }) = s
            .items
            .iter()
            .rev()
            .find(|item| matches!(item, ChatItem::Tool { tool_call_id, .. } if tool_call_id == id))
    {
        if tc.title.as_deref().is_none_or(|t| t.trim().is_empty()) && !title.trim().is_empty() {
            tc.title = Some(title.clone());
        }
        if tc.kind.as_deref().is_none_or(|k| k.is_empty() || k == "other") && !tool_kind.is_empty() {
            tc.kind = Some(tool_kind.clone());
        }
        if tc.status.is_none() && !status.is_empty() {
            tc.status = Some(status.clone());
        }
        if tc.raw_input.is_none() && raw_input.is_some() {
            tc.raw_input = raw_input.clone();
        }
        if tc.locations.as_ref().is_none_or(Vec::is_empty) && !locations.is_empty() {
            tc.locations = Some(locations.clone());
        }
        if tc.content.as_ref().is_none_or(Vec::is_empty) && !content.is_empty() {
            tc.content = Some(content.clone());
        }
    }

    if let Some(mut title) = tc.title.clone() {
        let mut kind = tc.kind.clone().unwrap_or_default();
        let mut content = tc.content.clone().unwrap_or_default();
        let mut locations = tc.locations.clone().unwrap_or_default();
        enrich_tool(cwd, &mut title, &mut kind, &mut content, &mut locations, tc.raw_input.as_ref());
        tc.title = Some(title);
        if !kind.is_empty() {
            tc.kind = Some(kind);
        }
        if !content.is_empty() {
            tc.content = Some(content);
        }
        if !locations.is_empty() {
            tc.locations = Some(locations);
        }
    }

    tc
}

/// Extract shell command, description, and optional working directory from `rawInput`.
pub fn shell_input(raw_input: Option<&Value>) -> Option<ShellInput> {
    let obj = raw_input.and_then(Value::as_object)?;
    let command = non_empty_str(obj, &["command", "cmd", "script", "CommandLine"])
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();
    let description = non_empty_str(obj, &["description", "desc", "toolSummary"]).map(|s| s.trim().to_owned());
    let cwd = non_empty_str(obj, &["workdir", "cwd", "working_directory", "workingDirectory", "Cwd"])
        .map(|s| s.trim().to_owned());
    if command.is_empty() && description.is_none() {
        return None;
    }
    Some(ShellInput {
        command,
        description,
        cwd,
    })
}

/// Extract plan/todo entries from a todo tool's `rawInput` (`{ "todos" | "plan" | "steps": [...] }` or `[...]`).
pub fn todo_entries(raw_input: Option<&Value>) -> Option<Vec<PlanEntry>> {
    let value = raw_input?;
    let arr = match value {
        Value::Object(obj) => obj
            .get("todos")
            .or_else(|| obj.get("plan"))
            .or_else(|| obj.get("steps"))
            .and_then(Value::as_array)?,
        Value::Array(arr) => arr,
        _ => return None,
    };
    if arr.is_empty() {
        return None;
    }
    let mut entries = Vec::with_capacity(arr.len());
    for item in arr {
        let obj = item.as_object()?;
        let content = non_empty_str(obj, &["content", "text", "title", "task"])?.trim().to_owned();
        let raw_status = obj
            .get("status")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("pending");
        let status = normalize_todo_status(raw_status)?.to_owned();
        let priority = non_empty_str(obj, &["priority"]).map(|s| s.trim().to_owned());
        entries.push(PlanEntry {
            content,
            priority,
            status,
            extra: Map::new(),
        });
    }
    Some(entries)
}

fn normalize_todo_status(status: &str) -> Option<&'static str> {
    match status.to_ascii_lowercase().as_str() {
        "" | "pending" | "todo" | "not_started" | "open" => Some("pending"),
        "in_progress" | "in-progress" | "inprogress" | "active" | "running" | "working" => Some("in_progress"),
        "completed" | "complete" | "done" | "finished" => Some("completed"),
        "cancelled" | "canceled" | "skipped" => Some("cancelled"),
        "failed" => Some("failed"),
        _ => None,
    }
}

/// Inspect a [`ContentBlock`] for an ACP image payload (`type == "image"`).
pub fn content_block_image(block: &ContentBlock) -> Option<ImageInfo<'_>> {
    if block.block_type != "image" {
        return None;
    }
    let mime_type = block
        .extra
        .get("mimeType")
        .or_else(|| block.extra.get("mime_type"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let data = block
        .extra
        .get("data")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    Some(ImageInfo { mime_type, data })
}

/// Inspect a [`ToolCallContent`] for an ACP image payload.
pub fn tool_content_image(part: &ToolCallContent) -> Option<ImageInfo<'_>> {
    match part {
        ToolCallContent::Content { content: Some(block), .. } => content_block_image(block),
        ToolCallContent::Unknown(val) => value_image(val),
        _ => None,
    }
}

/// Inspect a raw JSON ACP content block for an image payload (`type == "image"`).
pub fn value_image(val: &Value) -> Option<ImageInfo<'_>> {
    let obj = val.as_object()?;
    if obj.get("type").and_then(Value::as_str) != Some("image") {
        return None;
    }
    let mime_type = obj
        .get("mimeType")
        .or_else(|| obj.get("mime_type"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let data = obj
        .get("data")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    Some(ImageInfo { mime_type, data })
}

/// Short human-readable description for an ACP image block (e.g. `"Image (PNG, 24 KB)"`), never base64.
pub fn image_label(mime_type: Option<&str>, data: Option<&str>) -> String {
    let format = mime_type.and_then(short_image_format);
    let size = data.and_then(base64_decoded_len).map(format_byte_size);
    match (format, size) {
        (Some(fmt), Some(sz)) => t!("Image ({info})", info = format!("{fmt}, {sz}")),
        (Some(fmt), None) => t!("Image ({info})", info = fmt),
        (None, Some(sz)) => t!("Image ({info})", info = sz),
        (None, None) => t!("Image").to_owned(),
    }
}

fn short_image_format(mime: &str) -> Option<String> {
    let base = mime.split(';').next()?.trim().to_ascii_lowercase();
    let sub = base.strip_prefix("image/").unwrap_or(&base);
    if sub.is_empty() {
        return None;
    }
    let label = match sub {
        "png" => "PNG".to_owned(),
        "jpeg" | "jpg" => "JPEG".to_owned(),
        "webp" => "WebP".to_owned(),
        "gif" => "GIF".to_owned(),
        "svg+xml" | "svg" => "SVG".to_owned(),
        "bmp" => "BMP".to_owned(),
        "avif" => "AVIF".to_owned(),
        other => other.to_ascii_uppercase(),
    };
    Some(label)
}

fn format_byte_size(bytes: usize) -> String {
    const KB: usize = 1024;
    const MB: usize = 1024 * 1024;
    if bytes < KB {
        format!("{bytes} B")
    } else if bytes < MB {
        let kb = (bytes + KB / 2) / KB;
        format!("{} KB", kb.max(1))
    } else {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    }
}

/// Compute decoded byte length of a base64 string without allocating, or `None` if invalid/empty.
pub fn base64_decoded_len(input: &str) -> Option<usize> {
    let mut non_ws = 0usize;
    let mut pad = 0usize;
    let mut saw_pad = false;
    for &b in input.as_bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'=' {
            saw_pad = true;
            pad += 1;
            if pad > 2 {
                return None;
            }
            non_ws += 1;
            continue;
        }
        if saw_pad || decode_b64_digit(b).is_none() {
            return None;
        }
        non_ws += 1;
    }
    if non_ws == 0 || !non_ws.is_multiple_of(4) {
        return None;
    }
    Some((non_ws / 4) * 3 - pad)
}

/// Decode standard RFC 4648 base64 (ignoring ASCII whitespace), capped at [`MAX_IMAGE_BYTES`].
pub fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let expected = base64_decoded_len(input)?;
    if expected == 0 || expected > MAX_IMAGE_BYTES {
        return None;
    }
    let mut out = Vec::with_capacity(expected);
    let mut buf = [0u8; 4];
    let mut count = 0usize;
    for &b in input.as_bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        buf[count] = b;
        count += 1;
        if count == 4 {
            let v0 = decode_b64_digit(buf[0])?;
            let v1 = decode_b64_digit(buf[1])?;
            out.push((v0 << 2) | (v1 >> 4));
            if buf[2] != b'=' {
                let v2 = decode_b64_digit(buf[2])?;
                out.push((v1 << 4) | (v2 >> 2));
                if buf[3] != b'=' {
                    let v3 = decode_b64_digit(buf[3])?;
                    out.push((v2 << 6) | v3);
                }
            } else if buf[3] != b'=' {
                return None;
            }
            count = 0;
        }
    }
    (count == 0).then_some(out)
}

fn decode_b64_digit(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

fn non_empty_str<'a>(obj: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .find_map(|k| obj.get(*k).and_then(Value::as_str))
        .filter(|s| !s.trim().is_empty())
}

fn exact_str<'a>(obj: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|k| obj.get(*k).and_then(Value::as_str))
}

fn int_field(obj: &Map<String, Value>, keys: &[&str]) -> Option<i64> {
    keys.iter().find_map(|k| obj.get(*k).and_then(value_as_i64))
}

fn value_as_i64(v: &Value) -> Option<i64> {
    if let Some(i) = v.as_i64() {
        return Some(i);
    }
    if let Some(u) = v.as_u64() {
        return i64::try_from(u).ok();
    }
    v.as_f64()
        .filter(|f| f.is_finite() && f.fract() == 0.0 && *f >= i64::MIN as f64 && *f <= i64::MAX as f64)
        .map(|f| f as i64)
}

fn normalize_slashes(path: &str) -> String {
    let mut s = path.replace('\\', "/");
    while s.contains("//") {
        s = s.replace("//", "/");
    }
    if s.as_bytes().get(1) == Some(&b':') {
        s[..1].make_ascii_lowercase();
    }
    s
}

fn is_absolute_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.first() == Some(&b'/')
        || bytes.first() == Some(&b'\\')
        || (bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && matches!(bytes[2], b'/' | b'\\'))
}

/// Maximum bytes kept in a streamed tool output buffer before the middle is omitted.
pub const MAX_TOOL_OUTPUT_BYTES: usize = 256 * 1024;
const OUTPUT_HEAD_BYTES: usize = 128 * 1024;
const OUTPUT_TAIL_BYTES: usize = 128 * 1024;
const OUTPUT_TAIL_SLACK: usize = 32 * 1024;
const MAX_OSC_LEN: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum AnsiState {
    #[default]
    Normal,
    Esc,
    Csi,
    Osc(usize),
    OscEsc,
    StringTerm(usize),
    StringTermEsc,
    Charset,
}

/// Incremental collector for `_meta.terminal_output_delta`, `_meta.terminal_output`, and
/// `_meta.mcp_output_delta` chunks: strips ANSI escapes across chunk boundaries, lets `\r`
/// overwrite progress lines (while keeping `\r\n` as `\n`), and caps total size around 256 KB.
#[derive(Debug, Clone, Default)]
pub struct ToolOutputStream {
    ansi: AnsiState,
    pending_cr: bool,
    truncated: bool,
    head: String,
    tail: String,
    has_exit_line: bool,
    pub has_text_block: bool,
    pub from_terminal: bool,
    pub from_mcp_progress: bool,
}

impl ToolOutputStream {
    /// Push a raw output chunk into `dst` (cheap in-place append while under the 256 KB cap).
    pub fn push_chunk(&mut self, dst: &mut String, chunk: &str) {
        if chunk.is_empty() {
            return;
        }
        if self.truncated {
            Self::filter_into(&mut self.ansi, &mut self.pending_cr, &mut self.tail, chunk);
            self.compact_tail();
            self.sync_truncated(dst);
        } else {
            Self::filter_into(&mut self.ansi, &mut self.pending_cr, dst, chunk);
            if dst.len() > MAX_TOOL_OUTPUT_BYTES {
                self.enter_truncated(dst);
            }
        }
    }

    /// Push a progress line (e.g. `mcp_output_delta`), separating from prior text with `\n`.
    pub fn push_progress_line(&mut self, dst: &mut String, line: &str) {
        if line.is_empty() {
            return;
        }
        let current = if self.truncated { &self.tail } else { &*dst };
        if !current.is_empty() && !current.ends_with('\n') && !self.pending_cr {
            self.push_chunk(dst, "\n");
        }
        self.push_chunk(dst, line);
    }

    /// Append `"Exit code N"` once for a non-zero exit code. Returns `true` if `dst` changed.
    pub fn push_exit_code(&mut self, dst: &mut String, code: i64) -> bool {
        if code == 0 || self.has_exit_line {
            return false;
        }
        self.has_exit_line = true;
        self.pending_cr = false;
        let line = t!("Exit code {code}", code);
        if self.truncated {
            if !self.tail.is_empty() && !self.tail.ends_with('\n') {
                self.tail.push('\n');
            }
            self.tail.push_str(&line);
            self.compact_tail();
            self.sync_truncated(dst);
        } else {
            if !dst.is_empty() && !dst.ends_with('\n') {
                dst.push('\n');
            }
            dst.push_str(&line);
        }
        true
    }

    fn filter_into(ansi: &mut AnsiState, pending_cr: &mut bool, buf: &mut String, chunk: &str) {
        for ch in chunk.chars() {
            match *ansi {
                AnsiState::Normal => {
                    if ch == '\x1b' {
                        *ansi = AnsiState::Esc;
                    } else if ch == '\r' {
                        *pending_cr = true;
                    } else if ch == '\n' {
                        *pending_cr = false;
                        buf.push('\n');
                    } else {
                        if *pending_cr {
                            *pending_cr = false;
                            let line_start = buf.rfind('\n').map_or(0, |pos| pos + 1);
                            buf.truncate(line_start);
                        }
                        buf.push(ch);
                    }
                }
                AnsiState::Esc => {
                    *ansi = match ch {
                        '[' => AnsiState::Csi,
                        ']' => AnsiState::Osc(0),
                        'P' | 'X' | '^' | '_' => AnsiState::StringTerm(0),
                        '(' | ')' | '*' | '+' | '-' | '.' | '/' | '#' => AnsiState::Charset,
                        _ => AnsiState::Normal,
                    };
                }
                AnsiState::Csi => {
                    if !matches!(ch, '\x20'..='\x3f') {
                        *ansi = AnsiState::Normal;
                    }
                }
                AnsiState::Osc(len) => {
                    if ch == '\x07' {
                        *ansi = AnsiState::Normal;
                    } else if ch == '\x1b' {
                        *ansi = AnsiState::OscEsc;
                    } else if len + 1 >= MAX_OSC_LEN {
                        *ansi = AnsiState::Normal;
                    } else {
                        *ansi = AnsiState::Osc(len + 1);
                    }
                }
                AnsiState::OscEsc => {
                    if ch == '\\' {
                        *ansi = AnsiState::Normal;
                    } else {
                        *ansi = match ch {
                            '[' => AnsiState::Csi,
                            ']' => AnsiState::Osc(0),
                            _ => AnsiState::Normal,
                        };
                    }
                }
                AnsiState::StringTerm(len) => {
                    if ch == '\x1b' {
                        *ansi = AnsiState::StringTermEsc;
                    } else if len + 1 >= MAX_OSC_LEN {
                        *ansi = AnsiState::Normal;
                    } else {
                        *ansi = AnsiState::StringTerm(len + 1);
                    }
                }
                AnsiState::StringTermEsc => {
                    *ansi = if ch == '\\' { AnsiState::Normal } else { AnsiState::StringTerm(0) };
                }
                AnsiState::Charset => {
                    *ansi = AnsiState::Normal;
                }
            }
        }
    }

    fn enter_truncated(&mut self, dst: &mut String) {
        let head_end = floor_char_boundary(dst, OUTPUT_HEAD_BYTES);
        let tail_start = ceil_char_boundary(dst, dst.len().saturating_sub(OUTPUT_TAIL_BYTES));
        self.head = dst[..head_end].to_owned();
        self.tail = dst[tail_start..].to_owned();
        self.truncated = true;
        self.sync_truncated(dst);
    }

    fn compact_tail(&mut self) {
        if self.tail.len() > OUTPUT_TAIL_BYTES + OUTPUT_TAIL_SLACK {
            let cut = ceil_char_boundary(&self.tail, self.tail.len() - OUTPUT_TAIL_BYTES);
            self.tail.drain(..cut);
        }
    }

    fn sync_truncated(&self, dst: &mut String) {
        let omitted = t!("… middle of output omitted …");
        let tail_start = ceil_char_boundary(&self.tail, self.tail.len().saturating_sub(OUTPUT_TAIL_BYTES));
        let tail = &self.tail[tail_start..];
        dst.clear();
        dst.reserve(self.head.len() + omitted.len() + tail.len() + 2);
        dst.push_str(&self.head);
        if !dst.ends_with('\n') {
            dst.push('\n');
        }
        dst.push_str(omitted);
        if !tail.starts_with('\n') {
            dst.push('\n');
        }
        dst.push_str(tail);
    }
}

fn floor_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn ceil_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

/// Whether `content` holds any real output beyond terminal placeholders.
pub fn has_real_tool_content(content: &[ToolCallContent]) -> bool {
    content.iter().any(|part| !matches!(part, ToolCallContent::Terminal { .. }))
}

/// Extract an integer exit code from `_meta.terminal_exit`.
pub fn terminal_exit_code_from_meta(meta: Option<&Value>) -> Option<i64> {
    let exit = meta?.as_object()?.get("terminal_exit")?.as_object()?;
    int_field(exit, &["exit_code", "exitCode"])
}

/// Extract an integer exit code from `rawOutput` when it carries one.
pub fn exit_code_from_raw_output(raw_output: Option<&Value>) -> Option<i64> {
    let obj = raw_output?.as_object()?;
    int_field(obj, &["exit_code", "exitCode"])
}

/// Add a saved image path from image-generation `rawOutput` to `locations` when missing.
pub fn add_saved_image_location(locations: &mut Vec<ToolLocation>, raw_output: &Value) {
    let Some(path) = raw_output
        .as_object()
        .and_then(|obj| non_empty_str(obj, &["savedPath", "saved_path"]))
    else {
        return;
    };
    let target = canonical_compare_path(path);
    if !locations.iter().any(|loc| canonical_compare_path(&loc.path) == target) {
        locations.push(ToolLocation {
            path: path.trim().to_owned(),
            line: None,
        });
    }
}

/// Derive readable tool call content from `rawOutput` for finished tool calls that carry no `content`.
pub fn derive_raw_output(raw_output: &Value) -> Vec<ToolCallContent> {
    match raw_output {
        Value::Null => Vec::new(),
        Value::String(s) => {
            if s.is_empty() {
                Vec::new()
            } else {
                vec![ToolCallContent::text(s.clone())]
            }
        }
        Value::Object(obj) => derive_raw_output_object(obj, raw_output),
        other => pretty_json_content(other).into_iter().collect(),
    }
}

fn derive_raw_output_object(obj: &Map<String, Value>, raw: &Value) -> Vec<ToolCallContent> {
    // Empty object or `{ exit_code: 0 | null }` -> nothing; non-zero exit code -> short exit line.
    if obj.is_empty() || obj.keys().all(|k| k == "exit_code" || k == "exitCode") {
        return match int_field(obj, &["exit_code", "exitCode"]) {
            Some(code) if code != 0 => vec![ToolCallContent::text(t!("Exit code {code}", code))],
            _ => Vec::new(),
        };
    }

    // Image generation savedPath (when Codex filtered out resource_link or sent only savedPath).
    if let Some(saved_path) = non_empty_str(obj, &["savedPath", "saved_path"])
        && !obj.contains_key("result")
        && !obj.contains_key("error")
    {
        let mut out = Vec::new();
        if let Some(prompt) = non_empty_str(obj, &["revisedPrompt", "revised_prompt"]) {
            out.push(ToolCallContent::text(t!("Revised prompt: {prompt}", prompt = prompt.trim())));
        }
        out.push(resource_link_content(saved_path.trim()));
        return out;
    }

    // MCP `{ result, error }` wrapper (e.g. Codex) or direct `{ content: [...], structuredContent }`.
    if obj.contains_key("result") || obj.contains_key("error") {
        let mut out = Vec::new();
        if let Some(err) = obj.get("error")
            && !err.is_null()
            && let Some(msg) = error_message(err)
        {
            out.push(ToolCallContent::text(msg));
        }
        if let Some(res) = obj.get("result")
            && !res.is_null()
        {
            out.extend(derive_mcp_result(res));
        }
        return out;
    }
    if looks_like_mcp_result(obj) {
        return derive_mcp_result(raw);
    }

    pretty_json_content(raw).into_iter().collect()
}

fn looks_like_mcp_result(obj: &Map<String, Value>) -> bool {
    if obj.contains_key("structuredContent") || obj.contains_key("structured_content") {
        return true;
    }
    obj.get("content")
        .and_then(Value::as_array)
        .is_some_and(|arr| {
            !arr.is_empty()
                && arr.iter().all(|item| {
                    item.as_object()
                        .and_then(|o| o.get("type"))
                        .and_then(Value::as_str)
                        .is_some_and(|t| matches!(t, "text" | "image" | "resource_link" | "resource" | "audio"))
                })
        })
}

fn derive_mcp_result(res: &Value) -> Vec<ToolCallContent> {
    match res {
        Value::Null => Vec::new(),
        Value::String(s) => (!s.is_empty()).then(|| ToolCallContent::text(s.clone())).into_iter().collect(),
        Value::Object(obj) => {
            let has_content_arr = obj.get("content").and_then(Value::as_array).is_some();
            let structured = obj.get("structuredContent").or_else(|| obj.get("structured_content")).filter(|v| !v.is_null());
            if !has_content_arr && structured.is_none() {
                if obj.is_empty() {
                    return Vec::new();
                }
                return pretty_json_content(res).into_iter().collect();
            }
            let mut out = Vec::new();
            let mut has_text = false;
            if let Some(blocks) = obj.get("content").and_then(Value::as_array) {
                for block in blocks {
                    if let Some((part, is_text)) = mcp_block_to_content(block) {
                        has_text |= is_text;
                        out.push(part);
                    }
                }
            }
            if !has_text
                && let Some(sc) = structured
                && let Some(pretty) = pretty_json_content(sc)
            {
                out.push(pretty);
            }
            out
        }
        other => pretty_json_content(other).into_iter().collect(),
    }
}

fn mcp_block_to_content(block: &Value) -> Option<(ToolCallContent, bool)> {
    let obj = block.as_object()?;
    match obj.get("type").and_then(Value::as_str) {
        Some("text") => {
            let text = obj.get("text").and_then(Value::as_str)?;
            if text.is_empty() {
                None
            } else {
                Some((ToolCallContent::text(text.to_owned()), true))
            }
        }
        Some("image") => {
            let mut extra = Map::new();
            if let Some(mime) = non_empty_str(obj, &["mimeType", "mime_type"]) {
                extra.insert("mimeType".to_owned(), Value::String(mime.to_owned()));
            }
            if let Some(data) = non_empty_str(obj, &["data"]) {
                extra.insert("data".to_owned(), Value::String(data.to_owned()));
            }
            if let Some(uri) = non_empty_str(obj, &["uri"]) {
                extra.insert("uri".to_owned(), Value::String(uri.to_owned()));
            }
            Some((
                ToolCallContent::Content {
                    content: Some(ContentBlock {
                        block_type: "image".to_owned(),
                        text: None,
                        extra,
                    }),
                    extra: Map::new(),
                },
                false,
            ))
        }
        Some("resource_link") => {
            let mut extra = obj.clone();
            extra.remove("type");
            Some((
                ToolCallContent::Content {
                    content: Some(ContentBlock {
                        block_type: "resource_link".to_owned(),
                        text: None,
                        extra,
                    }),
                    extra: Map::new(),
                },
                false,
            ))
        }
        Some("resource") => {
            let res = obj.get("resource").and_then(Value::as_object)?;
            if let Some(text) = res.get("text").and_then(Value::as_str)
                && !text.is_empty()
            {
                return Some((ToolCallContent::text(text.to_owned()), true));
            }
            let uri = non_empty_str(res, &["uri"])?;
            let mut extra = Map::new();
            extra.insert("uri".to_owned(), Value::String(uri.to_owned()));
            if let Some(name) = non_empty_str(res, &["name"]) {
                extra.insert("name".to_owned(), Value::String(name.to_owned()));
            }
            Some((
                ToolCallContent::Content {
                    content: Some(ContentBlock {
                        block_type: "resource_link".to_owned(),
                        text: None,
                        extra,
                    }),
                    extra: Map::new(),
                },
                false,
            ))
        }
        _ => pretty_json_content(block).map(|c| (c, false)),
    }
}

fn resource_link_content(path: &str) -> ToolCallContent {
    let name = path
        .split(['/', '\\'])
        .rfind(|part| !part.is_empty())
        .unwrap_or(path);
    let mut extra = Map::new();
    extra.insert("name".to_owned(), Value::String(name.to_owned()));
    extra.insert("uri".to_owned(), Value::String(path.to_owned()));
    ToolCallContent::Content {
        content: Some(ContentBlock {
            block_type: "resource_link".to_owned(),
            text: None,
            extra,
        }),
        extra: Map::new(),
    }
}

fn error_message(err: &Value) -> Option<String> {
    match err {
        Value::Null => None,
        Value::String(s) => (!s.trim().is_empty()).then(|| s.clone()),
        Value::Object(obj) => non_empty_str(obj, &["message", "error"])
            .map(str::to_owned)
            .or_else(|| (!obj.is_empty()).then(|| serde_json::to_string_pretty(err).unwrap_or_default())),
        other => Some(other.to_string()),
    }
}

fn pretty_json_content(val: &Value) -> Option<ToolCallContent> {
    serde_json::to_string_pretty(val)
        .ok()
        .filter(|s| !s.is_empty())
        .map(ToolCallContent::text)
}

/// Normalize paths for equality checks, treating macOS `/private/{var,tmp,etc}` as `/{var,tmp,etc}`.
fn canonical_compare_path(path: &str) -> String {
    let norm = normalize_slashes(path.trim());
    let norm = norm.trim_end_matches('/');
    if let Some(rest) = norm.strip_prefix("/private")
        && (rest == "/var"
            || rest.starts_with("/var/")
            || rest == "/tmp"
            || rest.starts_with("/tmp/")
            || rest == "/etc"
            || rest.starts_with("/etc/"))
    {
        return rest.to_owned();
    }
    norm.to_owned()
}

/// Lexically resolve a relative `../` path against `cwd` (clamping `..` at root `/`).
fn resolve_relative_lexically(cwd: &str, rel: &str) -> String {
    let norm_cwd = normalize_slashes(cwd.trim());
    let (drive, cwd_rest) = if norm_cwd.as_bytes().get(1) == Some(&b':') {
        (&norm_cwd[..2], norm_cwd[2..].trim_start_matches('/'))
    } else {
        ("", norm_cwd.trim_start_matches('/'))
    };
    let mut parts: Vec<&str> = cwd_rest
        .split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .collect();
    let norm_rel = normalize_slashes(rel.trim());
    for seg in norm_rel.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    format!("{drive}/{}", parts.join("/"))
}

/// Shorten overly verbose file-tool titles against `cwd` when a location names the same file:
/// - OpenCode: whole path from the root without its leading slash (e.g. `"work/app/src/a.rs"`)
/// - Antigravity: `"<word> ../../…path"` (e.g. `"File ../../../../../var/x/hello.txt"`)
pub fn shorten_path_title(cwd: &str, title: &mut String, locations: &[ToolLocation]) {
    let whole = |path: &str| path.strip_prefix('/').is_some_and(|rest| !rest.is_empty() && rest == title.as_str());
    if let Some(location) = locations.iter().find(|location| whole(&location.path)) {
        *title = display_path(cwd, &location.path);
        return;
    }

    let Some((word, rest)) = title.split_once(' ') else {
        return;
    };
    if word.is_empty() || word.chars().any(char::is_whitespace) {
        return;
    }
    let deep_up = rest.starts_with("../../") || rest.starts_with("..\\..\\");
    let single_up = rest.starts_with("../") || rest.starts_with("..\\");
    if !deep_up && !single_up {
        return;
    }
    let resolved = canonical_compare_path(&resolve_relative_lexically(cwd, rest));
    if let Some(location) = locations
        .iter()
        .find(|loc| canonical_compare_path(&loc.path) == resolved)
    {
        let shown = display_path(cwd, &location.path);
        if deep_up || !is_absolute_path(&shown) {
            *title = format!("{word} {shown}");
        }
    }
}

/// Format `path` relative to `cwd` when inside it, otherwise return it trimmed cleanly.
fn display_path(cwd: &str, path: &str) -> String {
    let path = path.trim();
    if !cwd.is_empty() && is_absolute_path(path) {
        let root = canonical_compare_path(cwd);
        let norm = canonical_compare_path(path);
        if let Some(rest) = norm.strip_prefix(&root).and_then(|r| r.strip_prefix('/')) {
            let parts: Vec<&str> = rest.split('/').filter(|p| !p.is_empty() && *p != ".").collect();
            if !parts.is_empty() && !parts.contains(&"..") {
                return parts.join("/");
            }
        }
    }
    let clean = path.strip_prefix("./").or_else(|| path.strip_prefix(".\\")).unwrap_or(path);
    clean.to_owned()
}

/// Resolve a relative path against `cwd` for `locations` and `Diff.path`, keeping absolute paths intact.
fn resolve_location_path(cwd: &str, path: &str) -> String {
    let path = path.trim();
    if is_absolute_path(path) || cwd.is_empty() {
        return path.to_owned();
    }
    let clean = path.replace('\\', "/");
    let parts: Vec<&str> = clean.split('/').filter(|p| !p.is_empty() && *p != ".").collect();
    if parts.is_empty() || parts.contains(&"..") {
        return path.to_owned();
    }
    let root = cwd.trim_end_matches(['/', '\\']);
    format!("{root}/{}", parts.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn run(cwd: &str, title: &str, kind: &str, raw_input: Value) -> (String, String, Vec<ToolLocation>, Vec<ToolCallContent>) {
        let mut t = title.to_owned();
        let mut k = kind.to_owned();
        let mut content = Vec::new();
        let mut locations = Vec::new();
        let input = (!raw_input.is_null()).then_some(raw_input);
        enrich_tool(cwd, &mut t, &mut k, &mut content, &mut locations, input.as_ref());
        (t, k, locations, content)
    }

    #[test]
    fn a_title_that_is_the_whole_path_is_shortened() {
        let at = [ToolLocation { path: "/work/app/src/a.rs".into(), line: None }];
        for (title, shown) in [
            ("work/app/src/a.rs", "src/a.rs"),
            ("src/a.rs", "src/a.rs"),
            ("work/other.rs", "work/other.rs"),
            ("", ""),
        ] {
            let mut title = title.to_owned();
            shorten_path_title("/work/app", &mut title, &at);
            assert_eq!(title, shown);
        }
    }

    #[test]
    fn enriches_shell_tools_with_command_and_description() {
        let (title, kind, locs, content) = run(
            "/work",
            "bash",
            "other",
            json!({ "command": "cargo test -p baton-model", "description": "Run model tests" }),
        );
        assert_eq!(kind, "execute");
        assert_eq!(title, "cargo test -p baton-model");
        assert!(locs.is_empty());
        assert!(content.is_empty());

        let (title, kind, _, _) = run("/work", "pwsh", "", json!({ "cmd": "Get-ChildItem" }));
        assert_eq!(kind, "execute");
        assert_eq!(title, "Get-ChildItem");

        // Falls back to description if command is missing.
        let (title, kind, _, _) = run("/work", "bash", "other", json!({ "description": "List files" }));
        assert_eq!(kind, "execute");
        assert_eq!(title, "List files");
    }

    #[test]
    fn enriches_read_edit_and_write_with_snake_and_camel_case() {
        // read (snake_case, absolute path inside cwd)
        let (title, kind, locs, content) = run(
            "/work/app",
            "read",
            "other",
            json!({ "file_path": "/work/app/src/main.rs", "offset": 42 }),
        );
        assert_eq!(kind, "read");
        assert_eq!(title, "Read src/main.rs");
        assert_eq!(locs, [ToolLocation { path: "/work/app/src/main.rs".into(), line: Some(42) }]);
        assert!(content.is_empty());

        // read_image
        let (title, kind, locs, _) = run(
            "/work/app",
            "read_image",
            "other",
            json!({ "filePath": "assets/logo.png" }),
        );
        assert_eq!(kind, "read");
        assert_eq!(title, "Read assets/logo.png");
        assert_eq!(locs, [ToolLocation { path: "/work/app/assets/logo.png".into(), line: None }]);

        // edit (camelCase, produces diff with oldText + newText)
        let (title, kind, locs, content) = run(
            "/work/app",
            "edit",
            "other",
            json!({ "filePath": "/work/app/src/lib.rs", "oldString": "old", "newString": "new" }),
        );
        assert_eq!(kind, "edit");
        assert_eq!(title, "Edit src/lib.rs");
        assert_eq!(locs, [ToolLocation { path: "/work/app/src/lib.rs".into(), line: None }]);
        assert_eq!(content, [ToolCallContent::diff("/work/app/src/lib.rs", Some("old".into()), "new")]);

        // write (newText without oldText)
        let (title, kind, locs, content) = run(
            "/work/app",
            "write",
            "other",
            json!({ "file_path": "/work/app/README.md", "content": "# Hello\n" }),
        );
        assert_eq!(kind, "edit");
        assert_eq!(title, "Write README.md");
        assert_eq!(locs, [ToolLocation { path: "/work/app/README.md".into(), line: None }]);
        assert_eq!(content, [ToolCallContent::diff("/work/app/README.md", None, "# Hello\n")]);
    }

    #[test]
    fn enriches_str_replace_editor_variants() {
        let (t, k, locs, content) = run(
            "/w",
            "str_replace_editor",
            "other",
            json!({ "command": "view", "path": "/w/a.rs", "view_range": [10, 30] }),
        );
        assert_eq!((t.as_str(), k.as_str()), ("Read a.rs", "read"));
        assert_eq!(locs, [ToolLocation { path: "/w/a.rs".into(), line: Some(10) }]);
        assert!(content.is_empty());

        let (t, k, _, content) = run(
            "/w",
            "str_replace_editor",
            "other",
            json!({ "command": "create", "path": "/w/b.rs", "file_text": "fn main() {}" }),
        );
        assert_eq!((t.as_str(), k.as_str()), ("Write b.rs", "edit"));
        assert_eq!(content, [ToolCallContent::diff("/w/b.rs", None, "fn main() {}")]);

        let (t, k, _, content) = run(
            "/w",
            "str_replace_editor",
            "other",
            json!({ "command": "str_replace", "path": "/w/a.rs", "old_str": "x", "new_str": "y" }),
        );
        assert_eq!((t.as_str(), k.as_str()), ("Edit a.rs", "edit"));
        assert_eq!(content, [ToolCallContent::diff("/w/a.rs", Some("x".into()), "y")]);
    }

    #[test]
    fn enriches_search_fetch_and_todo_tools() {
        let (t, k, _, _) = run("/w", "grep", "other", json!({ "pattern": "fn main", "path": "/w/src" }));
        assert_eq!((t.as_str(), k.as_str()), ("Grep fn main in src", "search"));

        let (t, k, _, _) = run("/w", "glob", "other", json!({ "pattern": "**/*.rs" }));
        assert_eq!((t.as_str(), k.as_str()), ("Glob **/*.rs", "search"));

        let (t, k, _, _) = run("/w", "web_search", "other", json!({ "queries": ["rust gpui", "acp"] }));
        assert_eq!((t.as_str(), k.as_str()), ("Search rust gpui, acp", "search"));

        let (t, k, _, _) = run("/w", "web_fetch", "other", json!({ "url": "https://example.com" }));
        assert_eq!((t.as_str(), k.as_str()), ("Fetch https://example.com", "fetch"));

        let (t, k, _, _) = run(
            "/w",
            "todo_write",
            "other",
            json!({ "todos": [
                { "content": "Inspect code", "status": "completed" },
                { "content": "Write fix", "status": "in_progress" },
            ] }),
        );
        assert_eq!((t.as_str(), k.as_str()), ("Update todos (1/2)", "think"));
    }

    #[test]
    fn never_overrides_agent_supplied_kind_title_locations_or_diff() {
        // Explicit real kind wins completely.
        let (t, k, locs, content) = run("/w", "edit", "read", json!({ "file_path": "/w/a.rs", "old_string": "a", "new_string": "b" }));
        assert_eq!(t, "edit");
        assert_eq!(k, "read");
        assert!(locs.is_empty());
        assert!(content.is_empty());

        // Non-bare title (already formatted by agent) wins.
        let (t, k, locs, _) = run("/w", "Read src/a.rs", "other", json!({ "file_path": "/w/b.rs" }));
        assert_eq!(t, "Read src/a.rs");
        assert_eq!(k, "other");
        assert!(locs.is_empty());

        // Existing locations and diffs are preserved.
        let mut t = "edit".to_owned();
        let mut k = "other".to_owned();
        let mut locs = vec![ToolLocation { path: "/custom/x.rs".into(), line: Some(9) }];
        let mut content = vec![ToolCallContent::diff("/custom/x.rs", Some("1".into()), "2")];
        let input = json!({ "file_path": "/w/a.rs", "old_string": "a", "new_string": "b" });
        enrich_tool("/w", &mut t, &mut k, &mut content, &mut locs, Some(&input));
        assert_eq!(k, "edit");
        assert_eq!(t, "Edit a.rs");
        assert_eq!(locs, [ToolLocation { path: "/custom/x.rs".into(), line: Some(9) }]);
        assert_eq!(content, [ToolCallContent::diff("/custom/x.rs", Some("1".into()), "2")]);
    }

    #[test]
    fn leaves_unknown_and_mcp_tools_alone() {
        for name in ["mcp__baton__wait", "mcp__fs__read", "baton:delegate", "custom_magic_tool"] {
            let (t, k, locs, content) = run("/w", name, "other", json!({ "file_path": "/w/a.rs", "command": "ls" }));
            assert_eq!(t, name);
            assert_eq!(k, "other");
            assert!(locs.is_empty());
            assert!(content.is_empty());
        }
    }

    #[test]
    fn tolerates_missing_partial_or_non_object_raw_input() {
        // Missing input still sets kind so icon is right.
        let (t, k, locs, content) = run("/w", "bash", "other", Value::Null);
        assert_eq!((t.as_str(), k.as_str()), ("bash", "execute"));
        assert!(locs.is_empty() && content.is_empty());

        // Non-object rawInput (e.g. malformed JSON string from dsh).
        let (t, k, _, _) = run("/w", "edit", "other", json!("{not valid json"));
        assert_eq!((t.as_str(), k.as_str()), ("edit", "edit"));

        // Partial input (file_path only, no old_string/new_string yet).
        let (t, k, locs, content) = run("/w", "edit", "other", json!({ "file_path": "/w/a.rs" }));
        assert_eq!((t.as_str(), k.as_str()), ("Edit a.rs", "edit"));
        assert_eq!(locs, [ToolLocation { path: "/w/a.rs".into(), line: None }]);
        assert!(content.is_empty());
    }

    #[test]
    fn resolves_permission_from_session_tool_call() {
        let session = Session::from_saved_value(json!({
            "key": "dsh:s1",
            "agentId": "dsh",
            "sessionId": "s1",
            "cwd": "/work",
            "items": [{
                "kind": "tool",
                "id": "i1",
                "toolCallId": "call_1",
                "title": "edit",
                "toolKind": "other",
                "status": "in_progress",
                "content": [],
                "locations": [],
                "rawInput": { "file_path": "/work/src/a.rs", "old_string": "foo", "new_string": "bar" }
            }]
        }))
        .unwrap();

        let req = PermissionRequest {
            key: "p1".into(),
            agent_id: "dsh".into(),
            session_id: "s1".into(),
            tool_call: Some(PermissionToolCall {
                tool_call_id: Some("call_1".into()),
                ..Default::default()
            }),
            options: Vec::new(),
        };

        let resolved = resolve_permission_tool(&req, Some(&session));
        assert_eq!(resolved.title.as_deref(), Some("Edit src/a.rs"));
        assert_eq!(resolved.kind.as_deref(), Some("edit"));
        assert_eq!(
            resolved.locations,
            Some(vec![ToolLocation { path: "/work/src/a.rs".into(), line: None }])
        );
        assert_eq!(
            resolved.content,
            Some(vec![ToolCallContent::diff("/work/src/a.rs", Some("foo".into()), "bar")])
        );
    }

    #[test]
    fn parses_todo_entries_and_rejects_invalid_shapes() {
        let valid = json!({ "todos": [
            { "content": "One", "status": "completed" },
            { "content": "Two", "status": "in-progress" },
            { "content": "Three", "status": "pending" },
        ] });
        let entries = todo_entries(Some(&valid)).unwrap();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].status, "completed");
        assert_eq!(entries[1].status, "in_progress");
        assert_eq!(entries[2].status, "pending");

        assert!(todo_entries(Some(&json!({ "todos": [] }))).is_none());
        assert!(todo_entries(Some(&json!({ "command": "ls" }))).is_none());
        assert!(todo_entries(Some(&json!({ "todos": [{ "content": "x", "status": "bogus" }] }))).is_none());
    }

    #[test]
    fn decodes_base64_and_formats_image_labels() {
        assert_eq!(decode_base64("SGVsbG8=").as_deref(), Some(b"Hello".as_slice()));
        assert_eq!(decode_base64("SGVs\nbG8=").as_deref(), Some(b"Hello".as_slice()));
        assert_eq!(decode_base64("YWJj").as_deref(), Some(b"abc".as_slice()));
        assert_eq!(decode_base64("YWI=").as_deref(), Some(b"ab".as_slice()));
        assert_eq!(decode_base64("YQ==").as_deref(), Some(b"a".as_slice()));
        assert!(decode_base64("").is_none());
        assert!(decode_base64("not!base64").is_none());
        assert!(decode_base64("abc").is_none());

        // 24 KB of base64 -> "Image (PNG, 24 KB)"
        let data_24k = "A".repeat(32_768); // 32768 / 4 * 3 = 24576 = 24 KB
        assert_eq!(image_label(Some("image/png"), Some(&data_24k)), "Image (PNG, 24 KB)");
        assert_eq!(image_label(Some("image/jpeg; charset=binary"), Some("SGVsbG8=")), "Image (JPEG, 5 B)");
        assert_eq!(image_label(Some("image/webp"), None), "Image (WebP)");
        assert_eq!(image_label(None, None), "Image");
    }

    #[test]
    fn antigravity_update_steps_run_prefix_shell_and_relative_titles() {
        // update_steps with "Run update_steps" title and steps/title/done schema.
        let (title, kind, _, _) = run(
            "/work",
            "Run update_steps",
            "other",
            json!({ "steps": [
                { "title": "Inspect", "status": "done" },
                { "title": "Patch", "status": "in_progress" },
                { "title": "Verify", "status": "pending" },
            ] }),
        );
        assert_eq!(kind, "think");
        assert_eq!(title, "Update todos (1/3)");

        let entries = todo_entries(Some(&json!({ "steps": [
            { "title": "Inspect", "status": "done" },
            { "title": "Skip", "status": "skipped" },
        ] })))
        .unwrap();
        assert_eq!(entries[0].content, "Inspect");
        assert_eq!(entries[0].status, "completed");
        assert_eq!(entries[1].status, "cancelled");

        // "Run <unknown>" is NOT enriched.
        let (title, kind, _, _) = run("/work", "Run custom_tool", "other", json!({ "CommandLine": "ls" }));
        assert_eq!((title.as_str(), kind.as_str()), ("Run custom_tool", "other"));

        // CommandLine and toolSummary in shell_input and Run run_command.
        let shell = shell_input(Some(&json!({
            "CommandLine": "cargo test -p baton-model",
            "toolSummary": "Run model tests"
        })))
        .unwrap();
        assert_eq!(shell.command, "cargo test -p baton-model");
        assert_eq!(shell.description.as_deref(), Some("Run model tests"));
        let (title, kind, _, _) = run(
            "/work",
            "Run run_command",
            "other",
            json!({ "CommandLine": "ls -la", "toolSummary": "List files" }),
        );
        assert_eq!((title.as_str(), kind.as_str()), ("ls -la", "execute"));

        // Relative ../../ titles shortened when matching a location (macOS /var == /private/var).
        let mut title = "File ../../../../../var/x/hello.txt".to_owned();
        let locs = [ToolLocation { path: "/private/var/x/hello.txt".into(), line: None }];
        shorten_path_title("/private/var/x", &mut title, &locs);
        assert_eq!(title, "File hello.txt");

        let mut title_var_cwd = "File ../../../../../var/x/sub/hello.txt".to_owned();
        let locs_var = [ToolLocation { path: "/private/var/x/sub/hello.txt".into(), line: None }];
        shorten_path_title("/var/x", &mut title_var_cwd, &locs_var);
        assert_eq!(title_var_cwd, "File sub/hello.txt");

        let mut title_outside = "File ../../../../../var/x/hello.txt".to_owned();
        shorten_path_title("/work/app", &mut title_outside, &locs);
        assert_eq!(title_outside, "File /private/var/x/hello.txt");

        let mut title_mismatch = "File ../../../../../var/x/other.txt".to_owned();
        shorten_path_title("/private/var/x", &mut title_mismatch, &locs);
        assert_eq!(title_mismatch, "File ../../../../../var/x/other.txt");
    }

    #[test]
    fn tool_output_stream_strips_split_ansi_overwrites_cr_and_caps_at_256kb() {
        let mut stream = ToolOutputStream::default();
        let mut out = String::new();
        // Split CSI sequence across two chunks + OSC + \r progress + \r\n across chunks.
        stream.push_chunk(&mut out, "Hello \x1b");
        stream.push_chunk(&mut out, "[31mred\x1b[0m\x1b]0;title\x07\r");
        stream.push_chunk(&mut out, "\n10%\r50%\r100%\n");
        assert_eq!(out, "Hello red\n100%\n");
        assert!(stream.push_exit_code(&mut out, 2));
        assert!(!stream.push_exit_code(&mut out, 2));
        assert_eq!(out, "Hello red\n100%\nExit code 2");

        // 256 KB cap with multibyte UTF-8 characters (3 bytes each) never panics and keeps start + end.
        let mut big_stream = ToolOutputStream::default();
        let mut big_out = String::new();
        let chunk = "가".repeat(4000); // 12,000 bytes
        big_stream.push_chunk(&mut big_out, "START_MARKER\n");
        for _ in 0..30 {
            big_stream.push_chunk(&mut big_out, &chunk);
        }
        big_stream.push_chunk(&mut big_out, "\nEND_MARKER");
        assert!(big_out.starts_with("START_MARKER\n"));
        assert!(big_out.contains("omitted"));
        assert!(big_out.ends_with("\nEND_MARKER"));
        assert!(big_out.len() <= MAX_TOOL_OUTPUT_BYTES + 256);
    }

    #[test]
    fn derives_readable_content_from_raw_output_variants() {
        // MCP text + structuredContent -> text only (no structuredContent JSON).
        let mcp_text = derive_raw_output(&json!({
            "result": {
                "content": [{ "type": "text", "text": "Hello MCP" }],
                "structuredContent": { "ignored": true }
            },
            "error": null
        }));
        assert_eq!(mcp_text.len(), 1);
        assert_eq!(mcp_text[0].as_text(), Some("Hello MCP"));

        // MCP structuredContent with no text -> pretty JSON.
        let mcp_structured = derive_raw_output(&json!({
            "result": { "content": [], "structuredContent": { "ok": true, "n": 2 } },
            "error": null
        }));
        assert_eq!(mcp_structured.len(), 1);
        // The order of the keys depends on the features serde_json is built with.
        let shown = mcp_structured[0].as_text().unwrap();
        assert_eq!(serde_json::from_str::<Value>(shown).unwrap(), json!({ "ok": true, "n": 2 }));
        assert_eq!(shown.lines().count(), 4);

        // MCP image + resource_link.
        let mcp_media = derive_raw_output(&json!({
            "result": {
                "content": [
                    { "type": "image", "mimeType": "image/png", "data": "SGVsbG8=" },
                    { "type": "resource_link", "name": "doc.md", "uri": "file:///work/doc.md" }
                ]
            },
            "error": null
        }));
        assert_eq!(mcp_media.len(), 2);
        assert_eq!(tool_content_image(&mcp_media[0]).unwrap().mime_type, Some("image/png"));
        assert!(matches!(
            &mcp_media[1],
            ToolCallContent::Content { content: Some(b), .. } if b.block_type == "resource_link"
        ));

        // MCP error message.
        let mcp_err = derive_raw_output(&json!({ "result": null, "error": { "message": "Timeout" } }));
        assert_eq!(mcp_err.len(), 1);
        assert_eq!(mcp_err[0].as_text(), Some("Timeout"));

        // Plain string, other object, zero/absent exit code, non-zero exit code.
        assert_eq!(derive_raw_output(&json!("plain text"))[0].as_text(), Some("plain text"));
        assert_eq!(derive_raw_output(&json!({ "a": 1 }))[0].as_text(), Some("{\n  \"a\": 1\n}"));
        assert!(derive_raw_output(&json!({ "exit_code": 0 })).is_empty());
        assert!(derive_raw_output(&json!({ "exit_code": null })).is_empty());
        assert!(derive_raw_output(&json!({})).is_empty());
        assert_eq!(derive_raw_output(&json!({ "exit_code": 1 }))[0].as_text(), Some("Exit code 1"));

        // Saved image path from image generation.
        let raw_img = json!({ "status": "completed", "revisedPrompt": null, "fileId": "f1", "savedPath": "/work/cat.png" });
        let img_out = derive_raw_output(&raw_img);
        assert_eq!(img_out.len(), 1);
        assert!(matches!(
            &img_out[0],
            ToolCallContent::Content { content: Some(b), .. }
            if b.block_type == "resource_link" && b.extra.get("uri").and_then(Value::as_str) == Some("/work/cat.png")
        ));
        let mut locs = Vec::new();
        add_saved_image_location(&mut locs, &raw_img);
        assert_eq!(locs, [ToolLocation { path: "/work/cat.png".into(), line: None }]);
    }

    #[test]
    fn enrich_item_derives_raw_output_on_load_without_replacing_real_content() {
        let session = Session::from_saved_value(json!({
            "key": "codex:s1",
            "agentId": "codex",
            "sessionId": "s1",
            "cwd": "/work",
            "items": [
                {
                    "kind": "tool",
                    "id": "t1",
                    "toolCallId": "c1",
                    "title": "docs: search",
                    "toolKind": "execute",
                    "status": "completed",
                    "content": [],
                    "locations": [],
                    "rawOutput": { "result": { "content": [{ "type": "text", "text": "loaded ok" }] }, "error": null }
                },
                {
                    "kind": "tool",
                    "id": "t2",
                    "toolCallId": "c2",
                    "title": "docs: keep",
                    "toolKind": "execute",
                    "status": "completed",
                    "content": [{ "type": "content", "content": { "type": "text", "text": "agent text" } }],
                    "locations": [],
                    "rawOutput": { "result": { "content": [{ "type": "text", "text": "should not replace" }] }, "error": null }
                }
            ]
        }))
        .unwrap();

        match &session.items[0] {
            ChatItem::Tool { content, .. } => assert_eq!(content[0].as_text(), Some("loaded ok")),
            other => panic!("unexpected {other:?}"),
        }
        match &session.items[1] {
            ChatItem::Tool { content, .. } => {
                assert_eq!(content.len(), 1);
                assert_eq!(content[0].as_text(), Some("agent text"));
            }
            other => panic!("unexpected {other:?}"),
        }
    }
}
