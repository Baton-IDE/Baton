//! DeepSeek `dsh` streaming plugin and event translation.
//!
//! `dsh --profile acp` emits `session/update` chunks only after a whole model
//! step commits and does not surface transport failures or automatic retries.
//! Baton passes a tiny `--patch` plugin (`dsh_stream.mjs`) that writes live
//! `_baton/stream` and `_baton/event` JSON-RPC notifications over stdout; this
//! module writes those files on demand and turns the notifications into normal
//! Baton UI updates and notices while preventing duplicate committed text.

use std::collections::{HashMap, VecDeque};
use std::path::Path;

use serde_json::{json, Value};

const STREAM_PLUGIN: &str = include_str!("dsh_stream.mjs");
/// Maximum number of unconsumed committed messages tracked per session.
const MAX_COMMITTED_TRACKED: usize = 32;

/// Whether these `dsh` arguments launch its ACP profile.
pub fn is_acp_args(args: &[String]) -> bool {
    args.windows(2).any(|w| w[0] == "--profile" && w[1] == "acp")
        || args.iter().any(|a| a == "--profile=acp")
}

/// Insert `extra` right after `--profile acp` (or `--profile=acp`) so launcher
/// flags always stay before any inner application arguments or `--`.
pub fn with_patch_args(args: &[String], extra: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(args.len() + extra.len());
    if let Some(pos) = args.windows(2).position(|w| w[0] == "--profile" && w[1] == "acp") {
        let split = pos + 2;
        out.extend_from_slice(&args[..split]);
        out.extend_from_slice(extra);
        out.extend_from_slice(&args[split..]);
    } else if let Some(pos) = args.iter().position(|a| a == "--profile=acp") {
        let split = pos + 1;
        out.extend_from_slice(&args[..split]);
        out.extend_from_slice(extra);
        out.extend_from_slice(&args[split..]);
    } else {
        out.extend_from_slice(args);
        out.extend_from_slice(extra);
    }
    out
}

/// Ensure `<data_dir>/dsh/stream.mjs` and `<data_dir>/dsh/patch.yml` are up to
/// date and return the extra CLI arguments (`["--patch", "<patch path>"]`).
pub fn prepare_patch(data_dir: &Path) -> std::io::Result<Vec<String>> {
    let dir = data_dir.join("dsh");
    std::fs::create_dir_all(&dir)?;
    let plugin = dir.join("stream.mjs");
    let patch = dir.join("patch.yml");
    write_if_changed(&plugin, STREAM_PLUGIN.as_bytes())?;
    let abs_plugin = if plugin.is_absolute() {
        plugin
    } else {
        std::env::current_dir().map(|cwd| cwd.join(&plugin)).unwrap_or(plugin)
    };
    let yaml = patch_yaml(&abs_plugin);
    write_if_changed(&patch, yaml.as_bytes())?;
    Ok(vec!["--patch".into(), patch.to_string_lossy().into_owned()])
}

fn write_if_changed(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if std::fs::read(path).ok().as_deref() == Some(bytes) {
        return Ok(());
    }
    crate::atomic::write_atomic_bytes(path, bytes)
}

/// Build the `patch.yml` contents pointing `dsh` at `plugin_path`.
pub fn patch_yaml(plugin_path: &Path) -> String {
    let url = file_url(plugin_path);
    format!("- insert:\n    - id: baton-stream\n      name: \"{url}\"\n")
}

/// Convert an absolute filesystem path into a `file://` URL with percent-encoded
/// path segments (including Windows drive paths like `file:///C:/...`).
pub fn file_url(path: &Path) -> String {
    file_url_from_str(&path.to_string_lossy(), cfg!(windows))
}

