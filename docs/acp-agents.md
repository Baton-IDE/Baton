# ACP agents in Baton

How each supported ACP agent encodes chat updates, how Baton turns them into UI items, and what each agent omits on its own.

## Checked versions

In the native app (`Options::managed_agents = true`), Baton installs the four npm-packaged agents into `<data dir>/agents/<id>/<version>/` (tested version constants live in `src-tauri/crates/core/src/agent_install.rs`) and starts them directly (`node <script>` for `claude`, `codex`, `dsh`; native binary directly for `opencode`), falling back to `npx` / global `PATH` when no Baton copy exists yet or when the user selects the `"system"` runtime. `antigravity` (`agy`) and custom user entries in `agents.json` always start from their configured command.

- **Claude Code**: `@agentclientprotocol/claude-agent-acp@0.120.1` (`node <script>`; `"system"` sets `CLAUDE_CODE_EXECUTABLE`)
- **Codex**: `@agentclientprotocol/codex-acp@2.18.0` (`node <script>`, bundling `@openai/codex/bin/codex.js` for login and usage; `"system"` sets `CODEX_PATH`)
- **Antigravity**: `agy 1.6.5` (`agy acp --process-per-session`)
- **DeepSeek (`dsh`)**: `@deepseek-ai/dsh 0.2.1-rc.2` (`node <script> --profile acp` + Baton's `--patch` streaming plugin; see `src-tauri/crates/core/src/dsh.rs`)
- **OpenCode**: `opencode-ai 1.19.6` (`<bin/opencode.exe> acp`)

## What comes how

| Kind | Claude Code | Codex | Antigravity | dsh | OpenCode | How Baton shows it |
| --- | --- | --- | --- | --- | --- | --- |
| **Answer** | Streamed `agent_message_chunk` (`text`) | Streamed `agent_message_chunk` (`text`) | Streamed `agent_message_chunk` (`text`) | Committed `agent_message_chunk` after each step; live via Baton's `--patch` plugin (`_baton/stream` `text`, deduplicated in `dsh.rs`) | Streamed `agent_message_chunk` (`text`) | `ChatItem::Assistant` markdown |
| **Thinking** | `agent_thought_chunk`; recent models send empty thinking unless `CLAUDE_CODE_THINKING_DISPLAY=summarized` (set by `hub::agent_default_env`) | `agent_thought_chunk` with ChatGPT sign-in; none with an API key | `agent_thought_chunk` as short summaries only | Committed `agent_thought_chunk`; live via `--patch` plugin (`_baton/stream` `thought`) | `agent_thought_chunk` when the provider streams reasoning | Collapsible `ChatItem::Thought` |
| **Commands** | `tool_call` (`execute`, `rawInput: { command, description }`) + `content` text | `tool_call` (`execute` / `read` / `search`, `content: [terminal]` or empty); output comes **only** in `_meta.terminal_output_delta` / `_meta.terminal_output`, exit in `_meta.terminal_exit` or `rawOutput.exit_code` (replays send full output once the same way) | `tool_call` (`execute` or `other` with `"Run run_command"`, `rawInput: { CommandLine, toolSummary }`) + `content` text | Raw `tool_call` (`kind: "other"`, bare title `"bash"` / `"terminal_*"`, `rawInput: { command, description }`) + `content` text | `tool_call` (`execute`, `rawInput: { command, description }`) + `content` text | `ChatItem::Tool` (`execute`), `$ command` from `shell_input`, ANSI-stripped & `\r`-overwritten output capped at ~256 KB, `"Exit code N"` on non-zero |
| **File edits** | `tool_call` (`edit`, `locations`) + `content` `diff` blocks | `tool_call` (`edit`, `"Editing files"`, `locations`, `content` `diff` blocks) | `tool_call` (`edit`/`read`, absolute `locations`; macOS titles may be `"File ../../…/var/..."`, shortened against `locations` with `/var` = `/private/var`) + `diff` / text | Raw `tool_call` (`kind: "other"`, bare `"edit"`/`"write"`/`"read"`, `rawInput` fields); `tool_input.rs` derives kind, title, `locations`, and `diff` | `tool_call` (`edit`/`read`, `locations`, `diff`; non-git titles without leading `/` shortened against `cwd`) | `ChatItem::Tool`, clickable file locations, inline diff preview + editor diff |
| **MCP results** | `tool_call` + `content` text / image blocks | `tool_call` (`_meta.is_mcp_tool_call`), progress in `_meta.mcp_output_delta`, final `rawOutput: { result, error }` **without `content`** | `tool_call` + `content` text or `rawOutput` | `tool_call` + `content` text (or `rawOutput` fallback); stdio commands resolved to absolute paths (`mcp.rs`) | `tool_call` + `content` text (or `rawOutput` fallback) | `ChatItem::Tool` text, images, resource links; derived from `rawOutput` (`result.content[]`, `structuredContent` only if no text, `error` message) both live and on load |
| **Images** | Base64 `image` blocks in `content` (URL/file refs become text placeholders) | Image gen sends base64 `image` block in `content`, or only `rawOutput.savedPath` (`resource_link` stripped); `view_image` sends `resource_link` + `locations` | `image` blocks in `content` or saved paths in `locations` / `rawOutput` | Base64 `image` blocks in `content` or message chunks | Base64 `image` blocks in `content` | Inline decoded image (≤ 16 MiB) or `"Image (FORMAT, SIZE)"` label; `savedPath` becomes a `location` and `resource_link` |
| **To-dos** | `plan` (`entries`) from `TodoWrite` / `Task*` | `plan` (`entries`) from `update_plan` | `tool_call` (`kind: "other"`, `"Run update_steps"`, `rawInput: { steps: [{ status, title }] }`, `"done"` = completed) | Raw `tool_call` (`"todo_write"` / `"update_plan"`, `rawInput: { todos \| plan }`) | `plan` (`entries`) or `todowrite` tool call | `ChatItem::Plan` checklist or `Block::Plan` via `tool_input::todo_entries` |
| **Sub-agents** | `tool_call` (`Agent`/`Task`) with summary in `content`; native child updates need subagent capability | `tool_call` (`spawnAgent` / activity) with metadata in `rawInput`; transcripts only with a client capability | `tool_call` (`invoke_subagent` etc.); no sub-agent results sent | `tool_call` if invoked; no child stream | `tool_call` (`task`) with final text in `content` | `ChatItem::Tool` row (Baton's own Agent Mode tasks are separate `TaskCard` items) |
| **Web search** | `tool_call` (`search`, `WebSearch`) + `content` text hits | `tool_call` (`search`, `"Web search: <query>"`, `rawInput: { query, action }`); no hit list in `content` | `tool_call` (`search`); no search results sent | Raw `tool_call` (`web_search`, `rawInput: { queries \| query }`) + `content` text | `tool_call` (`search`, `websearch`) + `content` text | `ChatItem::Tool` (`search`) with query title and any returned text |
| **Errors** | Failed `tool_call_update` (`status: "failed"`, fenced error text) or `notice` / prompt RPC error | Failed `tool_call_update` (`status: "failed"`, non-zero `_meta.terminal_exit` / `rawOutput.exit_code` or `rawOutput.error`) or `notice` | Failed `tool_call_update` (`content` / `rawOutput.error`) or prompt RPC error | Failed `tool_call_update` (`content` error); LLM retries emitted as info `agent-notice` by `--patch` plugin | Failed `tool_call_update` (`content` error) or prompt RPC error | Red `"Failed"` status with error text / `"Exit code N"`, or `ChatItem::Notice` |

## What the agents themselves do not send

- **Antigravity**: thinking is emitted only as short summaries (never full reasoning); web search results and sub-agent results/transcripts are not sent over ACP.
- **Codex**: thinking summaries are omitted when authenticated with an API key (only sent with ChatGPT sign-in); sub-agent transcripts require an optional client capability that Baton does not advertise; web search tool calls report the query/action without result snippets.
- **dsh**: native ACP only emits `agent_message_chunk` and `agent_thought_chunk` after each model step commits and hides retries; Baton restores live streaming and retry notices via its `--patch` plugin (`src-tauri/crates/core/src/dsh.rs`, `dsh_stream.mjs`).
- **Claude Code**: recent models omit thinking text unless `CLAUDE_CODE_THINKING_DISPLAY=summarized` is set (Baton sets it in `hub::agent_default_env("claude")` unless the user overrides it).

## Unknown `sessionUpdate` kinds

`AppState` logs any unrecognized `sessionUpdate` kind once per `(agent_id, kind)` to the agent's log (`Unknown ACP sessionUpdate: <kind>`) instead of silently dropping it.

## Checking after an adapter update

1. Inspect the new adapter build (read-only) under `<data dir>/agents/{claude,codex}/<version>/node_modules/@agentclientprotocol/{claude-agent-acp,codex-acp}/dist/` (or `~/.npm/_npx/*/…`, or the updated `agy` / `dsh` / `opencode` release):
   - Search for `sessionUpdate` literals and tool-call reporters (`CommandReporter`, `McpToolReporter`, `ImageGenerationReporter`, `FileChangeReporter`, `session-env.js`, `tool-calls/`).
   - Check whether `_meta`, `rawOutput`, `rawInput`, `content`, or env vars (such as `CLAUDE_CODE_THINKING_DISPLAY`) changed shape.
2. Compare findings row-by-row with this document and update the table and checked versions.
3. Update the synthetic fixtures in `native/crates/model/tests/acp/<agent>.json` and run `cargo test --locked -p baton-model --test acp_agents`.
4. Watch the agent log panel during a smoke test for any `Unknown ACP sessionUpdate:` lines.

## How Baton shows it

- **Thoughts**: folded with the work steps once a turn is over; opened ones are drawn as Markdown.
- **Words between tool calls and generated pictures**: stay visible in the finished turn (`Turn::kept` in `turns.rs`); only tools and thoughts are folded.
- **Words of a Claude sub-agent** (message chunks with `_meta.claudeCode.parentToolUseId`): become the output of the tool call that started it, never part of the answer. Its thoughts are left out.
- **Command output and MCP results**: collected by `tool_input.rs` from `_meta` and `rawOutput` when there is no `content`.
- **Results of sub-agents, plans, web fetches and searches** (`think`, `switch_mode`, `fetch`): Markdown; all others monospace.
- **Pictures in Markdown** (`chat_links.rs`): local files up to 20 MB are shown; remote ones are never loaded by themselves and appear as a link. Clicking opens the system's viewer (SVG: the editor).
- **File links** (`src/a.rs#L10`, `src/a.rs:10`, `file://…`): inside the chat's folder they open in the editor at that line, outside they are only shown in the file manager.
- **Wide tables** scroll sideways.