fn file_url_from_str(path: &str, windows: bool) -> String {
    if windows {
        if let Some(unc) = path.strip_prefix(r"\\?\UNC\") {
            let normalized = unc.replace('\\', "/");
            return format!("file://{}", encode_path(&normalized, false));
        }
        let stripped = path.strip_prefix(r"\\?\").unwrap_or(path);
        let normalized = stripped.replace('\\', "/");
        if let Some(unc) = normalized.strip_prefix("//") {
            return format!("file://{}", encode_path(unc, false));
        }
        let body = normalized.trim_start_matches('/');
        format!("file:///{}", encode_path(body, true))
    } else {
        let body = path.trim_start_matches('/');
        format!("file:///{}", encode_path(body, false))
    }
}

fn encode_path(path: &str, keep_drive_colon: bool) -> String {
    let mut out = String::with_capacity(path.len());
    let bytes = path.as_bytes();
    let has_drive = keep_drive_colon
        && bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':';
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'/' || (has_drive && i == 1) || is_unreserved(b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn is_unreserved(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~')
}

/// What the hub should emit after handling one `_baton/*` notification.
#[derive(Debug, Clone, PartialEq)]
pub enum StreamAction {
    /// Emit `acp-update` to the UI and note task activity (do not append to task answer).
    UiUpdate { session_id: String, update: Value },
    /// Note task activity only (no UI event).
    Activity { session_id: String },
    /// Emit `agent-notice` to the UI and note task activity.
    Notice { session_id: String, text: String, tone: &'static str },
}

/// How the hub should forward a committed `session/update` to the UI.
#[derive(Debug, Clone, PartialEq)]
pub enum UpdateEffect {
    /// Emit the original `session/update` unchanged.
    Pass,
    /// Already streamed to the UI; do not emit again.
    Suppress,
    /// Only a prefix was streamed; emit this patched update with the missing suffix.
    Replace(Value),
}

#[derive(Default)]
struct AttemptStreamed {
    thought: String,
    text: String,
}

#[derive(Default)]
struct SessionState {
    current: AttemptStreamed,
    committed: VecDeque<(String, AttemptStreamed)>,
}

/// Per-runtime pure state machine for `dsh` streaming and deduplication.
#[derive(Default)]
pub struct DshStream {
    sessions: HashMap<String, SessionState>,
}

impl DshStream {
    /// Process a `_baton/stream` or `_baton/event` notification for a known,
    /// non-capturing session.
    pub fn handle(&mut self, method: &str, session_id: &str, params: &Value) -> Vec<StreamAction> {
        match method {
            "_baton/stream" => self.handle_stream(session_id, params),
            "_baton/event" => self.handle_event(session_id, params),
            _ => Vec::new(),
        }
    }

    fn handle_stream(&mut self, session_id: &str, params: &Value) -> Vec<StreamAction> {
        let Some(kind) = params.get("type").and_then(Value::as_str) else {
            return Vec::new();
        };
        let state = self.sessions.entry(session_id.to_string()).or_default();
        match kind {
            "start" => {
                state.current = AttemptStreamed::default();
                vec![StreamAction::Activity { session_id: session_id.to_string() }]
            }
            "thought" => {
                let Some(text) = params.get("text").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
                    return Vec::new();
                };
                state.current.thought.push_str(text);
                vec![StreamAction::UiUpdate {
                    session_id: session_id.to_string(),
                    update: json!({
                        "sessionUpdate": "agent_thought_chunk",
                        "content": { "type": "text", "text": text },
                    }),
                }]
            }
            "text" => {
                let Some(text) = params.get("text").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
                    return Vec::new();
                };
                state.current.text.push_str(text);
                vec![StreamAction::UiUpdate {
                    session_id: session_id.to_string(),
                    update: json!({
                        "sessionUpdate": "agent_message_chunk",
                        "content": { "type": "text", "text": text },
                    }),
                }]
            }
            "activity" => vec![StreamAction::Activity { session_id: session_id.to_string() }],
            "end" => {
                state.current = AttemptStreamed::default();
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn handle_event(&mut self, session_id: &str, params: &Value) -> Vec<StreamAction> {
        let Some(kind) = params.get("type").and_then(Value::as_str) else {
            return Vec::new();
        };
        let state = self.sessions.entry(session_id.to_string()).or_default();
        match kind {
            "assistant/message" => {
                let streamed = std::mem::take(&mut state.current);
                if let Some(msg_id) = params.get("messageId").and_then(Value::as_str) {
                    if !streamed.thought.is_empty() || !streamed.text.is_empty() {
                        if state.committed.len() >= MAX_COMMITTED_TRACKED {
                            state.committed.pop_front();
                        }
                        state.committed.push_back((msg_id.to_string(), streamed));
                    }
                }
                Vec::new()
            }
            "assistant/attempt" => {
                state.current = AttemptStreamed::default();
                vec![StreamAction::Activity { session_id: session_id.to_string() }]
            }
            "llm/retry" => {
                state.current = AttemptStreamed::default();
                let retry = params.get("retry").and_then(Value::as_u64).unwrap_or(1).max(1);
                let max_retries = params.get("maxRetries").and_then(Value::as_u64);
                let code = params.pointer("/failure/code").and_then(Value::as_str);
                let text = retry_notice_text(code, retry, max_retries);
                vec![StreamAction::Notice {
                    session_id: session_id.to_string(),
                    text,
                    tone: "info",
                }]
            }
            "llm/retry-started" => {
                vec![StreamAction::Activity { session_id: session_id.to_string() }]
            }
            _ => Vec::new(),
        }
    }

    /// Decide whether a committed `session/update` should go to the UI.
    /// Call this after `capture` and `orchestra.observe`, which always receive
    /// the unmodified update.
    pub fn filter_session_update(&mut self, session_id: &str, update: &Value) -> UpdateEffect {
        let Some(kind) = update.get("sessionUpdate").and_then(Value::as_str) else {
            return UpdateEffect::Pass;
        };
        let is_thought = match kind {
            "agent_thought_chunk" => true,
            "agent_message_chunk" => false,
            _ => return UpdateEffect::Pass,
        };
        if update.pointer("/content/type").and_then(Value::as_str) != Some("text") {
            return UpdateEffect::Pass;
        }
        let Some(text) = update.pointer("/content/text").and_then(Value::as_str) else {
            return UpdateEffect::Pass;
        };
        let Some(msg_id) = update.get("messageId").and_then(Value::as_str) else {
            return UpdateEffect::Pass;
        };
        let Some(state) = self.sessions.get_mut(session_id) else {
            return UpdateEffect::Pass;
        };
        let Some(idx) = state.committed.iter().position(|(id, _)| id == msg_id) else {
            return UpdateEffect::Pass;
        };

        let effect = {
            let entry = &mut state.committed[idx].1;
            let buf = if is_thought { &mut entry.thought } else { &mut entry.text };
            if buf.is_empty() {
                UpdateEffect::Pass
            } else if buf.trim() == text.trim() {
                buf.clear();
                UpdateEffect::Suppress
            } else if let Some(rest) = buf.strip_prefix(text) {
                *buf = rest.to_owned();
                UpdateEffect::Suppress
            } else if let Some(missing) = text.strip_prefix(buf.as_str()) {
                buf.clear();
                if missing.is_empty() {
                    UpdateEffect::Suppress
                } else {
                    let mut patched = update.clone();
                    patched["content"]["text"] = Value::String(missing.to_owned());
                    UpdateEffect::Replace(patched)
                }
            } else {
                buf.clear();
                UpdateEffect::Pass
            }
        };

        if state.committed[idx].1.thought.is_empty() && state.committed[idx].1.text.is_empty() {
            state.committed.remove(idx);
        }
        effect
    }
}

/// Translated user-facing sentence for one automatic DeepSeek retry.
pub fn retry_notice_text(code: Option<&str>, retry: u64, max_retries: Option<u64>) -> String {
    let attempt = match max_retries {
        Some(max) if max > 0 => format!("{retry}/{max}"),
        _ => retry.to_string(),
    };
    match code {
        Some("TRANSPORT" | "STREAM_CLOSED") => {
            t!("The connection to DeepSeek was lost. Trying again ({attempt})…", attempt)
        }
        Some("RATE_LIMIT") => {
            t!("DeepSeek is rate-limiting requests. Trying again ({attempt})…", attempt)
        }
        Some("SERVER") => {
            t!("DeepSeek returned a server error. Trying again ({attempt})…", attempt)
        }
        Some("TIMEOUT") => {
            t!("DeepSeek timed out. Trying again ({attempt})…", attempt)
        }
        Some("EMPTY_RESPONSE") => {
            t!("DeepSeek returned an empty response. Trying again ({attempt})…", attempt)
        }
        _ => t!("DeepSeek request failed. Trying again ({attempt})…", attempt),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_url_handles_unix_windows_spaces_and_unicode() {
        assert_eq!(
            file_url_from_str("/Users/alice/Library/Application Support/baton/dsh/stream.mjs", false),
            "file:///Users/alice/Library/Application%20Support/baton/dsh/stream.mjs"
        );
        assert_eq!(
            file_url_from_str(r"C:\Users\My Name\AppData\Roaming\baton\dsh\stream.mjs", true),
            "file:///C:/Users/My%20Name/AppData/Roaming/baton/dsh/stream.mjs"
        );
        assert_eq!(
            file_url_from_str(r"\\?\C:\Users\a#b%c\stream.mjs", true),
            "file:///C:/Users/a%23b%25c/stream.mjs"
        );
        assert_eq!(
            file_url_from_str(r"\\?\UNC\srv\share\my dir\stream.mjs", true),
            "file://srv/share/my%20dir/stream.mjs"
        );
        assert_eq!(
            file_url_from_str("/tmp/한글/stream.mjs", false),
            "file:///tmp/%ED%95%9C%EA%B8%80/stream.mjs"
        );
    }

    #[test]
    fn acp_args_detection_and_insertion() {
        let base: Vec<String> = ["--profile", "acp"].into_iter().map(String::from).collect();
        assert!(is_acp_args(&base));
        assert!(!is_acp_args(&["tui".into()]));
        assert!(is_acp_args(&["--profile=acp".into()]));

        let extra: Vec<String> = ["--patch", "/p.yml"].into_iter().map(String::from).collect();
        assert_eq!(with_patch_args(&base, &extra), ["--profile", "acp", "--patch", "/p.yml"]);

        let with_sep: Vec<String> = ["--profile", "acp", "--", "--foo"].into_iter().map(String::from).collect();
        assert_eq!(
            with_patch_args(&with_sep, &extra),
            ["--profile", "acp", "--patch", "/p.yml", "--", "--foo"]
        );
    }

    #[test]
    fn prepare_patch_writes_once_and_skips_unchanged() {
        let dir = std::env::temp_dir().join(format!("baton-dsh-patch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let args = prepare_patch(&dir).unwrap();
        assert_eq!(args.len(), 2);
        assert_eq!(args[0], "--patch");
        let patch_path = Path::new(&args[1]);
        let plugin_path = dir.join("dsh").join("stream.mjs");
        assert!(patch_path.is_file());
        assert!(plugin_path.is_file());
        let patch_text = std::fs::read_to_string(patch_path).unwrap();
        assert!(patch_text.contains("id: baton-stream"));
        assert!(patch_text.contains("name: \"file:///"));

        let mtime_before = std::fs::metadata(patch_path).unwrap().modified().unwrap();
        let args2 = prepare_patch(&dir).unwrap();
        assert_eq!(args, args2);
        let mtime_after = std::fs::metadata(patch_path).unwrap().modified().unwrap();
        assert_eq!(mtime_before, mtime_after);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn streams_deltas_and_suppresses_matching_committed_chunks() {
        let mut s = DshStream::default();
        assert_eq!(
            s.handle("_baton/stream", "s1", &json!({ "type": "start" })),
            vec![StreamAction::Activity { session_id: "s1".into() }]
        );
        assert_eq!(
            s.handle("_baton/stream", "s1", &json!({ "type": "thought", "text": "Let me " })),
            vec![StreamAction::UiUpdate {
                session_id: "s1".into(),
                update: json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": "Let me " } }),
            }]
        );
        assert_eq!(
            s.handle("_baton/stream", "s1", &json!({ "type": "thought", "text": "think." })),
            vec![StreamAction::UiUpdate {
                session_id: "s1".into(),
                update: json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": "think." } }),
            }]
        );
        assert_eq!(
            s.handle("_baton/stream", "s1", &json!({ "type": "text", "text": "Done." })),
            vec![StreamAction::UiUpdate {
                session_id: "s1".into(),
                update: json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Done." } }),
            }]
        );
        assert!(s.handle("_baton/event", "s1", &json!({ "type": "assistant/message", "messageId": "m1" })).is_empty());
        assert!(s.handle("_baton/stream", "s1", &json!({ "type": "end", "outcome": { "kind": "committed", "eventType": "assistant/message" } })).is_empty());

        // Committed chunks for m1 are suppressed from the UI.
        assert_eq!(
            s.filter_session_update(
                "s1",
                &json!({ "sessionUpdate": "agent_thought_chunk", "messageId": "m1", "content": { "type": "text", "text": "Let me think." } })
            ),
            UpdateEffect::Suppress
        );
        assert_eq!(
            s.filter_session_update(
                "s1",
                &json!({ "sessionUpdate": "agent_message_chunk", "messageId": "m1", "content": { "type": "text", "text": "Done." } })
            ),
            UpdateEffect::Suppress
        );
        // Non-text updates (tool_call, image, usage_update) always pass.
        assert_eq!(
            s.filter_session_update("s1", &json!({ "sessionUpdate": "tool_call", "toolCallId": "t1" })),
            UpdateEffect::Pass
        );
    }

    #[test]
    fn unstreamed_or_partial_committed_text_is_never_lost() {
        let mut s = DshStream::default();

        // Completely unstreamed message (e.g. session/load replay or broken streaming).
        assert_eq!(
            s.filter_session_update(
                "s1",
                &json!({ "sessionUpdate": "agent_message_chunk", "messageId": "old", "content": { "type": "text", "text": "replayed" } })
            ),
            UpdateEffect::Pass
        );

        // Only thought was streamed; text was not streamed -> thought suppressed, text shown.
        s.handle("_baton/stream", "s1", &json!({ "type": "start" }));
        s.handle("_baton/stream", "s1", &json!({ "type": "thought", "text": "hmm" }));
        s.handle("_baton/event", "s1", &json!({ "type": "assistant/message", "messageId": "m2" }));
        assert_eq!(
            s.filter_session_update(
                "s1",
                &json!({ "sessionUpdate": "agent_thought_chunk", "messageId": "m2", "content": { "type": "text", "text": "hmm" } })
            ),
            UpdateEffect::Suppress
        );
        assert_eq!(
            s.filter_session_update(
                "s1",
                &json!({ "sessionUpdate": "agent_message_chunk", "messageId": "m2", "content": { "type": "text", "text": "answer" } })
            ),
            UpdateEffect::Pass
        );

        // Partial text streamed -> emits only the unstreamed suffix.
        s.handle("_baton/stream", "s1", &json!({ "type": "start" }));
        s.handle("_baton/stream", "s1", &json!({ "type": "text", "text": "Hel" }));
        s.handle("_baton/event", "s1", &json!({ "type": "assistant/message", "messageId": "m3" }));
        assert_eq!(
            s.filter_session_update(
                "s1",
                &json!({ "sessionUpdate": "agent_message_chunk", "messageId": "m3", "content": { "type": "text", "text": "Hello!" } })
            ),
            UpdateEffect::Replace(json!({
                "sessionUpdate": "agent_message_chunk",
                "messageId": "m3",
                "content": { "type": "text", "text": "lo!" }
            }))
        );
    }

    #[test]
    fn failed_attempt_and_retry_emit_notice_and_keep_next_attempt_separate() {
        let mut s = DshStream::default();
        s.handle("_baton/stream", "s1", &json!({ "type": "start" }));
        s.handle("_baton/stream", "s1", &json!({ "type": "thought", "text": "partial " }));
        assert_eq!(
            s.handle("_baton/event", "s1", &json!({ "type": "assistant/attempt" })),
            vec![StreamAction::Activity { session_id: "s1".into() }]
        );
        s.handle("_baton/stream", "s1", &json!({ "type": "end", "outcome": { "kind": "committed", "eventType": "assistant/attempt" } }));

        let actions = s.handle(
            "_baton/event",
            "s1",
            &json!({ "type": "llm/retry", "retry": 1, "maxRetries": 5, "failure": { "code": "TRANSPORT" } }),
        );
        assert_eq!(
            actions,
            vec![StreamAction::Notice {
                session_id: "s1".into(),
                text: "The connection to DeepSeek was lost. Trying again (1/5)…".into(),
                tone: "info",
            }]
        );
        assert_eq!(
            s.handle("_baton/event", "s1", &json!({ "type": "llm/retry-started", "retry": 1 })),
            vec![StreamAction::Activity { session_id: "s1".into() }]
        );

        // Second attempt streams and commits normally.
        s.handle("_baton/stream", "s1", &json!({ "type": "start" }));
        s.handle("_baton/stream", "s1", &json!({ "type": "thought", "text": "fresh thought" }));
        s.handle("_baton/event", "s1", &json!({ "type": "assistant/message", "messageId": "m2" }));
        assert_eq!(
            s.filter_session_update(
                "s1",
                &json!({ "sessionUpdate": "agent_thought_chunk", "messageId": "m2", "content": { "type": "text", "text": "fresh thought" } })
            ),
            UpdateEffect::Suppress
        );
    }

    #[test]
    fn retry_notice_covers_all_failure_codes() {
        assert_eq!(
            retry_notice_text(Some("TRANSPORT"), 1, None),
            "The connection to DeepSeek was lost. Trying again (1)…"
        );
        assert_eq!(
            retry_notice_text(Some("STREAM_CLOSED"), 2, Some(5)),
            "The connection to DeepSeek was lost. Trying again (2/5)…"
        );
        assert_eq!(
            retry_notice_text(Some("RATE_LIMIT"), 1, Some(3)),
            "DeepSeek is rate-limiting requests. Trying again (1/3)…"
        );
        assert_eq!(
            retry_notice_text(Some("SERVER"), 2, Some(5)),
            "DeepSeek returned a server error. Trying again (2/5)…"
        );
        assert_eq!(
            retry_notice_text(Some("TIMEOUT"), 1, None),
            "DeepSeek timed out. Trying again (1)…"
        );
        assert_eq!(
            retry_notice_text(Some("EMPTY_RESPONSE"), 1, Some(5)),
            "DeepSeek returned an empty response. Trying again (1/5)…"
        );
        assert_eq!(
            retry_notice_text(Some("OTHER"), 3, Some(5)),
            "DeepSeek request failed. Trying again (3/5)…"
        );
    }
}
